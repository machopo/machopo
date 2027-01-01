use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base::{AtomicSequenceNumber, SequenceNumber};
use gfx::{PointF, RectF, Size, SizeF};
use ipc::TimeTicks;
use protocol::content_security_policy::WireCspViolation;
use protocol::control_channel::SendError;
use protocol::gpu_channel::GpuDebug;
use protocol::input::{ClipboardToken, InputEvent, KeyboardEvent};
use protocol::network::{
    BlockedByResponseReason, CompletionStatus, LoadFlags, LoadResult, NetError, NetErrorCode,
    RedirectInfo, RequestDestination, ResourceRequest, ResponseHead,
};
use protocol::prescan::{PRESCAN_BYTES, ScriptEngineKind};
use protocol::renderer::{
    AdvanceFocusFrom, BeginNavigationKind, ClipboardPayload, ClipboardReadResult,
    ConsoleMessageLevel, CreateNewWindowReply, CursorType, DevToolsSessionState,
    FocusedFrameTarget, FrameLoadType, FrameReplicationState, FullscreenEnterTarget,
    HistoryEntryParams, JavaScriptDialogReply, JavaScriptDialogType, NavigationLoad,
    RedirectSummary, RendererHostMsg, RendererMsg, Routed, StorageKind, TextInputState,
    VisualProperties, WindowOpenDisposition,
};
use protocol::request::{RequestFailure, RequestOwner, RequestRoute, Responder};
use protocol::viz::{
    AggregatedHitTestRegion, ChildProcessId, DisplayMsg, EmbedToken, FrameSinkClient, FrameSinkId,
    LocalSurfaceId, ParentLocalSurfaceIdAllocator, SurfaceId, SurfaceRange, VizHostMsg, VizMsg,
    VizSender,
};
use protocol::webgl::WebGlAsk;
use protocol::{
    DevToolsFrameToken, FrameToken, LocalFrameToken, PageToken, RemoteFrameToken, TabId, Unverified,
};
use renderer::RendererSender;

use net::StorageAccessPolicy;
use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use protocol::sandbox::SandboxFlags;
use site::permissions_policy::PermissionsPolicyFeature;
use site::{PermissionName, PermissionState, Site};

use crate::bad_message::BadMessageReason;
use crate::clipboard::{
    ClipboardRead, ClipboardReadAnswer, ClipboardReadId, ClipboardSource, ClipboardWriteRequest,
    MAX_WAITING_CLIPBOARD_READS, PendingClipboardRead,
};
use crate::content_settings::{
    ContentSettings, ExternalProtocolPermission, StorageAccessDecision, StorageAccessEntry,
};
use crate::cross_origin_opener_policy::{self, CrossOriginOpenerPolicyStatus};
use crate::debug_urls::{DebugUrl, debug_url};
use crate::error_page;
use crate::external_protocol_handler::{
    self, BlockState, ExternalProtocolDialog, ExternalProtocolHandler, ExternalProtocolInitiator,
    ExternalProtocolReply, ExternalProtocolRequest, ExternalProtocolRequests,
};
use crate::frame_tree::{
    ChildReportedGeometry, CommittedOrigin, FrameHost, FrameTree, FrameTreeNodeId, LocalLookup,
    RemoteFrameProxy,
};
use crate::fullscreen::{FullscreenAction, FullscreenCoordinator, FullscreenTransition};
use crate::gpu_host::GpuHostEvent;
use crate::hang_monitor::Overdue;
use crate::host_frame_sinks::HostFrameSinks;
use crate::input_router::{INTERACTIVE_ASK_TIMEOUT, InputHost, InputRouter, InputSource};
use crate::javascript_dialog::{
    JavaScriptDialog, JavaScriptDialogEvent, JavaScriptDialogs, Opened, Opener,
};
use crate::memory_instrumentation::ProcessMemory;
use crate::navigation_controller::{
    HistoryLoad, NavigationController, NavigationType, SavedHistoryState,
};
use crate::navigation_request::{
    BeginSource, CspReporter, DocumentLoad, HeldCommit, Loading, MixedFormCheck, NavigationCsp,
    NavigationRequest, NavigationResponse, ParentTiming,
};
use crate::origin_bound::{OriginBound, RedirectChain};
use crate::render_process_host::{
    CommitParams, CommittedDocument, DevToolsSessionAttachment, LocalRootInit, RendererHandle,
    RenderersEnding, is_file_url,
};
use crate::site_info::{self, SiteInfo};
use crate::site_instance::{
    BrowsingInstanceId, BrowsingInstanceSwap, RenderProcessHosts, SiteInstance,
};
use crate::webdriver_router::{self, AskedOf, Asking, Placed, Placing};
use crate::{
    RenderProcessHost, RendererFlags, RendererId, RendererLauncher, StoragePartition, webgl_blocks,
};
use protocol::webdriver::{ErrorKind, WebDriverCommand, WebDriverError, WebDriverValue};

/// What a tab's other threads have for its UI thread: the embedder posts
/// each to the UI thread and hands it to the tab there (the renderer's
/// messages routed by [`RenderProcessHosts::route`] to
/// [`WebContents::on_renderer_message`], if
/// [`WebContents::is_current_renderer`] says they count; a navigation's
/// redirect to [`WebContents::on_navigation_redirected`], its response to
/// [`WebContents::on_navigation_response_started`], its body's data to
/// [`WebContents::on_navigation_body_readable`] and its end to
/// [`WebContents::on_navigation_completed`]; a bad message to
/// [`WebContents::received_bad_message`]), as Chromium's IPC and its
/// `NavigationURLLoader` post to the UI thread. A navigation's events
/// aren't renderer messages: a renderer mustn't be able to send them.
#[derive(Debug)]
pub enum ContentsEvent {
    /// From a renderer, through its IO thread: routed via
    /// [`RenderProcessHosts::route`] using `renderer` and `local_root`.
    Renderer {
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: RendererHostMsg,
    },
    /// What a renderer sent its IO thread that the browser can't take:
    /// every tab hosting `renderer` ends it.
    BadMessage {
        renderer: RendererId,
        reason: BadMessageReason,
    },
    /// The GPU process asks whether there may be a WebGL context, for the page that `renderer`
    /// says it has in this local root, or for a shared worker of its: the embedder answers
    /// ([`GpuHost::answer_webgl`](crate::GpuHost::answer_webgl)), which knows the pages.
    AsksForWebGl {
        ask: WebGlAsk,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
    },
    /// A navigation started, on the UI thread, for those that watch
    /// (DevTools' `frameStartedNavigating` and its request, Chromium's
    /// `WebContentsObserver::DidStartNavigation`).
    NavigationStarted(NavigationStarted),
    /// Navigation `navigation_id` of `frame` reached a redirect and waits
    /// there (`NavigationURLLoaderDelegate::OnRequestRedirected`), from the
    /// network service's thread.
    NavigationRedirected {
        frame: FrameTreeNodeId,
        devtools_frame: DevToolsFrameToken,
        navigation_id: u64,
        redirect: RedirectInfo,
    },
    /// Navigation `navigation_id` of `frame` has its response's head
    /// (`NavigationURLLoaderDelegate::OnResponseStarted`), and its body's
    /// pipe: it commits on the UI thread once it has the body's start.
    NavigationResponseStarted {
        frame: FrameTreeNodeId,
        devtools_frame: DevToolsFrameToken,
        navigation_id: u64,
        head: ResponseHead,
        body: ipc::data_pipe::Consumer,
    },
    /// More of the body of navigation `navigation_id` of `frame` may be
    /// read, while it hasn't committed: its pipe's watcher's, from the
    /// network service's thread.
    NavigationBodyReadable {
        frame: FrameTreeNodeId,
        navigation_id: u64,
    },
    /// The load of navigation `navigation_id` of `frame` ended
    /// (`URLLoaderClient::OnComplete`): without a response, it failed
    /// (`OnRequestFailed`), and its error page commits; else its body is
    /// all in its pipe, or stopped short.
    NavigationCompleted {
        frame: FrameTreeNodeId,
        devtools_frame: DevToolsFrameToken,
        navigation_id: u64,
        status: CompletionStatus,
    },
    /// The response of browser-owned `SharedWorker` `worker`'s main script
    /// (posted with `tab = None` so it still resolves even if the initiating
    /// tab closed mid-fetch): its head and the pipe its body comes by, or
    /// why there is none.
    SharedWorkerScriptFetched {
        worker: protocol::SharedWorkerToken,
        result: Box<LoadResult>,
        body_pipe: Option<ipc::data_pipe::Consumer>,
    },
    /// How the load of browser-owned `SharedWorker` `worker`'s main script,
    /// whose response came with a pipe, ended: told on to the renderer that
    /// collects its body.
    SharedWorkerScriptEnded {
        worker: protocol::SharedWorkerToken,
        status: protocol::network::CompletionStatus,
    },
    /// What the policies of the creator of browser-owned `SharedWorker`
    /// `worker` found at a redirect of its main script, before the load
    /// went on or ended: for the creator.
    SharedWorkerScriptViolations {
        worker: protocol::SharedWorkerToken,
        violations: Vec<site::csp::Violation>,
    },
    /// The browser refused navigation `navigation_id` of child frame
    /// `frame` the response it had (its `frame-ancestors` or
    /// `X-Frame-Options` doesn't allow the frames it would be in, Chromium's
    /// `AncestorThrottle` blocking it): its error page commits, for those
    /// that watch (DevTools' `loadingFailed`), on the UI thread.
    NavigationRefused {
        frame: DevToolsFrameToken,
        navigation_id: u64,
        error: NetError,
    },
    /// Navigation `navigation_id` of `frame` stopped without committing,
    /// its frame keeping its document (Chromium's `net::ERR_ABORTED`): its
    /// response was HTTP `204 No Content` or `205 Reset Content` (HTML
    /// §7.4.2.2, `NavigationRequest::OnResponseStarted`), or it was a
    /// form's its document's `form-action` refused, or it was redirected to
    /// a URL that another program opens.
    NavigationAborted {
        frame: FrameTreeNodeId,
        devtools_frame: DevToolsFrameToken,
        navigation_id: u64,
    },
    /// A `frame-ancestors` CSP violation detected by the browser against an
    /// ancestor whose DevTools target local root is `target`. Delivered
    /// directly from browser to DevTools rather than sent to the ancestor's
    /// renderer process so cross-origin redirected response origins and CSP
    /// source lists never cross into an untrusted renderer.
    CspViolation {
        target: DevToolsFrameToken,
        message: String,
    },
    /// Viz has the first frame of the tab's renderer's frame sink `sink`
    /// (`DelegatedFrameHost::OnFirstSurfaceActivation`; [`viz_host_event`]):
    /// the page before, shown in its place till then, may go.
    FirstFrame(FrameSinkId),
    /// Viz has activated a frame carrying `frame_token` at `local_surface_id`
    /// from `sink` (`HostFrameSinkClient::OnFrameTokenChanged`;
    /// [`viz_host_event`]): visual-state waits know Viz has ingested that
    /// frame before reading back, and interactive resize backpressure knows
    /// the in-flight `LocalSurfaceId` has landed.
    FrameTokenChanged(FrameSinkId, u64, LocalSurfaceId),
    /// A [`WebContents::request_visual_state`] call has converged across every
    /// live unthrottled local root in the tab and Viz has accepted every
    /// participating frame (`FrameTokenMessageQueue`).
    VisualStateReady {
        request_id: u64,
        frame_token: Option<u64>,
    },
    /// A [`WebContents::request_visual_state`] call failed: the main local
    /// root's renderer let it go unanswered (it drew no frame, or its
    /// compositor ended), or it wasn't sent. Nothing says what is on the
    /// screen (Chromium's visual state callback run with `false`).
    VisualStateFailed { request_id: u64 },
    /// A [`WebContents::generate_test_report`] delivery has been buffered by
    /// the target frame's renderer (`ok == true`), or failed because the
    /// renderer or frame went away (`ok == false`).
    TestReportDelivered { request_id: u64, ok: bool },
    /// An input event routed by [`WebContents::forward_input_event`] (or a
    /// browser-synthesized `InputEvent::MouseLeave` when `synthetic` is true)
    /// has been acknowledged by its target local root, coalesced, or drained
    /// when its target crashed/detached/swapped. `frame_token` is populated
    /// only when the acknowledgment came from the tab's main local root.
    InputEventAck {
        frame_token: Option<u64>,
        synthetic: bool,
    },
    /// A [`WebContents::request_idle_frame`] call has settled across every
    /// live unthrottled local root in the tab; `frame_token` is the main local
    /// root's idle frame token, if any.
    IdleFrameReady { frame_token: Option<u64> },
    /// A [`WebContents::request_idle_frame`] call failed: the main local
    /// root's renderer let it go unanswered, or it wasn't sent.
    IdleFrameFailed,
    /// Viz published a fresh aggregated hit-test snapshot for the display tree
    /// ([`viz_host_event`]).
    HitTestRegions(Arc<[AggregatedHitTestRegion]>),
    /// What Viz told of no tab, for the embedder's
    /// [`GpuHost`](crate::GpuHost) ([`viz_host_event`]).
    Gpu(GpuHostEvent),
    /// Sequential focus traversal (`Tab` / `Shift+Tab`) ran past the last (or
    /// first, `reverse`) focusable element of the entire tab's frame tree:
    /// the embedder should return focus to browser chrome (`TakeFocus`).
    TakeFocus { reverse: bool },
    /// A validated paste shortcut (`RequestClipboardPaste`) needs the
    /// embedder's plain-text clipboard; the embedder answers via
    /// [`WebContents::deliver_clipboard_paste`].
    ReadClipboard { token: ClipboardToken },
    /// A validated copy/cut shortcut (`WriteClipboard`) produced plain text
    /// for the embedder's clipboard, from a document of `origin` if it is
    /// known which.
    WriteClipboard {
        text: String,
        origin: Option<url::Origin>,
    },
    /// A document of `origin` puts `text` on the clipboard
    /// (`navigator.clipboard.writeText()`), which the user has just done
    /// something for; the embedder answers via
    /// [`WebContents::clipboard_text_written`].
    WriteClipboardText {
        request: ClipboardWriteRequest,
        origin: url::Origin,
        text: String,
    },
    /// A document wants the clipboard's text
    /// (`navigator.clipboard.readText()`): the embedder asks the user, unless
    /// it is the document's own, and answers via
    /// [`WebContents::answer_clipboard_read`]. One at a time.
    ReadClipboardText(ClipboardRead),
    /// Nobody waits any more for the answer to the last
    /// [`Self::ReadClipboardText`]: the document is gone, or the user turned
    /// elsewhere.
    ClipboardReadDismissed,
    /// The focused local root's text input / IME state changed (in tab CSS px).
    TextInputStateChanged(TextInputState),
    /// The tab entered (`true`) or exited (`false`) DOM fullscreen
    /// (`WebContentsDelegate::EnterFullscreenModeForTab` /
    /// `ExitFullscreenModeForTab`).
    FullscreenChanged(bool),
    /// A third-party embedded document requested Storage Access
    /// (`Document.prototype.requestStorageAccess()`) and awaits an explicit
    /// user decision via [`WebContents::respond_storage_access_prompt`].
    StorageAccessPrompt {
        embedded_site: String,
        top_level_site: String,
    },
    /// Any previously emitted [`Self::StorageAccessPrompt`] was resolved or
    /// cancelled (navigation, frame detach, crash, or revocation).
    StorageAccessPromptDismissed,
    /// The dialog script opened (`alert()`, `confirm()`, `prompt()`) is
    /// another, or there is none any more:
    /// [`javascript_dialog`](WebContents::javascript_dialog) is the one to
    /// show. Handed back like a navigation's events
    /// ([`WebContents::on_navigation_event_with`]): what waited for the
    /// dialog goes on.
    JavaScriptDialogChanged,
    /// What every process uses memory for, for navigation `navigation_id` of
    /// `frame`, the main one, to `about:memory`, from a thread of the
    /// collection's; `None` if they couldn't be asked. It is ready to commit.
    /// Handed back like a navigation's events
    /// ([`WebContents::on_navigation_event_with`]).
    MemoryDumped {
        frame: FrameTreeNodeId,
        navigation_id: u64,
        processes: Option<Vec<ProcessMemory>>,
    },
    /// The system said which program opens the URL a page asked to have
    /// opened (request `id`; `None`: none does). Handed back like a
    /// navigation's events ([`WebContents::on_navigation_event_with`]).
    ExternalProtocolLookedUp {
        id: u64,
        application: Option<String>,
    },
    /// The user is to be asked before another program opens a page's URL, or
    /// isn't any more, or a program did open one:
    /// [`external_protocol_dialog`](WebContents::external_protocol_dialog) is
    /// what to ask, and
    /// [`external_protocol_permissions`](WebContents::external_protocol_permissions)
    /// what isn't asked.
    ExternalProtocolStateChanged,
    /// A page opened the tab for no more than a URL that another program
    /// opens, or doesn't: that is over, and the tab was left empty. The
    /// embedder closes it, if it still is ([`WebContents::is_left_empty`]).
    LeftEmpty,
}

/// What a permission changed for ([`WebContents::permission_changed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionChange {
    /// `embedded_site`'s `storage-access` under `top_level_site`.
    StorageAccess {
        embedded_site: Site,
        top_level_site: Site,
    },
    /// Another permission, for the origin.
    Origin(PermissionName, url::Origin),
    /// Every one, for all.
    All,
}

/// User decision answering a pending [`ContentsEvent::StorageAccessPrompt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageAccessPromptResponse {
    /// Persist a 30-day Allow grant, activate waiting documents, and resolve.
    Allow,
    /// Persist a Deny decision and reject waiting documents.
    Deny,
    /// Reject waiting documents once without persisting Deny.
    Dismiss,
}

/// A navigation's load's client (`NavigationURLLoaderImpl`), on the network
/// service's thread: what it hears, posted to the UI thread.
struct NavigationClient {
    frame: FrameTreeNodeId,
    devtools_frame: DevToolsFrameToken,
    navigation_id: u64,
    post: Poster,
}

/// Posts an event to the UI thread, from any thread.
type Poster = Arc<dyn Fn(ContentsEvent) + Send + Sync>;

/// The frame sinks' client id of tab `tab`'s renderers: each tab's are its
/// own, and client 0 is the browser's own (its UI's compositor).
fn frame_sink_client_id(tab: TabId) -> u32 {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "tab ids count the tabs opened: far fewer than u32::MAX"
    )]
    let client_id = tab.0 + 1;
    client_id
}

/// Registers a new tab's main frame's sink with Viz, its client `main`'s,
/// before the renderer may send it anything: before the process is granted
/// the sink and told of the local root, as every other local root's sink
/// is (Chromium's `RenderWidgetHostView` registers its `FrameSinkId` as it
/// is made, Aura's by its `DelegatedFrameHost`, before the renderer can
/// make its sink). What the renderer sends Viz comes by a way of its own
/// (straight to a GPU process), and Viz drops what a sink it doesn't know
/// sends, its first `SetNeedsBeginFrame` with it: the page would never be
/// drawn.
fn register_main_frame_sink(
    frame_sinks: &mut HostFrameSinks,
    viz: &VizSender,
    sink: FrameSinkId,
    main: &RendererHandle,
) {
    frame_sinks.register(
        viz,
        sink,
        main.id().child_process_id(),
        main.frame_sink_client(),
    );
}

/// The tab whose renderer's frame sink `sink` is, if any.
fn tab_of_frame_sink(sink: FrameSinkId) -> Option<TabId> {
    sink.client_id.checked_sub(1).map(TabId)
}

/// What the embedder is to hear of `msg`, a message Viz tells the browser
/// (`HostFrameSinkManager`, as `FrameSinkManagerClient`), and for which tab:
/// the tab whose sink it names, which takes it on its UI thread as its own
/// only if the sink is still one of its renderers' (Viz may tell of a sink
/// the tab has let go). The browser's own sink has no one to hear of it.
/// What is of no sink is the embedder's: hit-test regions, and what goes
/// to its [`GpuHost`](crate::GpuHost). Called where Viz's way to the browser posts to the
/// UI thread.
pub fn viz_host_event(msg: VizHostMsg) -> Option<(Option<TabId>, ContentsEvent)> {
    match msg {
        VizHostMsg::FirstSurfaceActivation(sink) => Some((
            Some(tab_of_frame_sink(sink)?),
            ContentsEvent::FirstFrame(sink),
        )),
        VizHostMsg::FrameTokenChanged(sink, token, local_surface_id) => Some((
            Some(tab_of_frame_sink(sink)?),
            ContentsEvent::FrameTokenChanged(sink, token, local_surface_id),
        )),
        VizHostMsg::AggregatedHitTestRegionListUpdated(regions) => {
            Some((None, ContentsEvent::HitTestRegions(regions.into_regions())))
        }
        // What a renderer process sent Viz that it can't have sent: it
        // ends, in every tab it is in, as for a bad message it sent the
        // browser (Chromium's GPU channel host's `ReportBadMessage`). Viz
        // names its process: of the browser's, or of none the browser has
        // (one ended already), it counts for nothing.
        VizHostMsg::BadMessage(process, bad) => (process != ChildProcessId::BROWSER).then(|| {
            (
                None,
                ContentsEvent::BadMessage {
                    renderer: RendererId(process.0),
                    reason: BadMessageReason::from_viz(bad),
                },
            )
        }),
        VizHostMsg::CopyOutputResult(request, copy) => Some((
            None,
            ContentsEvent::Gpu(GpuHostEvent::CopyOutputResult(request, copy)),
        )),
        VizHostMsg::GpuFailed(error) => Some((
            None,
            ContentsEvent::Gpu(GpuHostEvent::GpuFailed(error.into_inner())),
        )),
        VizHostMsg::GpuInfo(info) => Some((None, ContentsEvent::Gpu(GpuHostEvent::GpuInfo(info)))),
        VizHostMsg::CaLayerParams(context) => Some((
            None,
            ContentsEvent::Gpu(GpuHostEvent::CaLayerParams(context)),
        )),
        VizHostMsg::NeedsVSync(on) => {
            Some((None, ContentsEvent::Gpu(GpuHostEvent::NeedsVSync(on))))
        }
        VizHostMsg::DecodesVideos(on) => {
            Some((None, ContentsEvent::Gpu(GpuHostEvent::DecodesVideos(on))))
        }
        VizHostMsg::OpensWebGl(on) => {
            Some((None, ContentsEvent::Gpu(GpuHostEvent::OpensWebGl(on))))
        }
        VizHostMsg::AsksForWebGl {
            ask,
            process,
            local_root,
        } => Some((
            None,
            ContentsEvent::AsksForWebGl {
                ask,
                renderer: RendererId(process.0),
                local_root,
            },
        )),
        VizHostMsg::WebGlBroke(ask) => {
            Some((None, ContentsEvent::Gpu(GpuHostEvent::WebGlBroke(ask))))
        }
        VizHostMsg::WebGlGone(ask) => {
            Some((None, ContentsEvent::Gpu(GpuHostEvent::WebGlGone(ask))))
        }
    }
}

impl net::UrlLoaderClient for NavigationClient {
    fn on_receive_redirect(&mut self, redirect: RedirectInfo) {
        (self.post)(ContentsEvent::NavigationRedirected {
            frame: self.frame,
            devtools_frame: self.devtools_frame,
            navigation_id: self.navigation_id,
            redirect,
        });
    }

    fn on_receive_response(&mut self, head: ResponseHead, body: ipc::data_pipe::Consumer) {
        (self.post)(ContentsEvent::NavigationResponseStarted {
            frame: self.frame,
            devtools_frame: self.devtools_frame,
            navigation_id: self.navigation_id,
            head,
            body,
        });
    }

    fn on_complete(&mut self, status: CompletionStatus) {
        (self.post)(ContentsEvent::NavigationCompleted {
            frame: self.frame,
            devtools_frame: self.devtools_frame,
            navigation_id: self.navigation_id,
            status,
        });
    }
}

/// How many of a body's first bytes a navigation waits for before it
/// commits (all of a shorter one): what the browser and renderer choose the
/// script engine and encoding by, as `net::kMaxBytesToSniff`.
const BODY_START_LENGTH: usize = PRESCAN_BYTES;

/// Browser-wide sequence for [`PageToken`]s (one per [`WebContents`]).
static PAGE_TOKENS: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

/// A navigation as it started: of `frame` (the main frame's, if
/// `main_frame`), to `url`; who asked, as DevTools' `Network.Initiator`
/// (JSON) if the renderer said; whether it loads anything (not a page of
/// the browser's own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationStarted {
    pub frame: DevToolsFrameToken,
    pub main_frame: bool,
    pub navigation_id: u64,
    pub url: String,
    pub devtools_initiator: Option<String>,
    pub loads: bool,
}

/// Called on the thread an event comes from (a renderer's IO thread, the
/// network service's, Viz's), to post it to the UI thread. Process-scoped
/// renderer events pass `None`; tab-scoped events pass `Some(tab)`.
pub type ContentsEventCallback = Box<dyn Fn(Option<TabId>, ContentsEvent) + Send>;

/// The other tabs of a tab's browsing instance, lent to it while it handles
/// a renderer's message or a navigation's step: the tabs its frames' script
/// may reach (the one that opened it, the ones it opened), whose frame
/// trees it reads and adds proxies to as one of them changes renderer.
/// Chromium's `FrameTreeNode` points at its opener's, in whatever
/// `WebContents`; here each tab owns its tree, and whoever owns the tabs
/// lends them.
pub struct Peers<'a> {
    tabs: Vec<&'a mut WebContents>,
}

impl<'a> Peers<'a> {
    /// No other tab: what a tab with no opener and no window of its own
    /// is handled with.
    pub fn none() -> Self {
        Self { tabs: Vec::new() }
    }

    /// `tabs`: every other tab of the browsing instance.
    pub fn new(tabs: Vec<&'a mut WebContents>) -> Self {
        Self { tabs }
    }

    /// Where the tab `tab` is among them.
    fn position(&self, tab: TabId) -> Option<usize> {
        self.tabs.iter().position(|contents| contents.tab == tab)
    }
}

/// `content::WebContents`: one tab.
pub struct WebContents {
    tab: TabId,
    /// Stable renderer-side `Page` identity for this tab.
    page_token: PageToken,
    /// The tab's frames, as its renderers told of them; each node carries its
    /// own active (and optional speculative) `FrameHost` and remote proxies.
    /// The main frame's DevTools token is what DevTools calls the tab and its
    /// main frame (its target id), stable across renderer swaps.
    frame_tree: FrameTree,
    /// Viz client id for frame sinks allocated by this tab (`tab.0 + 1`).
    frame_sink_client_id: u32,
    /// Numbers this tab's frame sinks from 1.
    sink_ids: SequenceNumber<u32>,
    /// The profile's storage: its network context and its `localStorage`.
    partition: StoragePartition,
    /// For the debug URLs that act on Viz, and the tab's sinks.
    viz: VizSender,
    /// What the tab told Viz of its sinks, to tell a GPU process started
    /// again.
    frame_sinks: HostFrameSinks,
    local_surface_id_allocator: ParentLocalSurfaceIdAllocator,
    visual_properties: VisualProperties,
    /// Latest interactive `(viewport_size, device_scale_factor)` deferred while
    /// `resize_ack_pending` is awaiting Viz activation of the previous
    /// `LocalSurfaceId`.
    desired_resize: Option<(Size, f32)>,
    /// In-flight interactive resize awaiting Viz surface activation
    /// (Chromium's `RenderWidgetHostImpl::visual_properties_ack_pending_`).
    resize_ack_pending: Option<PendingResizeAck>,
    /// The main frame's surface that Viz activated last.
    activated_surface: Option<SurfaceId>,
    /// Where the web view viewport itself sits on the screen, CSS px
    /// (`RendererMsg::UpdateScreenRects`, Blink's `Widget::view_screen_rect`).
    view_screen_rect: Option<RectF>,
    /// The browser window's rect on the screen, CSS px, as the renderer
    /// was last told (`RenderWidgetHostImpl::SendScreenRects`); none yet.
    window_screen_rect: Option<RectF>,
    /// Compact metrics for the monitor currently hosting the window, sanitized
    /// before caching and forwarding via `RendererMsg::UpdateScreenRects`.
    screen_info: Option<protocol::renderer::ScreenInfo>,
    /// Numbers the navigations started from 1: each gets a larger id.
    navigation_ids: SequenceNumber<u64>,
    /// The last of them that loads a document in the main frame (not a
    /// traversal within the document shown, nor a child frame's).
    document_navigation_id: u64,
    controller: NavigationController,
    /// The main frame's document's URL, as last committed (Chromium's
    /// `GetLastCommittedURL`), its own navigations within it included; none
    /// before the first.
    committed_url: Option<String>,
    /// The latest main frame navigation, if its URL shows before it commits
    /// (Chromium's pending entry, as `GetVisibleEntry` shows it): one the
    /// browser started for a new entry, or any for a new entry while the tab
    /// has shown nothing but its first document. A page's own would let it
    /// name another site in the address bar while it draws what it likes,
    /// as long as it keeps navigating (each replacing the one before); a
    /// history navigation's URL is what pages put in the history. Kept by
    /// its id alone: it shows only while it is on its way (`visible_url`).
    shown_navigation: Option<u64>,
    /// The URL the latest navigation that loads a document in the main
    /// frame was to (`document_navigation_id`'s).
    document_navigation_url: Option<String>,
    title: String,
    /// Links the renderer followed to new tabs, for the embedder to open
    /// (`WebContentsDelegate::OpenURLFromTab`).
    opened: Vec<OpenUrlParams>,
    /// New windows script asked for, for the embedder to open and answer
    /// (`WebContentsDelegate::AddNewContents`).
    new_windows: Vec<NewWindowParams>,
    /// Navigations a frame of another tab initiated, for the embedder to
    /// find it (`take_initiated_elsewhere`).
    initiated_elsewhere: Vec<InitiatedElsewhere>,
    /// The embedder opens the new windows script asks for
    /// (`set_opens_windows`): one that doesn't (no tab strip) has every
    /// one blocked.
    opens_windows: bool,
    /// Per-tab override for popup blocking (`Some(true)` blocks unprompted
    /// popups even under automation; `Some(false)` allows them; `None`
    /// follows `!self.launch.flags.automation`).
    block_popups_override: Option<bool>,
    /// Popups blocked on the current main-frame document, capped at
    /// [`MAX_BLOCKED_POPUPS`]. Cleared on main-frame document navigation or
    /// main renderer crash.
    blocked_popups: Vec<BlockedPopup>,
    /// Total popups blocked on the current main-frame document (saturating),
    /// including those dropped beyond [`MAX_BLOCKED_POPUPS`], minus any
    /// reopened via [`take_blocked_popup`](Self::take_blocked_popup).
    blocked_popup_total: u32,
    /// Whether unprompted popups were allowed by site permission on the
    /// current main-frame document, or the user enabled popups for this
    /// page's origin while on this document.
    popup_allowed_on_page: bool,
    /// Script called `window.close()` on this tab (`RendererHostMsg::RequestClose`):
    /// the embedder closes it (`take_close_requested`).
    close_requested: bool,
    /// Shown (`WebContentsImpl::GetVisibility`): the renderer was last told
    /// so.
    visible: bool,
    /// The page has the system's focus (`RenderWidgetHostImpl::is_focused_`):
    /// the renderer was told so.
    focused: bool,
    /// DevTools has the HTTP cache disabled for the tab
    /// (`Network.setCacheDisabled`): its navigations go past it.
    cache_disabled: bool,
    /// How many of each renderer's own new entries this tab has heard of
    /// (`DidCommitSameDocumentNavigation`s neither `replace` nor a
    /// traversal), which every place it gives that renderer says
    /// (`entries_heard`): each renderer counts those it made after on top.
    entries_heard: HashMap<RendererId, u64>,
    /// The traversals within a document sent and not yet answered
    /// (`CommitSameDocumentNavigation`): by the renderer it was sent to and
    /// the request's number, with the navigation's. An answer of another
    /// renderer's, or to a traversal not sent to it, is nothing. As many as
    /// the traversals the tab's frames are told of at once.
    same_document_traversals: Vec<SentTraversal>,
    /// How to launch a renderer, again after one has gone.
    launch: Launch,
    /// Cross-process input router, `ASK` hit-test coordinator, per-root
    /// in-flight ack tracker, and per-root cursor cache.
    input_router: InputRouter,
    /// The browser's DevTools sessions attached to the tab, in order, and
    /// what each has on in the renderer, as it last told
    /// (`RenderFrameDevToolsAgentHost`'s sessions and their state
    /// cookies): attached to every renderer the tab has, going on from it.
    devtools_sessions: Vec<DevToolsSession>,
    /// Set by `on_renderer_message_for_root_with` when the last processed
    /// `RendererHostMsg::DevToolsMessage` was a reply to a browser-initiated
    /// URL breakpoint replay and must not be forwarded to external clients.
    last_devtools_message_swallowed: bool,
    /// Another renderer took the tab's place since the embedder last asked
    /// (`take_renderer_replaced`): what its UI keeps of the one before
    /// (its cursor, the pointer's capture, its dropdown) is that one's.
    renderer_replaced: bool,
    /// The frame whose script opened this tab (`FrameTreeNode::opener` of
    /// its main frame): a frame of another tab of its browsing instance,
    /// while the tab is in it (a swap to another instance severs it) and
    /// script hasn't disowned it. That tab or that frame may be gone since:
    /// whoever reads it looks.
    opener: Option<(TabId, FrameTreeNodeId)>,
    /// HTML's "one permitted sandboxed navigator" (Chromium's
    /// `FrameTreeNode::one_permitted_sandboxed_navigator_`): the sandboxed
    /// frame (`SandboxFlags::NAVIGATION`) that opened this tab via
    /// `window.open` / `target=_blank`, preserved across `window.opener = null`
    /// and cleared only on browsing-instance swap.
    permitted_sandboxed_navigator: Option<(TabId, FrameTreeNodeId)>,
    /// Script opened the tab (`WebContentsImpl::opened_by_another_window_`):
    /// script may close it whatever its session history's length, in
    /// whichever renderer its documents are, opener or none.
    opened_by_script: bool,
    /// A page opened the tab, by script or a link, and no script has written
    /// to a document in it since ([`Self::is_left_empty`]).
    is_as_a_page_opened_it: bool,
    /// Outgoing COOP reporting identity (`(stripped_url, reporting_source)`)
    /// inherited from a same-origin opener's top-level document for this
    /// popup's initial `about:blank` navigation (ignored once a real load
    /// commits).
    initial_coop_reporter: Option<(String, Option<net::ReportingSourceId>)>,
    /// Script of another tab that opened this one called its window's
    /// `focus()` (`RendererHostMsg::FocusPage`): the embedder brings the
    /// tab to the front (`take_focus_requested`).
    focus_requested: bool,
    /// The local root whose select has a dropdown open (Chromium's
    /// `PopupMenuHelper` is its frame's), and what answers it with its
    /// result. Dropped unanswered, it tells the renderer the dropdown was
    /// canceled.
    popup_root: Option<(LocalFrameToken, Responder<RendererSender>)>,
    /// A dropdown a local root asked for, placed in the tab's viewport,
    /// for the embedder to show (`take_popup_menu`).
    popup_menu: Option<protocol::renderer::PopupMenu>,
    /// The dropdown that was shown is to go (its select did, or its local
    /// root): for the embedder (`take_popup_menu_hidden`).
    popup_menu_hidden: bool,
    /// WebDriver's requests on their way to a renderer, by the renderer and
    /// its number of the request: the local root that may answer each
    /// (`webdriver_router`), and the driver's command it is for (the
    /// command, or the place of its answer the contents asks the frames
    /// around about).
    webdriver_asked: HashMap<(RendererId, u64), (AskedOf, Asking)>,
    /// Their answers, as the driver takes them, by the driver's id of the
    /// command: for the embedder (`take_webdriver_replies`).
    webdriver_replies: Vec<(u64, Result<WebDriverValue, WebDriverError>)>,
    /// In-flight `RendererMsg::DeliverReport` acknowledgments keyed by
    /// `(renderer, renderer_request_id)` mapping to the caller's request id.
    report_deliveries: HashMap<(RendererId, u64), u64>,
    /// Those a frame's renderer will never answer, the frame's documents
    /// having left it (`take_webdriver_dropped`).
    webdriver_dropped: Vec<u64>,
    /// Those that failed: the renderer let them go, or refused their
    /// answer, or they weren't sent (`take_webdriver_failed`).
    webdriver_failed: Vec<(u64, RequestFailure)>,
    /// The frames' DevTools sessions that ended (`take_devtools_ended`).
    devtools_ended: Vec<String>,
    /// The session history's length the renderers with the main frame's
    /// proxy were last told (`send_remote_main_frame_state`).
    told_history_length: u32,
    /// The surface of the renderer before (including its [`EmbedToken`]) and
    /// its expiration deadline, whose last frame shows till the tab's
    /// renderer's first frame arrives or [`Self::FALLBACK_SINK_TIMEOUT`]
    /// elapses (`TakeFallbackContentFrom`): kept from Viz's forgetting till
    /// then, while its `FrameSinkId` is already retired (Viz drops what the
    /// renderer sends for it).
    fallback_sink: Option<(SurfaceId, Instant)>,
    /// Viz has had a frame of the tab's renderer's sink
    /// (`ContentsEvent::FirstFrame`): it may stand for the page as another
    /// renderer takes its place.
    sink_drawn: bool,
    /// Highest `frame_token` Viz has confirmed accepting per frame sink
    /// (`ContentsEvent::FrameTokenChanged`), mirroring Chromium's
    /// `FrameTokenMessageQueue`.
    viz_frame_tokens: HashMap<FrameSinkId, u64>,
    /// In-flight [`request_visual_state`](Self::request_visual_state) calls
    /// converging across live unthrottled local roots and waiting for Viz
    /// `FrameTokenChanged` confirmation.
    visual_states: Vec<PendingVisualState>,
    /// In-flight [`request_idle_frame`](Self::request_idle_frame) calls
    /// aggregating `IdleFrameReady` across every live unthrottled local root.
    idle_frames: Vec<PendingIdleFrame>,
    /// The cross-process sequential focus traversal (`Tab` / `Shift+Tab`)
    /// going on, until it lands or leaves the page: where it was last
    /// handed, and its hops. Nothing waits on it: input goes on to the
    /// frame focused, and a traversal started meanwhile replaces it.
    pending_focus_advance: Option<PendingFocusAdvance>,
    /// Per-local-root text input and IME state (`UpdateTextInputState`),
    /// stored in each root's own viewport CSS coordinates and mapped into tab
    /// coordinates when queried for the focused local root.
    text_input_states: HashMap<LocalFrameToken, TextInputState>,
    /// Local root that most recently claimed active user text selection
    /// (`RendererHostMsg::SelectionFocusClaimed`), cleared when another local
    /// root in the same tab claims selection (`RendererMsg::ClearSelection`).
    selection_owner: Option<LocalFrameToken>,
    /// Authoritative per-tab cross-process fullscreen coordinator
    /// (`WebContentsImpl` / `FullscreenController`).
    fullscreen: FullscreenCoordinator,
    /// Whether this tab's embedder handles interactive
    /// [`ContentsEvent::StorageAccessPrompt`] bubbles (`false` fails closed
    /// immediately for headless/automation/unit-test tabs without UI).
    storage_access_prompt_enabled: bool,
    /// Currently pending Storage Access prompt awaiting a user decision.
    pending_storage_access_prompt: Option<PendingStorageAccessPrompt>,
    /// The clipboard read the embedder has been asked for.
    clipboard_read: Option<PendingClipboardRead>,
    clipboard_read_ids: SequenceNumber<u64>,
    /// The dialog its page has open (Chromium's `TabModalDialogManager`).
    dialogs: JavaScriptDialogs,
    /// The URLs its pages ask other programs to open.
    external_protocols: ExternalProtocolRequests,
}

/// What the main frame's console says of a sandboxed frame that would have had
/// another program open a URL, as Chrome's does (but for a policy of its
/// own).
const EXTERNAL_PROTOCOL_SANDBOXED: &str = "Navigation to external protocol blocked by sandbox, \
     because it doesn't contain any of: 'allow-top-navigation-to-custom-protocols', \
     'allow-top-navigation-by-user-activation', 'allow-top-navigation', or 'allow-popups'. See \
     https://chromestatus.com/feature/5680742077038592";

/// What the console says of a dialog that wasn't shown, as Chrome's does.
const CONFIRM_SUPPRESSED: &str = "A window.confirm() dialog generated by this page was \
     suppressed because this page is not the active tab of the front window. Please make sure \
     your dialogs are triggered by user interactions to avoid this situation. \
     https://www.chromestatus.com/feature/5140698722467840";
const PROMPT_SUPPRESSED: &str = "A window.prompt() dialog generated by this page was \
     suppressed because this page is not the active tab of the front window. Please make sure \
     your dialogs are triggered by user interactions to avoid this situation. \
     https://www.chromestatus.com/feature/5637107137642496";

/// Maximum number of concurrent `requestStorageAccess()` calls coalesced onto
/// one active tab prompt.
const MAX_PENDING_STORAGE_ACCESS_PROMPTS: usize = 64;

/// Whether a document's script may use the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardAccess {
    Denied,
    /// The user has just done something in the page, with this.
    Activated(InputSource),
    /// Automation says so, whatever the user did.
    Granted,
}

struct PendingStorageAccessPrompt {
    embedded_site: Site,
    top_level_site: Site,
    waiters: Vec<PendingStorageAccessWaiter>,
}

struct PendingStorageAccessWaiter {
    node: FrameTreeNodeId,
    renderer: RendererId,
    frame: LocalFrameToken,
    request_id: u64,
}

/// Maximum UI `BeginFrame` ticks to hold interactive resize backpressure
/// before releasing it anyway (~100 ms at 60 Hz), keeping hung or slow tabs
/// from stalling resize indefinitely.
pub const MAX_RESIZE_BACKPRESSURE_FRAMES: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingResizeAck {
    local_surface_id: LocalSurfaceId,
    remaining_frames: u8,
}

/// Maximum cross-process sequential focus handoffs (`AdvanceFocus`) allowed
/// for a single `Tab` / `Shift+Tab` traversal, bounding cycles or abusive
/// child renderers.
const MAX_FOCUS_ADVANCE_HOPS: u8 = 64;

#[derive(Debug, Clone, Copy)]
struct PendingFocusAdvance {
    /// The `AdvanceFocus` handed to `target_root`'s renderer: its number
    /// among the browser's requests of it.
    request_id: u64,
    renderer: RendererId,
    target_root: LocalFrameToken,
    hops: u8,
    from_initial: bool,
    reverse: bool,
}

/// One in-flight [`WebContents::request_idle_frame`] aggregation across every
/// live unthrottled local root in the tab.
struct PendingIdleFrame {
    waiting: Vec<IdleFrameWait>,
    main_frame_token: Option<u64>,
}

struct IdleFrameWait {
    local_root: LocalFrameToken,
    /// The renderer asked, and its request's number.
    renderer: RendererId,
    request_id: u64,
    is_main: bool,
}

/// Converts a [`VisualProperties`] viewport size from physical pixels to CSS
/// pixels, returning `None` when the viewport has not yet been given a
/// positive size.
fn visual_properties_viewport_css(vp: VisualProperties) -> Option<SizeF> {
    if vp.viewport_size.is_empty() {
        return None;
    }
    let scale = if vp.device_scale_factor.is_finite() && vp.device_scale_factor > 0.0 {
        vp.device_scale_factor
    } else {
        1.0
    };
    let physical = vp.viewport_size.to_f32();
    let width = physical.width / scale;
    let height = physical.height / scale;
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then_some(SizeF::new(width, height))
}

/// Stack-allocated [`InputHost`] adapter bridging [`InputRouter`] to
/// `WebContents`'s [`FrameTree`] and UI event callback without cloning.
struct WebContentsInputHost<'a> {
    tab: TabId,
    frame_sink_client_id: u32,
    frame_tree: &'a FrameTree,
    main_visual_properties: VisualProperties,
    on_event: &'a Mutex<ContentsEventCallback>,
}

impl InputHost for WebContentsInputHost<'_> {
    fn main_local_root(&self) -> LocalFrameToken {
        self.frame_tree.root_local_token()
    }

    fn focused_local_root(&self) -> LocalFrameToken {
        self.frame_tree.focused_local_root()
    }

    fn main_frame_sink_id(&self) -> FrameSinkId {
        self.frame_tree
            .root_host()
            .frame_sink_id
            .unwrap_or(FrameSinkId {
                client_id: self.frame_sink_client_id,
                sink_id: 0,
            })
    }

    fn is_main_crashed(&self) -> bool {
        self.frame_tree.root_host().crashed
    }

    fn shown_child_local_roots(&self) -> Vec<LocalFrameToken> {
        self.frame_tree.shown_child_local_roots()
    }

    fn local_root_for_sink(&self, sink: FrameSinkId) -> Option<LocalFrameToken> {
        self.frame_tree.local_root_for_sink(sink)
    }

    fn frame_sink_for_local_root(&self, root: LocalFrameToken) -> Option<FrameSinkId> {
        self.frame_tree
            .live_local_root_host(root)
            .and_then(|host| host.frame_sink_id)
    }

    fn is_local_root_live(&self, root: LocalFrameToken) -> bool {
        self.frame_tree.live_local_root_host(root).is_some()
    }

    fn parent_local_root(&self, child_root: LocalFrameToken) -> Option<LocalFrameToken> {
        self.frame_tree.parent_local_root(child_root)
    }

    fn parent_local_root_and_proxy(
        &self,
        child_root: LocalFrameToken,
    ) -> Option<(LocalFrameToken, RemoteFrameToken)> {
        self.frame_tree.parent_local_root_and_proxy(child_root)
    }

    fn remote_child_local_root(
        &self,
        parent_root: LocalFrameToken,
        remote: RemoteFrameToken,
    ) -> Option<LocalFrameToken> {
        self.frame_tree.remote_child_local_root(parent_root, remote)
    }

    fn local_root_viewport_css(&self, root: LocalFrameToken) -> Option<SizeF> {
        let vp = if root == self.frame_tree.root_local_token() {
            self.main_visual_properties
        } else {
            self.frame_tree
                .live_local_root_host(root)?
                .visual_properties?
        };
        visual_properties_viewport_css(vp)
    }

    fn send_input_event(&mut self, root: LocalFrameToken, event: InputEvent) -> bool {
        self.frame_tree
            .live_local_root_host(root)
            .is_some_and(|host| host.handle.send_input_event(event))
    }

    fn next_request_id(&mut self, root: LocalFrameToken) -> Option<u64> {
        let host = self.frame_tree.live_local_root_host(root)?;
        Some(host.handle.next_request_id())
    }

    fn send_hit_test_at(&mut self, root: LocalFrameToken, point: PointF) -> Option<u64> {
        let host = self.frame_tree.live_local_root_host(root)?;
        let request_id = host.handle.next_request_id();
        host.handle
            .try_send(RendererMsg::HitTestAt { request_id, point })
            .ok()
            .map(|()| request_id)
    }

    fn post_input_ack(&mut self, frame_token: Option<u64>, synthetic: bool) {
        let on_event = self.on_event.lock().unwrap_or_else(|e| e.into_inner());
        on_event(
            Some(self.tab),
            ContentsEvent::InputEventAck {
                frame_token,
                synthetic,
            },
        );
    }
}

/// One in-flight [`WebContents::request_visual_state`] synchronization.
struct PendingVisualState {
    caller_id: u64,
    waiting: Vec<VisualStateWait>,
    synced_roots: HashSet<LocalFrameToken>,
    dirty_roots: HashSet<LocalFrameToken>,
    main_frame_token: Option<u64>,
    waves_left: usize,
}

/// One local root participating in the current visual-state wave.
struct VisualStateWait {
    /// The number of the request of `renderer`.
    internal_id: u64,
    local_root: LocalFrameToken,
    renderer: RendererId,
    sink: FrameSinkId,
    is_main: bool,
    /// `None` while waiting for the renderer's `VisualStateReady`;
    /// `Some(Some(token))` once replied and waiting for Viz `>= token`;
    /// `Some(None)` if the renderer produced no frame (settled immediately).
    reply: Option<Option<u64>>,
}

/// A new window script asked for, as `RendererHostMsg::CreateNewWindow`
/// says.
struct NewWindowAsked<'a> {
    request_id: u64,
    opener: LocalFrameToken,
    url: &'a str,
    name: &'a protocol::BoundedFrameName,
    user_gesture: bool,
    noopener: bool,
    noreferrer: bool,
    referrer_policy: protocol::network::ReferrerPolicy,
    post_data: Option<&'a protocol::network::PostData>,
    form_submission: bool,
}

/// What the browser has of a navigation's initiator, a frame of a tab
/// (`WebContents::initiator_state`): its document's origin and sandbox,
/// as the browser's frame tree has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitiatorState {
    origin: CommittedOrigin,
    sandbox: protocol::sandbox::SandboxFlags,
    policy_container: net::policy_container::PolicyContainer,
    /// Initiator's document URL, for Mixed Content console warnings.
    url: Option<String>,
    /// Authoritative candidate referrer URL from the initiator's `FrameTree`
    /// (walking past `about:srcdoc`), `None` if suppressed (`noreferrer`) or
    /// unavailable.
    referrer: Option<String>,
    /// What tells its document what the navigation's check of its
    /// `form-action` finds: none if its frame has no host.
    reporter: Option<CspReporter>,
}

/// A navigation of a frame of this tab's the renderer asked for, which a
/// frame of another of its tabs initiated (opener script setting a new
/// window's `location`, the new window's first navigation), for the
/// embedder to find that frame (`initiator`) among the renderer's tabs
/// and begin it with what the browser has of it
/// (`WebContents::begin_initiated_elsewhere`): Chromium finds the initiator
/// by its token in a table of every frame's (`RenderFrameHostImpl::FromFrameToken`).
#[derive(Debug)]
pub struct InitiatedElsewhere {
    renderer: RendererId,
    frame_token: FrameToken,
    frame: FrameTreeNodeId,
    initiator: LocalFrameToken,
    /// What answers the renderer's `BeginNavigation`: dropped unanswered
    /// (the embedder found no tab for it), it tells the navigation failed.
    answer: Responder<RendererSender>,
    kind: BeginNavigationKind,
    devtools_initiator: Option<String>,
    history_in_new_child_frame: bool,
    load_flags: LoadFlags,
    has_user_activation: bool,
    referrer_policy: protocol::network::ReferrerPolicy,
}

impl InitiatedElsewhere {
    /// The frame that initiated it, of another tab of the renderer's.
    pub fn initiator(&self) -> LocalFrameToken {
        self.initiator
    }

    /// The renderer that sent the `BeginNavigation` message.
    pub fn renderer(&self) -> RendererId {
        self.renderer
    }
}

/// Who initiated a navigation the renderer asked for.
enum Initiator {
    /// A frame of this tab's.
    Here(FrameTreeNodeId),
    /// One of another tab's, as the browser has it.
    Elsewhere(Box<InitiatorState>),
}

/// What the renderer said of a navigation it asked for: its number for
/// it, and who asked, for DevTools; nothing for the browser's own, but
/// whether its reload bypasses the HTTP cache.
#[derive(Default)]
struct Asked {
    begin: Option<BeginSource>,
    /// The frame that asked: an `about:blank` it navigates to has its
    /// document's origin.
    initiator: Option<FrameTreeNodeId>,
    /// A page of another tab that asked (a link it opened in this one, a
    /// frame of another tab of the renderer's): what the browser has of
    /// it, the initiator in place of a frame of this tab's.
    elsewhere: Option<InitiatorState>,
    devtools_initiator: Option<String>,
    /// A reload that bypasses the HTTP cache (Shift+Reload, DevTools'
    /// `ignoreCache`: Chromium's `RELOAD_BYPASSING_CACHE`).
    bypass_cache: bool,
    /// The renderer's say on how it uses the HTTP cache (a child frame's
    /// in a reload past it), added to the browser's own.
    load_flags: LoadFlags,
    /// A page asked for it (`BeginNavigation`, or `history.back()` and
    /// the like), not the browser.
    renderer_initiated: bool,
    /// Whether the initiating page had transient user activation
    /// (`Sec-Fetch-User`). Browser-initiated navigations (neither
    /// `renderer_initiated` nor `elsewhere`) get `?1` regardless.
    has_user_activation: bool,
    /// Request-level referrer policy override (`Default` inherits the
    /// initiator's `PolicyContainer`).
    referrer_policy: protocol::network::ReferrerPolicy,
    /// Optional HTTP(S) `POST` body from HTML form submission.
    post_data: Option<protocol::network::PostData>,
    /// A form submitted it, `GET` or `POST` (Chromium's
    /// `is_form_submission`): its initiator's `form-action` is asked of
    /// it.
    form_submission: bool,
}

impl Asked {
    fn begin_id(&self) -> Option<u64> {
        self.begin.as_ref().map(|begin| begin.id)
    }

    /// The renderer's navigation, if a renderer asked, won't commit.
    fn dropped(self) {
        if let Some(begin) = self.begin {
            begin.dropped();
        }
    }
}

/// What becomes of a navigation a page may ask for
/// (`WebContents::page_may_navigate_to`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PageNavigation {
    /// The browser loads it.
    Loads,
    /// Another program opens this URL, if any.
    HandsOver(url::Url),
}

/// What a navigation's check of the policies it is asked of decided
/// (`WebContents::check_navigation_csp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavigationCspOutcome {
    Allowed,
    /// A child frame's parent's `frame-src` refused it: it fails as a
    /// load the network refused (Chromium's `ERR_BLOCKED_BY_CSP`), its
    /// error page committing.
    FrameRefused,
    /// Its initiator's `form-action` refused it: it stops, no document
    /// committing (Chromium's `ERR_ABORTED`).
    FormRefused,
}

/// Whether `url` is of a local scheme (Fetch's: `about:`, `blob:`,
/// `data:`), whose document has no response of its own to have policies
/// from.
fn is_local_scheme(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "about" | "blob" | "data"))
}

/// Whether the user's activation of a page of `from` counts for one of `to`
/// it goes on to (Chromium's `ShouldPropagateUserActivation`): both of HTTP
/// or HTTPS, either to either, and of one host or registrable domain.
fn propagates_user_activation(from: &url::Origin, to: &url::Origin) -> bool {
    let web = |origin: &url::Origin| match origin {
        url::Origin::Tuple(scheme, ..) => matches!(scheme.as_str(), "http" | "https"),
        url::Origin::Opaque(_) => false,
    };
    web(from)
        && web(to)
        && Site::of(from).registrable_domain_or_host() == Site::of(to).registrable_domain_or_host()
}

/// Whether two URLs are of one registrable domain, or of one host (Chromium's
/// `SameDomainOrHost`).
fn same_domain_or_host(a: &str, b: &str) -> bool {
    let site = |url: &str| Some(Site::of(&url::Url::parse(url).ok()?.origin()));
    let domain = |site: Site| site.registrable_domain_or_host().map(str::to_owned);
    let (Some(a), Some(b)) = (site(a).and_then(domain), site(b).and_then(domain)) else {
        return false;
    };
    a == b
}

/// What launches this tab's renderers.
struct Launch {
    flags: RendererFlags,
    launcher: RendererLauncher,
    /// Every renderer's messages, and every navigation's events, go here.
    on_event: Arc<Mutex<ContentsEventCallback>>,
}

impl Launch {
    fn process(
        &self,
        viz: &VizSender,
        partition: &StoragePartition,
    ) -> std::io::Result<RenderProcessHost> {
        let on_event = self.on_event.clone();
        RenderProcessHost::launch(
            self.flags.clone(),
            &self.launcher,
            viz.clone(),
            partition.clone(),
            Box::new(move |renderer, msg| {
                let on_event = on_event.lock().unwrap_or_else(|e| e.into_inner());
                on_event(
                    None,
                    match msg {
                        Ok(Routed { local_root, msg }) => ContentsEvent::Renderer {
                            renderer,
                            local_root,
                            msg,
                        },
                        Err(reason) => ContentsEvent::BadMessage { renderer, reason },
                    },
                );
            }),
        )
    }
}

/// 128 bits of the operating system's random numbers, as Chromium's
/// `base::UnguessableToken`.
#[expect(
    clippy::expect_used,
    reason = "the operating system's random numbers, which every platform machopo runs on \
              gives (Chromium's `base::RandBytes` aborts too without them)"
)]
fn random_token() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    bytes
}

/// A tab's main frame token, its stable id for DevTools.
fn devtools_frame_token() -> DevToolsFrameToken {
    DevToolsFrameToken(random_token())
}

/// A fresh, never-reused IPC token for a local root instance.
fn local_frame_token() -> LocalFrameToken {
    LocalFrameToken(random_token())
}

/// An unpredictable 128-bit token for a surface allocation
/// (`base::UnguessableToken` inside `viz::LocalSurfaceId`).
fn embed_token() -> EmbedToken {
    EmbedToken(random_token())
}

/// Upper bound on an out-of-process subframe's CSS or physical extent accepted
/// from an untrusted parent renderer (`protocol::viz::MAX_TEXTURE_SIZE`).
const MAX_SUBFRAME_EXTENT: u32 = protocol::viz::MAX_TEXTURE_SIZE;

/// Sanitizes untrusted CSS-space subframe geometry reported by a parent
/// renderer (`RendererHostMsg::SynchronizeChildVisualProperties`).
fn sanitize_child_geometry(
    size: SizeF,
    viewport_intersection: RectF,
    visible: bool,
    scrolling_disabled: bool,
) -> ChildReportedGeometry {
    #[expect(
        clippy::cast_precision_loss,
        reason = "MAX_SUBFRAME_EXTENT is 16384 (exact in f32)"
    )]
    let max = MAX_SUBFRAME_EXTENT as f32;
    let width = if size.width.is_finite() && size.width > 0.0 {
        size.width.min(max)
    } else {
        0.0
    };
    let height = if size.height.is_finite() && size.height > 0.0 {
        size.height.min(max)
    } else {
        0.0
    };
    let visible = visible && width > 0.0 && height > 0.0;
    let clean_intersection = if visible
        && viewport_intersection.x.is_finite()
        && viewport_intersection.y.is_finite()
        && viewport_intersection.width.is_finite()
        && viewport_intersection.height.is_finite()
        && viewport_intersection.width > 0.0
        && viewport_intersection.height > 0.0
    {
        RectF::new(
            viewport_intersection.x.clamp(0.0, width),
            viewport_intersection.y.clamp(0.0, height),
            viewport_intersection.width.clamp(0.0, width),
            viewport_intersection.height.clamp(0.0, height),
        )
    } else {
        RectF::default()
    };
    ChildReportedGeometry {
        size: SizeF::new(width, height),
        viewport_intersection: clean_intersection,
        visible,
        scrolling_disabled,
    }
}

/// Maximum number of saved `Debugger.setBreakpointByUrl` commands kept per
/// DevTools session for cross-renderer replay.
const MAX_URL_BREAKPOINTS: usize = 256;

/// Maximum number of in-flight client `Debugger.setBreakpointByUrl` requests
/// awaiting their `breakpointId` answer per DevTools session.
const MAX_PENDING_URL_BREAKPOINTS: usize = 64;

/// Client-originated `Debugger.*` commands that change the browser's saved
/// URL breakpoint set for a DevTools session.
enum ParsedDebuggerCommand {
    SetBreakpointByUrl { call_id: i32, command: String },
    RemoveBreakpoint { breakpoint_id: String },
    Disable,
}

/// Browser-tracked URL breakpoints for one DevTools session.
///
/// V8's `V8InspectorSession::state()` does not serialize URL breakpoints
/// (`V8DebuggerAgentImpl::m_urlBreakpoints`). Tracking client-originated
/// `Debugger.setBreakpointByUrl` commands in the browser rather than inside the
/// renderer-written state cookie lets the browser replay only explicit
/// client-requested breakpoints across renderer swaps without allowing a
/// compromised renderer to inject arbitrary CDP commands into the next
/// renderer.
#[derive(Default)]
struct BrowserUrlBreakpoints {
    /// Client `Debugger.setBreakpointByUrl` calls awaiting V8's `breakpointId`,
    /// oldest first (`<= MAX_PENDING_URL_BREAKPOINTS`).
    asked: VecDeque<(i32, String)>,
    /// Active `(breakpointId, {"method":"Debugger.setBreakpointByUrl","params":...})`
    /// entries in insertion order (`<= MAX_URL_BREAKPOINTS`).
    set: VecDeque<(String, String)>,
    /// Negative call IDs currently in flight for browser-initiated replays on
    /// the current renderer; their replies are swallowed before reaching the
    /// external DevTools client.
    restoring: Vec<i32>,
    /// Next negative call ID to allocate for browser-initiated replays.
    next_restore_id: i32,
}

impl BrowserUrlBreakpoints {
    fn parse_client_command(message: &str) -> Option<ParsedDebuggerCommand> {
        if !message.contains("Debugger.") {
            return None;
        }
        let command: serde_json::Value = serde_json::from_str(message).ok()?;
        let method = command.get("method")?.as_str()?;
        match method {
            "Debugger.setBreakpointByUrl" => {
                let call_id = command
                    .get("id")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|id| i32::try_from(id).ok())?;
                let params = command
                    .get("params")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let saved = serde_json::json!({
                    "method": "Debugger.setBreakpointByUrl",
                    "params": params,
                });
                Some(ParsedDebuggerCommand::SetBreakpointByUrl {
                    call_id,
                    command: saved.to_string(),
                })
            }
            "Debugger.removeBreakpoint" => {
                let breakpoint_id = command
                    .get("params")
                    .and_then(|params| params.get("breakpointId"))
                    .and_then(serde_json::Value::as_str)?
                    .to_owned();
                Some(ParsedDebuggerCommand::RemoveBreakpoint { breakpoint_id })
            }
            "Debugger.disable" => Some(ParsedDebuggerCommand::Disable),
            _ => None,
        }
    }

    fn apply_client_command(&mut self, parsed: ParsedDebuggerCommand) {
        match parsed {
            ParsedDebuggerCommand::SetBreakpointByUrl { call_id, command } => {
                self.asked.retain(|(existing, _)| *existing != call_id);
                if self.asked.len() >= MAX_PENDING_URL_BREAKPOINTS {
                    let _ = self.asked.pop_front();
                }
                self.asked.push_back((call_id, command));
            }
            ParsedDebuggerCommand::RemoveBreakpoint { breakpoint_id } => {
                self.set.retain(|(known, _)| known != &breakpoint_id);
            }
            ParsedDebuggerCommand::Disable => {
                self.set.clear();
                self.asked.clear();
            }
        }
    }

    /// Processes an authorized `RendererHostMsg::DevToolsMessage` from the
    /// renderer currently owning this session. Returns `true` if `message` is
    /// the reply to a browser-initiated breakpoint replay (and must be
    /// swallowed rather than forwarded to the DevTools client).
    fn answered(&mut self, message: &str) -> bool {
        if self.asked.is_empty() && self.restoring.is_empty() {
            return false;
        }
        let Ok(answer) = serde_json::from_str::<serde_json::Value>(message) else {
            return false;
        };
        let Some(call_id) = answer
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .and_then(|id| i32::try_from(id).ok())
        else {
            return false;
        };
        if let Some(pos) = self.asked.iter().position(|(id, _)| *id == call_id)
            && let Some((_, command)) = self.asked.remove(pos)
            && let Some(id) = answer
                .get("result")
                .and_then(|result| result.get("breakpointId"))
                .and_then(serde_json::Value::as_str)
        {
            self.set.retain(|(known, _)| known != id);
            if self.set.len() >= MAX_URL_BREAKPOINTS {
                let _ = self.set.pop_front();
            }
            self.set.push_back((id.to_owned(), command));
        }
        if self.restoring.contains(&call_id) {
            self.restoring.retain(|&id| id != call_id);
            return true;
        }
        false
    }

    /// Replays all saved `Debugger.setBreakpointByUrl` commands to `handle`
    /// under fresh negative call IDs so their replies are swallowed.
    fn replay_to(&mut self, session_id: &str, handle: &RendererHandle) {
        self.restoring.clear();
        for (_, command) in &self.set {
            let Ok(serde_json::Value::Object(mut obj)) = serde_json::from_str(command) else {
                continue;
            };
            self.next_restore_id = if self.next_restore_id <= i32::MIN.saturating_add(1) {
                -1
            } else {
                self.next_restore_id.saturating_sub(1)
            };
            let id = self.next_restore_id;
            obj.insert("id".to_owned(), id.into());
            self.restoring.push(id);
            handle.send(RendererMsg::DevToolsMessage {
                session: session_id.to_owned(),
                message: serde_json::Value::Object(obj).to_string(),
                interrupt: false,
            });
        }
    }
}

/// A DevTools session of the browser's attached to the tab, or to a frame
/// of it whose document is in a renderer of its own (Chromium's
/// `RenderFrameDevToolsAgentHost` is one for each local root).
struct DevToolsSession {
    id: String,
    /// The frame it is of, and the local root it was last attached at; the
    /// page's own if none.
    frame: Option<(FrameTreeNodeId, LocalFrameToken)>,
    /// What it has on in the renderer, as that last told.
    state: Option<DevToolsSessionState>,
    /// RAII registration on the attached renderer's `RenderProcessHost` so
    /// `ScriptPaused` is only honored while at least one session is attached.
    attachment: Option<DevToolsSessionAttachment>,
    /// Client-requested `Debugger.setBreakpointByUrl` breakpoints replayed
    /// across renderer swaps by the browser.
    url_breakpoints: BrowserUrlBreakpoints,
}

/// A frame of the tab's whose document is in a renderer of its own: a
/// DevTools target (Chrome's `iframe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTarget {
    /// The frame's id (its `DevToolsFrameToken`), which is the target's.
    pub id: String,
    /// The nearest frame above it that is a target too; the page if none.
    pub parent: Option<String>,
    /// The frame it is a child of (CDP's `parentFrameId`).
    pub parent_frame: Option<String>,
    pub url: String,
}

/// Converts sanitized CSS-space subframe geometry into physical pixels and
/// throttling status at `dsf`.
fn physical_subframe_geometry(geometry: ChildReportedGeometry, dsf: f32) -> (Size, RectF, bool) {
    let scale = if dsf.is_finite() && dsf > 0.0 {
        dsf
    } else {
        1.0
    };
    let to_px = |css: f32| -> u32 {
        base::numerics::clamp_round::<u32>(f64::from(css) * f64::from(scale))
            .min(MAX_SUBFRAME_EXTENT)
    };
    let size = Size::new(to_px(geometry.size.width), to_px(geometry.size.height));
    let intersection = if geometry.visible && !geometry.viewport_intersection.is_empty() {
        RectF::new(
            geometry.viewport_intersection.x * scale,
            geometry.viewport_intersection.y * scale,
            geometry.viewport_intersection.width * scale,
            geometry.viewport_intersection.height * scale,
        )
    } else {
        RectF::default()
    };
    let throttled = !geometry.visible || intersection.is_empty();
    (size, intersection, throttled)
}

/// A fresh, never-reused IPC token for a remote frame proxy instance.
fn remote_frame_token() -> RemoteFrameToken {
    RemoteFrameToken(random_token())
}

/// The script engine of a subframe's document at `url` that has it from
/// the renderer it belongs in, whatever its own start declares; `None`
/// for one that goes by what it declares (a document with a site of its
/// own, which a renderer of that site and engine takes).
///
/// - `about:srcdoc` is its parent's (Chromium keeps it in its parent's
///   `SiteInstance`).
/// - One with no site (a `data:` URL's, an opaque `blob:`'s) stays in its
///   parent's renderer, or in its own if that navigated it: that
///   renderer's.
/// - `about:blank` has its initiator's origin, and so its site: its
///   initiator's, its parent's with none.
///
/// A renderer runs one engine, and one found by site and engine is locked
/// to both: were these to go by their own start, each whose engine isn't
/// its parent's would get a new renderer locked to no site.
fn inherited_script_engine(
    hosts: &RenderProcessHosts,
    url: &str,
    has_site: bool,
    parent: &FrameHost,
    current: &FrameHost,
    initiator: Option<RendererId>,
) -> Option<ScriptEngineKind> {
    let engine_of = |renderer: RendererId| {
        hosts
            .host_by_id(renderer)
            .filter(|host| !host.is_ending())
            .and_then(RenderProcessHost::script_engine)
    };
    let about = crate::loader::about_path(url);
    let (parent, current_renderer) = (parent.renderer_id(), current.renderer_id());
    if about == Some("srcdoc") {
        return engine_of(parent);
    }
    if !has_site {
        let stays =
            !current.crashed && (current_renderer == parent || initiator == Some(current_renderer));
        return engine_of(if stays { current_renderer } else { parent });
    }
    if about == Some("blank") {
        return initiator.and_then(engine_of).or_else(|| engine_of(parent));
    }
    None
}

/// A traversal within a document sent to `renderer` (`local_root`, `frame` /
/// `local_token`) as its request `request`, navigation `navigation_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SentTraversal {
    renderer: RendererId,
    local_root: LocalFrameToken,
    frame: FrameTreeNodeId,
    local_token: LocalFrameToken,
    request: u64,
    navigation_id: u64,
}

/// Renderer provenance of a navigation being committed: the renderer's
/// `BeginNavigation` it answers (so `begin_id` is forgotten when committing
/// into a different renderer, and that renderer is told if the commit
/// fails) and which renderer hosted the initiating frame (so inline
/// `data:` / opaque `blob:` navigations stay with their initiator).
#[derive(Default)]
struct CommitSource {
    begin: Option<BeginSource>,
    initiator_renderer: Option<RendererId>,
}

impl CommitSource {
    /// The renderer that sent `BeginNavigation`, if one did.
    fn begin_renderer(&self) -> Option<RendererId> {
        self.begin.as_ref().map(|begin| begin.renderer)
    }
}

/// `content::OpenURLParams`: a link to open in another tab, which the new
/// tab navigates to as the page that asked (`WebContents::navigate_opened`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenUrlParams {
    pub url: String,
    pub disposition: WindowOpenDisposition,
    /// The origin of the document whose link it is (`initiator_origin`),
    /// from the browser's frame tree: the new tab's navigation is that
    /// page's, for its `SameSite` cookies and an `about:blank`'s origin.
    initiator: CommittedOrigin,
    /// What the new tab's documents are sandboxed by: its opener's
    /// document's flags, unless they let its windows escape them
    /// (`allow-popups-to-escape-sandbox`).
    sandbox: protocol::sandbox::SandboxFlags,
    /// The policy container of the document whose link it is, which a
    /// document of a local scheme it opens inherits.
    policy_container: net::policy_container::PolicyContainer,
    /// Whether the opening page had transient user activation
    /// (`OpenURLParams::user_gesture` / `Sec-Fetch-User`).
    has_user_activation: bool,
    /// Authoritative candidate referrer URL of the opening frame (`None` when
    /// suppressed by `noreferrer`).
    referrer: Option<String>,
    /// Request-level referrer policy override (`NoReferrer` when `noreferrer`).
    referrer_policy: protocol::network::ReferrerPolicy,
    /// Optional HTTP(S) `POST` body carried from `CreateNewWindow`.
    post_data: Option<protocol::network::PostData>,
    /// A form opened it (`CreateNewWindow`'s), whose document's
    /// `form-action` is asked of it, and what tells that document what
    /// that finds.
    form_submission: bool,
    reporter: Option<CspReporter>,
}

/// A new window script asked for (`RendererHostMsg::CreateNewWindow`,
/// Chromium's `CreateNewWindowParams`), for the embedder to open
/// (`take_new_windows`) and answer at once, its renderer waiting
/// (`window_opened`, `window_ignored`, `window_not_opened`): as
/// `RenderFrameHostImpl::CreateNewWindow` has the delegate show the new
/// contents before it replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWindowParams {
    request_id: u64,
    /// The frame whose script opened it, and the renderer hosting that frame.
    opener: LocalFrameToken,
    opener_renderer: RendererId,
    /// What it navigates to once made; empty: none (it stays at its
    /// initial `about:blank`).
    pub url: String,
    /// Its name (`window.name`): empty for none.
    pub name: protocol::BoundedFrameName,
    /// It opens in a browsing context group of its own, with no opener,
    /// its navigation the browser's (`opener_suppressed`): a new tab as a
    /// link's (`open_url_params`), not one in the opener's renderer.
    pub noopener: bool,
    /// The origin of the opener's document: its initial `about:blank`'s,
    /// and its navigation's initiator.
    initiator: CommittedOrigin,
    /// What its documents are sandboxed by: the opener's document's flags,
    /// unless they let its windows escape them.
    sandbox: protocol::sandbox::SandboxFlags,
    /// Whether the opener's active document had `SandboxFlags::NAVIGATION`,
    /// making it this auxiliary window's one permitted sandboxed navigator.
    opener_sandboxed_navigation: bool,
    /// Its initial `about:blank`'s policy container: the opener's
    /// document's (HTML's creator's), with the opener's top-level
    /// document's opener policy, if the opener is of its origin.
    policy_container: net::policy_container::PolicyContainer,
    /// Whether the opener's window had transient user activation.
    has_user_activation: bool,
    /// Authoritative candidate referrer URL of the opener (`None` when
    /// suppressed by `noreferrer`).
    referrer: Option<String>,
    /// Request-level referrer policy override (`NoReferrer` when `noreferrer`).
    referrer_policy: protocol::network::ReferrerPolicy,
    /// Optional HTTP(S) `POST` body when a `<form method="post">` targets a
    /// new window.
    post_data: Option<protocol::network::PostData>,
    /// A form opened it, and what tells its document what the check of
    /// its `form-action` finds (`OpenUrlParams`').
    form_submission: bool,
    reporter: Option<CspReporter>,
    /// Stripped URL of a same-origin opener's top-level document for COOP
    /// navigation reporting on the popup's initial `about:blank` navigation.
    initial_coop_url: Option<String>,
    /// Live reporting source of a same-origin opener's top-level document for
    /// COOP `navigation-from-response` reports on the popup's initial
    /// navigation.
    initial_coop_reporting_source: Option<net::ReportingSourceId>,
}

impl NewWindowParams {
    /// A noopener window's navigation, as a link's new tab's
    /// (`WebContents::navigate_opened`): shown, to its URL or
    /// `about:blank`.
    pub fn open_url_params(&self) -> OpenUrlParams {
        OpenUrlParams {
            url: if self.url.is_empty() {
                "about:blank".to_owned()
            } else {
                self.url.clone()
            },
            disposition: WindowOpenDisposition::NewForegroundTab,
            initiator: self.initiator.clone(),
            sandbox: self.sandbox,
            policy_container: self.policy_container.clone(),
            has_user_activation: self.has_user_activation,
            referrer: self.referrer.clone(),
            referrer_policy: self.referrer_policy,
            post_data: if self.url.is_empty() {
                None
            } else {
                self.post_data.clone()
            },
            form_submission: self.form_submission && !self.url.is_empty(),
            reporter: self.reporter,
        }
    }
}

/// Maximum blocked popups retained per main-frame document for the popup
/// blocker UI (Chromium's `blocked_content::kMaximumNumberOfPopups`).
pub const MAX_BLOCKED_POPUPS: usize = 25;

/// A popup blocked by the popup blocker on the current main-frame document
/// (Chromium's `PopupBlockerTabHelper` entry), retained so the embedder can
/// list it and reopen it on demand as a foreground tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedPopup {
    /// Display string shown by the popup blocker UI (the pre-validated target
    /// URL, or `"about:blank"` when empty or disallowed).
    pub display_url: String,
    /// Pre-validated parameters ready for
    /// [`WebContents::navigate_opened`] when the user chooses to open it.
    pub open_params: OpenUrlParams,
    /// It was for another program's URL, which opens in no tab: that URL, and
    /// who asked.
    handed_over: Option<(url::Url, ExternalProtocolInitiator)>,
}

/// The longest title a tab takes, in UTF-16 code units (Chromium's
/// `kMaxTitleChars`): the renderer truncates before sending `UpdateTitle`,
/// and the browser rejects longer titles with `BadMessageReason::InvalidTitle`.
pub const MAX_TITLE_CHARS: usize = protocol::MAX_TITLE_UTF16_UNITS;

impl WebContents {
    /// Creates a tab in a new, independent [`BrowsingInstanceId`].
    pub fn new(
        tab: TabId,
        hosts: &mut RenderProcessHosts,
        flags: RendererFlags,
        launcher: RendererLauncher,
        viz: impl Into<VizSender>,
        partition: StoragePartition,
        on_event: ContentsEventCallback,
    ) -> std::io::Result<Self> {
        Self::new_in_browsing_instance(
            tab,
            hosts,
            BrowsingInstanceId::new(),
            flags,
            launcher,
            viz,
            partition,
            on_event,
        )
    }

    /// Creates a tab belonging to `browsing_instance`: subsequent navigations
    /// to a site already hosted in the same `browsing_instance` (with the same
    /// script engine) share that `RenderProcessHost`.
    #[expect(
        clippy::too_many_arguments,
        reason = "creating a tab takes its host table, browsing instance, flags, launcher, viz, storage, and callback"
    )]
    pub fn new_in_browsing_instance(
        tab: TabId,
        hosts: &mut RenderProcessHosts,
        browsing_instance: BrowsingInstanceId,
        flags: RendererFlags,
        launcher: RendererLauncher,
        viz: impl Into<VizSender>,
        partition: StoragePartition,
        on_event: ContentsEventCallback,
    ) -> std::io::Result<Self> {
        let viz = viz.into();
        // One frame sink per renderer instance (client 0 is the browser's own).
        let client_id = frame_sink_client_id(tab);
        let mut sink_ids = SequenceNumber::starting_at(1);
        let frame_sink_id = FrameSinkId {
            client_id,
            sink_id: sink_ids.get_next(),
        };
        let local_surface_id_allocator = ParentLocalSurfaceIdAllocator::new(embed_token());
        let visual_properties = VisualProperties {
            viewport_size: Size::new(0, 0),
            device_scale_factor: 1.0,
            local_surface_id: local_surface_id_allocator.current(),
            viewport_intersection: None,
            throttled: false,
            scrolling_disabled: false,
        };
        let launch = Launch {
            flags,
            launcher,
            on_event: Arc::new(Mutex::new(on_event)),
        };
        let mut process = launch.process(&viz, &partition)?;
        let page_token = PageToken(PAGE_TOKENS.get_next());
        let devtools_frame_token = devtools_frame_token();
        let local_root = local_frame_token();
        let root = FrameTreeNodeId::new();
        let mut frame_sinks = HostFrameSinks::default();
        register_main_frame_sink(
            &mut frame_sinks,
            &viz,
            frame_sink_id,
            &process.handle_for(local_root),
        );
        let handle = process.create_local_root(LocalRootInit {
            local_root,
            devtools_frame_token,
            page: page_token,
            is_main_frame: true,
            parent: None,
            replication: FrameReplicationState::default(),
            replaces: None,
            opener: None,
            permitted_sandboxed_navigator: None,
            opened_by_script: false,
            frame_sink_id,
            visual_properties,
            hidden: false,
            focused: false,
            is_focused_frame: true,
        });
        let site_instance = hosts.add(browsing_instance, process, local_root, tab, root);
        let frame_tree = FrameTree::new_with_host(
            root,
            devtools_frame_token,
            FrameHost::new_local_root(site_instance, handle, local_root, frame_sink_id),
        );
        Ok(Self {
            tab,
            page_token,
            frame_tree,
            frame_sink_client_id: client_id,
            sink_ids,
            partition,
            viz,
            frame_sinks,
            navigation_ids: SequenceNumber::starting_at(1),
            document_navigation_id: 0,
            controller: NavigationController::default(),
            local_surface_id_allocator,
            visual_properties,
            desired_resize: None,
            resize_ack_pending: None,
            activated_surface: None,
            view_screen_rect: None,
            window_screen_rect: None,
            screen_info: None,
            committed_url: None,
            shown_navigation: None,
            document_navigation_url: None,
            title: String::new(),
            opened: Vec::new(),
            new_windows: Vec::new(),
            initiated_elsewhere: Vec::new(),
            opens_windows: false,
            block_popups_override: None,
            blocked_popups: Vec::new(),
            blocked_popup_total: 0,
            popup_allowed_on_page: false,
            close_requested: false,
            visible: true,
            focused: false,
            cache_disabled: false,
            entries_heard: HashMap::new(),
            same_document_traversals: Vec::new(),
            launch,
            input_router: InputRouter::default(),
            devtools_sessions: Vec::new(),
            last_devtools_message_swallowed: false,
            renderer_replaced: false,
            opener: None,
            permitted_sandboxed_navigator: None,
            opened_by_script: false,
            is_as_a_page_opened_it: false,
            initial_coop_reporter: None,
            focus_requested: false,
            popup_root: None,
            popup_menu: None,
            popup_menu_hidden: false,
            webdriver_asked: HashMap::new(),
            webdriver_replies: Vec::new(),
            report_deliveries: HashMap::new(),
            webdriver_dropped: Vec::new(),
            webdriver_failed: Vec::new(),
            devtools_ended: Vec::new(),
            told_history_length: 0,
            fallback_sink: None,
            sink_drawn: false,
            viz_frame_tokens: HashMap::new(),
            visual_states: Vec::new(),
            idle_frames: Vec::new(),
            pending_focus_advance: None,
            text_input_states: HashMap::new(),
            selection_owner: None,
            fullscreen: FullscreenCoordinator::new(),
            storage_access_prompt_enabled: false,
            pending_storage_access_prompt: None,
            clipboard_read: None,
            clipboard_read_ids: SequenceNumber::starting_at(1),
            dialogs: JavaScriptDialogs::new(),
            external_protocols: ExternalProtocolRequests::new(),
        })
    }

    /// Creates the tab for a new window `params` opened by script in `opener`
    /// (`WebContentsImpl::CreateNewWindow`), sharing `opener`'s renderer and
    /// `SiteInstance` without sending `CreateLocalRoot`: the renderer creates
    /// its page and local root synchronously when it receives
    /// `CreateNewWindowReply::Created` (from [`window_opened`](Self::window_opened)).
    ///
    /// Configures the initial `about:blank` origin (accounting for sandbox),
    /// clones `opener`'s `sessionStorage` namespace, grants the new frame sink,
    /// and registers a dedicated initial subresource/cookie/blob loader on the
    /// shared host, returning `(contents, initial_loader)`.
    ///
    /// Returns `None` if `params.noopener` is set, if `opener`'s host is no
    /// longer in `hosts`, or if the host's process lock refuses the initial
    /// loader.
    #[expect(
        clippy::too_many_arguments,
        reason = "creating a shared-process window tab takes its host table, opener, params, flags, launcher, viz, and callback"
    )]
    pub fn new_window_in(
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &NewWindowParams,
        flags: RendererFlags,
        launcher: RendererLauncher,
        viz: impl Into<VizSender>,
        on_event: ContentsEventCallback,
    ) -> Option<(Self, u64)> {
        if params.noopener {
            return None;
        }
        let viz = viz.into();
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "tab ids count the tabs opened: far fewer than u32::MAX"
        )]
        let client_id = tab.0 + 1;
        let mut sink_ids = SequenceNumber::starting_at(1);
        let frame_sink_id = FrameSinkId {
            client_id,
            sink_id: sink_ids.get_next(),
        };
        let local_surface_id_allocator = ParentLocalSurfaceIdAllocator::new(embed_token());
        let visual_properties = VisualProperties {
            viewport_size: Size::new(0, 0),
            device_scale_factor: 1.0,
            local_surface_id: local_surface_id_allocator.current(),
            viewport_intersection: None,
            throttled: false,
            scrolling_disabled: false,
        };
        let page_token = PageToken(PAGE_TOKENS.get_next());
        let devtools_frame_token = devtools_frame_token();
        let local_root = local_frame_token();
        let root = FrameTreeNodeId::new();
        let opener_node = opener
            .frame_tree
            .lookup_local(params.opener_renderer, params.opener)
            .and_then(|lookup| match lookup {
                LocalLookup::Current(node) => Some(node),
                LocalLookup::Speculative(_) | LocalLookup::Retired => None,
            });
        let opener_site = opener_node
            .and_then(|node| opener.frame_tree.host(node))
            .map(|host| &host.site_instance)
            .unwrap_or_else(|| opener.main_site_instance());
        let opened_by = (opener.tab, opener_node.unwrap_or(opener.frame_tree.root()));
        // Build the initial `about:blank` origin and loader params before
        // mutating `hosts` so a process lock mismatch leaves `hosts` untouched.
        let initial_sandbox = params.sandbox;
        let initial_committed = if initial_sandbox.contains(protocol::sandbox::SandboxFlags::ORIGIN)
        {
            CommittedOrigin::opaque()
        } else {
            params.initiator.clone()
        };
        let initial_site = site::Site::of(&initial_committed.origin);
        let initial_site_str = (!initial_site.is_opaque()).then(|| initial_site.serialize());
        let loader_params = crate::render_process_host::LoaderParams {
            // A top-level document, the new tab's.
            top_frame: net::TopFrameId::unique(),
            reporting_source: None,
            document_url: "about:blank".to_owned(),
            reporting_target: Some((
                Some(local_root),
                protocol::reporting::ReportTarget::Frame(local_root),
            )),
            origin: initial_committed.origin.clone(),
            permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                None,
                &[],
                Vec::new(),
                initial_committed.origin.clone(),
            )),
            top_level_origin: initial_committed
                .origin
                .is_tuple()
                .then(|| initial_committed.origin.clone()),
            top_level_credentials: None,
            storage_key: site::StorageKey::of_frame(&initial_committed.origin, std::iter::empty()),
            trusted: protocol::network::TrustedParams {
                site_for_cookies: initial_site_str.clone(),
                top_frame_site: initial_site_str.clone(),
                frame_site: initial_site_str,
                initiator: Some(crate::frame_tree::serialize_origin(
                    &initial_committed.origin,
                )),
                is_main_frame_navigation: false,
                has_user_activation: false,
                has_storage_access: false,
                embedder_policy: Default::default(),
                referrer: None,
                referrer_policy: Default::default(),
            },
            policy_container: params.policy_container.clone(),
            // Its opener's browsing instance's, which it shares.
            isolation: (params.policy_container.opener_policy
                == CrossOriginOpenerPolicy::SameOriginPlusCoep)
                .then(|| initial_committed.origin.clone()),
        };
        let initial_loader = hosts
            .host(opener_site)?
            .register_loader(loader_params)
            .ok()?;
        let site_instance = hosts.share(opener_site, local_root, tab, root)?;
        let host = hosts.host_mut(&site_instance)?;
        let mut frame_sinks = HostFrameSinks::default();
        register_main_frame_sink(
            &mut frame_sinks,
            &viz,
            frame_sink_id,
            &host.handle_for(local_root),
        );
        let handle = host.add_local_root_sink(local_root, frame_sink_id);
        let mut frame_tree = FrameTree::new_with_host(
            root,
            devtools_frame_token,
            FrameHost::new_local_root(site_instance, handle.clone(), local_root, frame_sink_id),
        );
        frame_tree.set_main_frame_sandbox(params.sandbox);
        frame_tree.set_initial_origin(params.initiator.clone(), params.policy_container.clone());
        frame_tree.set_initial_loader(handle.id(), initial_loader);
        frame_tree.set_name(root, params.name.clone());
        if frame_tree.may_open_local_files(root) {
            handle.set_file_access(true);
        }
        let partition = opener.partition.clone();
        partition.dom_storage().clone_namespace(opener.tab, tab);
        let launch = Launch {
            flags,
            launcher,
            on_event: Arc::new(Mutex::new(on_event)),
        };
        let contents = Self {
            tab,
            page_token,
            frame_tree,
            frame_sink_client_id: client_id,
            sink_ids,
            partition,
            viz,
            frame_sinks,
            navigation_ids: SequenceNumber::starting_at(1),
            document_navigation_id: 0,
            controller: NavigationController::default(),
            local_surface_id_allocator,
            visual_properties,
            desired_resize: None,
            resize_ack_pending: None,
            activated_surface: None,
            view_screen_rect: None,
            window_screen_rect: None,
            screen_info: None,
            committed_url: None,
            shown_navigation: None,
            document_navigation_url: None,
            title: String::new(),
            opened: Vec::new(),
            new_windows: Vec::new(),
            initiated_elsewhere: Vec::new(),
            opens_windows: opener.opens_windows,
            block_popups_override: opener.block_popups_override,
            blocked_popups: Vec::new(),
            blocked_popup_total: 0,
            popup_allowed_on_page: false,
            close_requested: false,
            visible: true,
            focused: false,
            cache_disabled: false,
            entries_heard: HashMap::new(),
            same_document_traversals: Vec::new(),
            launch,
            input_router: InputRouter::default(),
            devtools_sessions: Vec::new(),
            last_devtools_message_swallowed: false,
            renderer_replaced: false,
            opener: Some(opened_by),
            permitted_sandboxed_navigator: params.opener_sandboxed_navigation.then_some(opened_by),
            opened_by_script: true,
            is_as_a_page_opened_it: true,
            initial_coop_reporter: params
                .initial_coop_url
                .clone()
                .map(|url| (url, params.initial_coop_reporting_source)),
            focus_requested: false,
            popup_root: None,
            popup_menu: None,
            popup_menu_hidden: false,
            webdriver_asked: HashMap::new(),
            webdriver_replies: Vec::new(),
            report_deliveries: HashMap::new(),
            webdriver_dropped: Vec::new(),
            webdriver_failed: Vec::new(),
            devtools_ended: Vec::new(),
            told_history_length: 0,
            fallback_sink: None,
            sink_drawn: false,
            viz_frame_tokens: HashMap::new(),
            visual_states: Vec::new(),
            idle_frames: Vec::new(),
            pending_focus_advance: None,
            text_input_states: HashMap::new(),
            selection_owner: None,
            fullscreen: FullscreenCoordinator::new(),
            storage_access_prompt_enabled: false,
            pending_storage_access_prompt: None,
            clipboard_read: None,
            clipboard_read_ids: SequenceNumber::starting_at(1),
            dialogs: JavaScriptDialogs::new(),
            external_protocols: ExternalProtocolRequests::new(),
        };
        Some((contents, initial_loader))
    }

    fn main_site_instance(&self) -> &Rc<SiteInstance> {
        &self.frame_tree.root_host().site_instance
    }

    fn main_handle(&self) -> &RendererHandle {
        &self.frame_tree.root_host().handle
    }

    fn main_frame_sink_id(&self) -> FrameSinkId {
        self.frame_tree
            .root_host()
            .frame_sink_id
            .unwrap_or(FrameSinkId {
                client_id: self.frame_sink_client_id,
                sink_id: 0,
            })
    }

    pub fn tab(&self) -> TabId {
        self.tab
    }

    /// This tab's page identity (`blink::Page`).
    pub fn page_token(&self) -> PageToken {
        self.page_token
    }

    /// This tab's browsing instance (`content::BrowsingInstance`).
    pub fn browsing_instance(&self) -> BrowsingInstanceId {
        self.main_site_instance().browsing_instance()
    }

    /// The main frame's token: what DevTools calls the tab and its main
    /// frame (its target id, written as `DevToolsFrameToken` writes it).
    pub fn devtools_frame_token(&self) -> DevToolsFrameToken {
        self.frame_tree.root_devtools_token()
    }

    /// Whether `renderer` is this tab's live main-frame renderer.
    pub fn is_current_renderer(&self, renderer: RendererId) -> bool {
        renderer == self.main_handle().id() && !self.is_crashed()
    }

    /// Whether `renderer` currently hosts any live frame (`current` or
    /// `speculative`, main frame or out-of-process subframe) in this tab.
    pub fn has_renderer(&self, renderer: RendererId) -> bool {
        self.frame_tree.has_live_renderer(renderer)
    }

    /// The renderer owning `frame` in this tab, if any.
    pub fn renderer_of_local(&self, frame: LocalFrameToken) -> Option<RendererId> {
        let node = self.frame_tree.node_of_local(frame)?;
        let host = self.frame_tree.host(node)?;
        if host.local_token == frame {
            return Some(host.renderer_id());
        }
        self.frame_tree
            .speculative_host(node)
            .filter(|spec| spec.local_token == frame)
            .map(FrameHost::renderer_id)
    }

    /// The tab's main renderer now (`RenderFrameHost::GetProcess`'s id):
    /// another once a renderer is launched in the place of one that has gone.
    pub fn renderer_id(&self) -> RendererId {
        self.main_handle().id()
    }

    /// The tab's frames: the main frame, and the child frames its renderers
    /// told of.
    pub fn frame_tree(&self) -> &FrameTree {
        &self.frame_tree
    }

    /// The main frame sink this tab's renderer submits to: another once a
    /// renderer is launched again.
    pub fn frame_sink_id(&self) -> FrameSinkId {
        self.main_frame_sink_id()
    }

    /// The process its renderer is in, which Viz counts the main frame
    /// sink's shared images under.
    pub fn frame_sink_process(&self) -> ChildProcessId {
        self.main_handle().id().child_process_id()
    }

    /// Every active `FrameSinkId` owned by local roots in this tab (main frame
    /// plus any out-of-process child local roots).
    pub fn all_frame_sink_ids(&self) -> Vec<FrameSinkId> {
        self.frame_tree
            .distinct_local_roots()
            .into_iter()
            .filter_map(|host| host.frame_sink_id)
            .collect()
    }

    /// The end Viz tells this tab's main renderer's compositor by
    /// (`BeginFrame`s, pixels returned, a context lost), registered with
    /// Viz under [`frame_sink_id`](Self::frame_sink_id)
    /// (`VizMsg::RegisterFrameSinkId`). What Viz tells the browser of the
    /// sink comes by Viz's own way ([`viz_host_event`]).
    pub fn frame_sink_client(&self) -> FrameSinkClient {
        self.main_handle().frame_sink_client()
    }

    /// A GPU process is started in place of one gone: it is told the
    /// tab's sinks again, and which embeds which, as the one gone was told
    /// (Chromium's `HostFrameSinkManager::RegisterAfterConnectionLoss`).
    /// Before the renderers' grants are told it again.
    pub fn gpu_process_started_again(&self) {
        self.frame_sinks.tell_again(&self.viz);
    }

    /// The surface the tab's frames go to, for the embedder to show
    /// (`RenderWidgetHostViewAura`'s `SurfaceId`, embedded by the browser's
    /// compositor with a `SurfaceLayer`).
    pub fn surface_id(&self) -> SurfaceId {
        SurfaceId {
            frame_sink_id: self.main_frame_sink_id(),
            local_surface_id: self.visual_properties.local_surface_id,
        }
    }

    /// Maximum duration a cross-site process-swap fallback surface is kept
    /// alive in Viz before being invalidated if the new renderer stalls before
    /// its first frame (matches Chromium's 4-second paint-holding timeout).
    pub const FALLBACK_SINK_TIMEOUT: Duration = Duration::from_secs(4);

    /// Acceptable [`SurfaceRange`] for embedding this tab's main surface:
    /// starts at [`fallback_surface_id`](Self::fallback_surface_id) during a
    /// cross-site process swap, otherwise allows fallback to earlier active
    /// versions under the same `(FrameSinkId, EmbedToken)` during resizes.
    pub fn surface_range(&self) -> SurfaceRange {
        let end = self.surface_id();
        let start = self.fallback_surface_id().or_else(|| {
            let lsid = end.local_surface_id;
            (lsid.parent_sequence_number > 0 || lsid.child_sequence_number > 0).then_some(
                SurfaceId {
                    frame_sink_id: end.frame_sink_id,
                    local_surface_id: LocalSurfaceId {
                        parent_sequence_number: 0,
                        child_sequence_number: 0,
                        embed_token: lsid.embed_token,
                    },
                },
            )
        });
        SurfaceRange::new(start, end)
    }

    /// What shows in [`surface_id`](Self::surface_id)'s place till it has
    /// a frame, if anything does: the last frame of the renderer before, as
    /// a renderer of another site has taken the tab's place and the page
    /// before may stay shown (`SurfaceRange`'s start).
    pub fn fallback_surface_id(&self) -> Option<SurfaceId> {
        self.fallback_sink.map(|(surface, _)| surface)
    }

    /// When the active cross-site swap fallback surface expires, if one is
    /// currently held, so the event loop wakes to call
    /// [`Self::tick_fallback_sink`].
    pub fn next_fallback_deadline(&self) -> Option<Instant> {
        self.fallback_sink.map(|(_, deadline)| deadline)
    }

    /// Clears the cross-site swap fallback surface and invalidates its old
    /// `FrameSinkId` in Viz once its [`Self::FALLBACK_SINK_TIMEOUT`] deadline
    /// has elapsed. Returns `true` if a fallback surface was cleared.
    pub fn tick_fallback_sink(&mut self, now: Instant) -> bool {
        if let Some((_, deadline)) = self.fallback_sink
            && now >= deadline
        {
            self.forget_fallback();
            return true;
        }
        false
    }

    /// The URL to show the tab at (`WebContents::GetVisibleURL`): that of
    /// the main frame navigation on its way if it may show before it
    /// commits (`shown_navigation`), else the one committed.
    pub fn visible_url(&self) -> Option<&str> {
        self.shown_navigation
            .and_then(|id| self.frame_tree.uncommitted_url(self.frame_tree.root(), id))
            .or(self.committed_url.as_deref())
    }

    /// The main frame's document's URL, as last committed
    /// (`WebContents::GetLastCommittedURL`): what the page shown is at.
    pub fn last_committed_url(&self) -> Option<&str> {
        self.committed_url.as_deref()
    }

    /// The URL the latest navigation that loads a document in the main
    /// frame is to ([`latest_navigation_id`](Self::latest_navigation_id)'s),
    /// as it started.
    pub fn latest_navigation_url(&self) -> Option<&str> {
        self.document_navigation_url.as_deref()
    }

    /// The network context of the tab's profile (its storage partition's):
    /// what DevTools' and automation's cookie commands go through.
    pub fn network(&self) -> &net::NetworkContext {
        self.partition.network()
    }

    /// The URLs of the documents the tab's frames show, the main frame's
    /// first (DevTools' `ComputeCookieURLs`); none for a frame that has
    /// shown none of the browser's yet.
    pub fn frame_urls(&self) -> Vec<String> {
        let root = self.frame_tree.root();
        let others = self
            .frame_tree
            .frames()
            .into_iter()
            .filter(|&frame| frame != root);
        std::iter::once(root)
            .chain(others)
            .filter_map(|frame| self.frame_tree.url(frame).map(str::to_owned))
            .collect()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// The session history.
    pub fn controller(&self) -> &NavigationController {
        &self.controller
    }

    /// The id of the latest navigation started that loads a document (0
    /// before the first); its `DidCommitNavigation` and `DidFinishLoad`
    /// carry it. A traversal within the document shown has neither.
    pub fn latest_navigation_id(&self) -> u64 {
        self.document_navigation_id
    }

    /// Whether navigation `navigation_id` is on its way: loading, not yet
    /// committed (a page of the browser's own commits as it starts).
    pub fn is_navigating(&self, navigation_id: u64) -> bool {
        self.frame_tree
            .navigation(self.frame_tree.root())
            .is_some_and(|navigation| navigation.id == navigation_id)
    }

    /// `NavigationController::LoadURL`: starts a `NavigationRequest` for a
    /// new history entry. Returns at once; the response is committed in
    /// the renderer when it arrives, from the network thread. A failed
    /// load commits an error page (see [`loader`](crate::loader)).
    /// A debug URL (`about:gpucrash`, `about:gpuhang`, `about:gpulost`,
    /// `about:crash`) is handled instead, and nothing is navigated.
    pub fn navigate(&mut self, hosts: &mut RenderProcessHosts, url: impl Into<String>) {
        let peers = &mut Peers::none();
        let url = url.into();
        match debug_url(&url) {
            Some(DebugUrl::GpuCrash) => match self.viz.debug_gpu_process(GpuDebug::Crash) {
                Ok(()) => tracing::warn!(url, "crashing the GPU process"),
                // Viz is the browser's threads: the browser crashing would
                // be worse than nothing.
                Err(SendError::Refused) => {
                    tracing::warn!(url, "no GPU process to crash: Viz is the browser's threads");
                }
                Err(SendError::Gone) => tracing::warn!(url, "no GPU process to crash: it has gone"),
            },
            Some(DebugUrl::GpuHang) => match self.viz.debug_gpu_process(GpuDebug::Hang) {
                Ok(()) => tracing::warn!(url, "hanging the GPU process"),
                // Nothing would end Viz hung in the browser's threads.
                Err(SendError::Refused) => {
                    tracing::warn!(url, "no GPU process to hang: Viz is the browser's threads");
                }
                Err(SendError::Gone) => tracing::warn!(url, "no GPU process to hang: it has gone"),
            },
            Some(DebugUrl::GpuLost) => {
                tracing::warn!(url, "losing the GPU device");
                if let Err(error) = self.viz.send(VizMsg::Display(DisplayMsg::LoseContext)) {
                    tracing::warn!(url, ?error, "no GPU device to lose: Viz has gone");
                }
            }
            Some(DebugUrl::Crash) => {
                tracing::warn!(url, "ending the renderer");
                // A renderer process crashes itself; a renderer that is
                // this process's threads is ended from here. Either way
                // it is gone by the next thing the tab is asked.
                let main_site = Rc::clone(self.main_site_instance());
                if !hosts
                    .host_mut(&main_site)
                    .is_some_and(RenderProcessHost::crash)
                    && let Some(host) = hosts.host_mut(&main_site)
                {
                    host.kill();
                }
                self.renderer_gone(hosts);
            }
            None => self.begin_navigation(
                hosts,
                peers,
                url,
                NavigationType::NewEntry,
                Asked::default(),
            ),
        }
    }

    /// The link another tab's page opened in this one, `params`
    /// (`Browser::OpenURLFromTab`'s navigation): a new entry, as that page
    /// asked, its document's origin the initiator. The tab's own renderer
    /// asked for nothing: it goes on if that one goes.
    pub fn navigate_opened(&mut self, hosts: &mut RenderProcessHosts, params: &OpenUrlParams) {
        let peers = &mut Peers::none();
        self.is_as_a_page_opened_it = true;
        self.frame_tree.set_main_frame_sandbox(params.sandbox);
        self.begin_navigation(
            hosts,
            peers,
            params.url.clone(),
            NavigationType::NewEntry,
            Asked {
                elsewhere: Some(InitiatorState {
                    origin: params.initiator.clone(),
                    sandbox: protocol::sandbox::SandboxFlags::NONE,
                    policy_container: params.policy_container.clone(),
                    url: None,
                    referrer: params.referrer.clone(),
                    reporter: params.reporter,
                }),
                has_user_activation: params.has_user_activation,
                referrer_policy: params.referrer_policy,
                post_data: params.post_data.clone(),
                form_submission: params.form_submission,
                ..Asked::default()
            },
        );
    }

    /// The tab's first document, `url`, as an initial entry: the first
    /// new entry takes its place (Chromium's `IsInitialEntry`), so there is
    /// no going back to it. What starts a tab that something drives (`machopo
    /// --remote-debugging-pipe`), as Chrome's new tab has its `about:blank`.
    pub fn navigate_initial(&mut self, hosts: &mut RenderProcessHosts, url: impl Into<String>) {
        let peers = &mut Peers::none();
        self.begin_navigation(
            hosts,
            peers,
            url.into(),
            NavigationType::Initial,
            Asked::default(),
        );
    }

    /// `NavigationController::GoBack`. False if there is nothing back.
    pub fn go_back(&mut self, hosts: &mut RenderProcessHosts) -> bool {
        let peers = &mut Peers::none();
        self.go_to_offset_with(hosts, peers, -1)
    }

    /// `NavigationController::GoForward`. False if there is nothing
    /// forward.
    pub fn go_forward(&mut self, hosts: &mut RenderProcessHosts) -> bool {
        let peers = &mut Peers::none();
        self.go_to_offset_with(hosts, peers, 1)
    }

    /// `NavigationController::Reload`: loads the entry shown again.
    pub fn reload(&mut self, hosts: &mut RenderProcessHosts) {
        let peers = &mut Peers::none();
        self.reload_as(hosts, peers, Asked::default());
    }

    /// DevTools has the HTTP cache disabled for the tab, or not
    /// (`Network.setCacheDisabled`, as Chromium's `NetworkHandler` keeps it
    /// for the navigations): its navigations go past it while it does.
    pub fn set_cache_disabled(&mut self, disabled: bool) {
        self.cache_disabled = disabled;
    }

    /// `NavigationController::Reload` with `RELOAD_BYPASSING_CACHE`: loads
    /// the entry shown again past the HTTP cache, its subresources too until
    /// its `load`.
    pub fn reload_bypassing_cache(&mut self, hosts: &mut RenderProcessHosts) {
        let peers = &mut Peers::none();
        self.reload_as(
            hosts,
            peers,
            Asked {
                bypass_cache: true,
                ..Asked::default()
            },
        );
    }

    fn reload_as(&mut self, hosts: &mut RenderProcessHosts, peers: &mut Peers<'_>, asked: Asked) {
        let current = self.controller.current_index();
        if let Some(entry) = current.and_then(|current| self.controller.entry(current)) {
            let url = entry.url().to_owned();
            self.begin_navigation(hosts, peers, url, NavigationType::Reload, asked);
        }
    }

    /// Goes to the entry `offset` steps away (`GoToOffset`): each frame
    /// the entry has at another item than the one it shows
    /// (`frames_to_navigate`) traverses within its document if the item is
    /// of it (the renderer fires `popstate`), else loads the item again,
    /// its state with it; those within their documents first, as Chromium
    /// sends them. There is no back-forward cache, and the scroll position
    /// isn't restored. With no frame to move (those that differ gone), it is
    /// the current entry, nothing loaded, the renderer told its place. To
    /// the current entry itself (back, then forward, before the first
    /// commits), every frame stops loading and nothing else happens
    /// (Chromium's `NavigateToExistingPendingEntry` drops it so). After a
    /// crash, the main frame loads it. False if there is no such entry.
    pub fn go_to_offset_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        offset: isize,
    ) -> bool {
        self.traverse(hosts, peers, offset, false, false, None)
    }

    /// [`go_to_offset`](Self::go_to_offset), as the page asked if
    /// `renderer_initiated`.
    fn traverse(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        offset: isize,
        renderer_initiated: bool,
        has_user_activation: bool,
        sandboxed: Option<FrameTreeNodeId>,
    ) -> bool {
        let Some(index) = self.controller.index_for_offset(offset) else {
            return false;
        };
        if !self.is_crashed() && self.controller.current_index() == Some(index) {
            self.stop_loading();
            return true;
        }
        let root = self.frame_tree.root();
        let loads = if self.is_crashed() {
            vec![(root, HistoryLoad::DifferentDocument)]
        } else {
            let tree = &self.frame_tree;
            self.controller
                .frames_to_navigate(tree, index, |frame| tree.history_place(frame))
        };
        if let Some(sandboxed) = sandboxed
            && loads
                .iter()
                .any(|(frame, _)| !self.frame_tree.is_within(*frame, sandboxed))
        {
            tracing::warn!(
                offset,
                "a sandboxed frame's traversal of frames not below it"
            );
            return false;
        }
        if loads.is_empty() {
            self.controller.go_to_entry_in_place(index);
            self.send_history_offset_and_length();
            return true;
        }
        let (within, loading): (Vec<_>, Vec<_>) = loads
            .into_iter()
            .partition(|(_, load)| *load == HistoryLoad::SameDocument);
        for (frame, load) in within.into_iter().chain(loading) {
            let Some(item) = self.controller.item_at(&self.frame_tree, frame, index) else {
                continue;
            };
            let (url, document) = (item.url.clone(), item.document);
            if load == HistoryLoad::DifferentDocument || self.frame_tree.is_crashed(frame) {
                let asked = Asked {
                    renderer_initiated,
                    has_user_activation,
                    ..Asked::default()
                };
                self.history_load(hosts, peers, frame, index, url, asked);
                continue;
            }
            let Some((local_frame, local_root, target_handle)) = self
                .frame_tree
                .host(frame)
                .map(|host| (host.local_token, host.local_root, host.handle.clone()))
            else {
                continue;
            };
            let kind = NavigationType::HistoryIndex(index);
            let navigation_id = self.navigation_ids.get_next();
            let (mut history, saved_history) =
                self.controller
                    .entry_params_with_saved(&self.frame_tree, frame, kind);
            let history_blobs = self
                .frame_tree
                .origin(frame)
                .and_then(|origin| saved_history.and_then(|bound| bound.into_for_origin(origin)))
                .and_then(|saved| {
                    history.state = saved.state;
                    history.manual_scroll_restoration = saved.manual_scroll_restoration;
                    history.scroll_offset = saved.scroll_offset;
                    saved.blobs
                });
            self.controller.did_start(navigation_id, frame, kind);
            if frame == self.frame_tree.root() {
                self.cancel_javascript_dialog();
            }
            tracing::info!(%url, navigation_id, "navigate within the document");
            let renderer = target_handle.id();
            let request = target_handle.next_request_id();
            let sent = SentTraversal {
                renderer,
                local_root,
                frame,
                local_token: local_frame,
                request,
                navigation_id,
            };
            self.same_document_traversals.push(sent);
            let sent_to =
                self.partition
                    .export_blobs_and_send(renderer.0, history_blobs.as_ref(), |wire| {
                        history.blobs =
                            protocol::BoundedHistoryBlobs::try_new(wire).unwrap_or_default();
                        target_handle.try_send(RendererMsg::CommitSameDocumentNavigation {
                            frame: local_frame,
                            navigation_id,
                            browser_request_id: request,
                            document,
                            url: protocol::bounded_same_document_url(&url),
                            history,
                        })
                    });
            match sent_to {
                Some(Ok(())) => {}
                // Refused: it loads the entry's document again instead,
                // as when the renderer can't traverse.
                Some(Err(SendError::Refused)) => {
                    self.traversal_failed(hosts, peers, renderer, request, false);
                }
                // The renderer is gone: the traversal goes with it.
                Some(Err(SendError::Gone)) | None => {
                    self.traversal_failed(hosts, peers, renderer, request, true);
                }
            }
        }
        true
    }

    /// The traversal within a document that is `renderer`'s request
    /// `request` won't commit there: it is taken out, and its entry's
    /// document loads again (as the renderer's `SameDocumentNavigationFailed`
    /// asks), or, with the renderer `gone`, it stops. One answered since is
    /// nothing.
    fn traversal_failed(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        request: u64,
        gone: bool,
    ) {
        let Some(at) = self
            .same_document_traversals
            .iter()
            .position(|sent| sent.renderer == renderer && sent.request == request)
        else {
            return;
        };
        let sent = self.same_document_traversals.swap_remove(at);
        if gone {
            self.controller.did_stop(sent.navigation_id);
        } else {
            self.same_document_navigation_failed(hosts, peers, sent.navigation_id);
        }
    }

    /// The traversal `navigation_id` didn't commit in the document: its
    /// entry's document loads again.
    fn same_document_navigation_failed(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        navigation_id: u64,
    ) {
        let failed = self.controller.did_fail_same_document(navigation_id);
        let load = failed.and_then(|(frame, index)| {
            let item = self.controller.item_at(&self.frame_tree, frame, index)?;
            Some((frame, index, item.url.clone()))
        });
        if let Some((frame, index, url)) = load {
            self.history_load(hosts, peers, frame, index, url, Asked::default());
        }
    }

    /// `renderer`'s commit answer to the traversal `navigation_id` on
    /// `(local_root, frame, local_token)`: removed only if all owning fields
    /// match, so a spoofed frame or sibling local root cannot consume the real
    /// frame's in-flight traversal.
    fn take_traversal_for_frame(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
    ) -> bool {
        let Some(at) = self.same_document_traversals.iter().position(|sent| {
            sent.renderer == renderer
                && sent.frame == frame
                && sent.local_token == local_token
                && sent.navigation_id == navigation_id
                && local_root.is_none_or(|routed| sent.local_root == routed)
        }) else {
            return false;
        };
        self.same_document_traversals.swap_remove(at);
        true
    }

    /// `renderer`'s failure answer (`SameDocumentNavigationFailed`) to the
    /// traversal `navigation_id` on `local_root`: removed only if both
    /// renderer and local root match.
    fn take_traversal_for_root(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        navigation_id: u64,
    ) -> bool {
        let Some(at) = self.same_document_traversals.iter().position(|sent| {
            sent.renderer == renderer
                && sent.navigation_id == navigation_id
                && local_root.is_none_or(|routed| sent.local_root == routed)
        }) else {
            return false;
        };
        self.same_document_traversals.swap_remove(at);
        true
    }

    /// `frame`'s navigation to its item in the entry at `index`, at `url`,
    /// loading its document again (a history navigation): the main frame's
    /// as `begin_navigation`'s.
    fn history_load(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        index: usize,
        url: String,
        asked: Asked,
    ) {
        let kind = NavigationType::HistoryIndex(index);
        if frame == self.frame_tree.root() {
            return self.begin_navigation(hosts, peers, url, kind, asked);
        }
        let navigation_id = self.navigation_ids.get_next();
        let history = self
            .controller
            .entry_params_with_saved(&self.frame_tree, frame, kind);
        self.controller.did_start(navigation_id, frame, kind);
        self.start_navigation(
            hosts,
            peers,
            frame,
            navigation_id,
            url,
            asked,
            history,
            FrameLoadType::BackForward,
            TimeTicks::now(),
        );
    }

    /// `RenderFrameHostImpl::BeginNavigation`: frame `frame` of the page is
    /// to have another document, as frame `initiator` asked; `id` the
    /// renderer's number for it. A frame the tab doesn't have is a bad
    /// message. What a page may not navigate a frame to
    /// (`page_may_navigate_to`), and a child frame's reload before the
    /// browser loaded it anything, go nowhere: the renderer hears it is
    /// dropped (`NavigationDropped`).
    /// `begin_renderer_navigation` of a frame of another tab of this one's
    /// browsing instance, whose proxy `remote` the asking renderer has
    /// (script navigates what opened its window, or a window it opened,
    /// whose document is in another process): begun there as a frame of
    /// this tab's asked, with what the browser has of that frame. Nowhere
    /// if no such tab has that proxy, or the asking frame is no more.
    #[expect(
        clippy::too_many_arguments,
        reason = "the renderer's `BeginNavigation` has that many parts"
    )]
    fn begin_navigation_of_peer(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        remote: RemoteFrameToken,
        initiator: LocalFrameToken,
        answer: Responder<RendererSender>,
        kind: &BeginNavigationKind,
        devtools_initiator: Option<&str>,
        load_flags: LoadFlags,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        let Some(LocalLookup::Current(initiator_node)) =
            self.frame_tree.lookup_local(renderer, initiator)
        else {
            return;
        };
        if self.frame_tree.host(initiator_node).is_none() {
            return;
        }
        let Some(state) = self.initiator_state(initiator) else {
            return;
        };
        let Some((at, node)) = peers.tabs.iter().enumerate().find_map(|(at, contents)| {
            let node = contents.frame_tree.node_of_remote(renderer, remote)?;
            Some((at, node))
        }) else {
            return;
        };
        let begin = BeginSource::new(renderer, FrameToken::Remote(remote), answer);
        self.with_peer(peers, at, |peer, peers| {
            peer.begin_initiated_navigation(
                hosts,
                peers,
                node,
                Initiator::Elsewhere(Box::new(state)),
                begin,
                kind,
                devtools_initiator,
                false,
                load_flags,
                has_user_activation,
                referrer_policy,
            );
        });
    }

    /// Does `act` to the tab at `at` among `peers`, lending it the tabs it
    /// reaches in turn: the others, and this one.
    fn with_peer<R>(
        &mut self,
        peers: &mut Peers<'_>,
        at: usize,
        act: impl FnOnce(&mut WebContents, &mut Peers<'_>) -> R,
    ) -> Option<R> {
        let (before, rest) = peers.tabs.split_at_mut(at);
        let (peer, after) = rest.split_first_mut()?;
        let mut others: Vec<&mut WebContents> = before
            .iter_mut()
            .chain(after.iter_mut())
            .map(|contents| &mut **contents)
            .collect();
        others.push(self);
        Some(act(peer, &mut Peers::new(others)))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the renderer's `BeginNavigation` has that many parts"
    )]
    fn begin_renderer_navigation(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        frame_token: FrameToken,
        initiator: LocalFrameToken,
        answer: Responder<RendererSender>,
        kind: &BeginNavigationKind,
        devtools_initiator: Option<&str>,
        history_in_new_child_frame: bool,
        load_flags: LoadFlags,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        if let BeginNavigationKind::To { url, post_data, .. } = kind
            && !protocol::network::PostData::check_for_url(url, post_data.as_ref())
        {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::InvalidPostData,
            );
        }
        let frame = match frame_token {
            FrameToken::Local(local) => match self.frame_tree.lookup_local(renderer, local) {
                Some(LocalLookup::Current(node)) => node,
                Some(LocalLookup::Speculative(node)) => {
                    // Race B: parent navigating its same-process `SwapRemoteToLocal`
                    // speculative child before `DidCommitNavigation` arrives.
                    if matches!(kind, BeginNavigationKind::To { .. })
                        && self.frame_tree.parent(node).is_some()
                        && self.frame_tree.parent_owned_by_renderer(node, renderer)
                    {
                        node
                    } else {
                        return;
                    }
                }
                Some(LocalLookup::Retired) => {
                    // A parent's `iframe.src = ...` (`BeginNavigationKind::To`)
                    // can race an in-flight `SwapLocalToRemote` while `renderer`
                    // still addresses the child by its retired local token.
                    // Resolve the live swapped child node here; self-navigations
                    // by the retired child document itself are still dropped
                    // below when `initiator` resolves as `Retired`, and `Reload`
                    // stays dropped because the old local document is gone.
                    if !matches!(kind, BeginNavigationKind::To { .. }) {
                        return;
                    }
                    let Some(node) = self.frame_tree.live_swapped_child(renderer, local) else {
                        return;
                    };
                    node
                }
                None => {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::NavigationOfUnknownFrame,
                    );
                }
            },
            // A proxy the renderer doesn't have (any more): if recently retired
            // via `SwapRemoteToLocal` (Race A), resolve the still-live child for
            // parent-initiated `To` navigations or drop if detached; otherwise
            // forward to cross-tab peer lookup (or drop if gone).
            FrameToken::Remote(remote) => {
                if let Some(node) = self.frame_tree.node_of_remote(renderer, remote) {
                    node
                } else if self.frame_tree.is_retired_remote_token(renderer, remote) {
                    if !matches!(kind, BeginNavigationKind::To { .. }) {
                        return;
                    }
                    let Some(node) = self.frame_tree.live_swapped_remote_child(renderer, remote)
                    else {
                        return;
                    };
                    node
                } else {
                    return self.begin_navigation_of_peer(
                        hosts,
                        peers,
                        renderer,
                        remote,
                        initiator,
                        answer,
                        kind,
                        devtools_initiator,
                        load_flags,
                        has_user_activation,
                        referrer_policy,
                    );
                }
            }
        };
        let initiator_node = match self.frame_tree.lookup_local(renderer, initiator) {
            Some(LocalLookup::Current(node)) => Some(node),
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
            None => {
                // If `initiator` is a live frame in THIS tab owned by a
                // different renderer, the sender spoofed another process's
                // token. Otherwise it may belong to another tab in `renderer`.
                if self.frame_tree.node_of_local(initiator).is_some() {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::NavigationByUnknownFrame,
                    );
                }
                None
            }
        };
        let Some(initiator_node) = initiator_node else {
            self.initiated_elsewhere.push(InitiatedElsewhere {
                renderer,
                frame_token,
                frame,
                initiator,
                answer,
                kind: kind.clone(),
                devtools_initiator: devtools_initiator.map(String::from),
                history_in_new_child_frame,
                load_flags,
                has_user_activation,
                referrer_policy,
            });
            return;
        };
        let begin = BeginSource::new(renderer, frame_token, answer);
        self.begin_initiated_navigation(
            hosts,
            peers,
            frame,
            Initiator::Here(initiator_node),
            begin,
            kind,
            devtools_initiator,
            history_in_new_child_frame,
            load_flags,
            has_user_activation,
            referrer_policy,
        );
    }

    /// The navigations a frame of another tab of the renderer's initiated
    /// since last asked, in order, for the embedder to find that frame and
    /// begin each (`begin_initiated_elsewhere`).
    pub fn take_initiated_elsewhere(&mut self) -> Vec<InitiatedElsewhere> {
        std::mem::take(&mut self.initiated_elsewhere)
    }

    /// What the browser has of `frame`, a frame of this tab's, as a
    /// navigation's initiator: none if the tab has no such frame.
    pub fn initiator_state(&self, frame: LocalFrameToken) -> Option<InitiatorState> {
        let node = self.frame_tree.node_of_local(frame)?;
        Some(InitiatorState {
            origin: self.frame_tree.committed_origin(node)?,
            sandbox: self.frame_tree.sandbox(node),
            policy_container: self.frame_tree.policy_container(node),
            url: self.frame_tree.url(node).map(str::to_owned),
            referrer: self.frame_tree.referrer_url(node),
            reporter: self.csp_reporter_elsewhere(node),
        })
    }

    /// What tells the document `frame` shows now what a navigation's check
    /// of its policies finds, while it still shows it: none for a frame
    /// not in the tree.
    fn csp_reporter(&self, frame: FrameTreeNodeId) -> Option<CspReporter> {
        let host = self.frame_tree.host(frame)?;
        Some(CspReporter {
            renderer: host.renderer_id(),
            local_root: host.local_root,
            frame: host.local_token,
            document: Some((frame, self.frame_tree.document_sequence(frame)?)),
        })
    }

    /// [`Self::csp_reporter`], for a navigation of another tab's, which
    /// can't tell which document this tab's frame shows by then.
    fn csp_reporter_elsewhere(&self, frame: FrameTreeNodeId) -> Option<CspReporter> {
        Some(CspReporter {
            document: None,
            ..self.csp_reporter(frame)?
        })
    }

    /// `navigation`, which the frame of another tab of the renderer's
    /// that the embedder found initiated, of `initiator`: begun as if
    /// asked by a frame of this tab's. None: the embedder found no such
    /// frame (its tab closed since), and it goes nowhere.
    pub fn begin_initiated_elsewhere_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        navigation: InitiatedElsewhere,
        initiator: Option<InitiatorState>,
    ) {
        let InitiatedElsewhere {
            renderer,
            frame_token,
            frame,
            answer,
            kind,
            devtools_initiator,
            history_in_new_child_frame,
            load_flags,
            has_user_activation,
            referrer_policy,
            ..
        } = navigation;
        let begin = BeginSource::new(renderer, frame_token, answer);
        let Some(initiator) = initiator else {
            tracing::warn!("a navigation whose initiator has gone goes nowhere");
            return begin.dropped();
        };
        // Its frame may have gone meanwhile.
        if !self.frame_tree.contains(frame) {
            return;
        }
        self.begin_initiated_navigation(
            hosts,
            peers,
            frame,
            Initiator::Elsewhere(Box::new(initiator)),
            begin,
            &kind,
            devtools_initiator.as_deref(),
            history_in_new_child_frame,
            load_flags,
            has_user_activation,
            referrer_policy,
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the renderer's `BeginNavigation` has that many parts"
    )]
    fn begin_initiated_navigation(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        initiator: Initiator,
        begin: BeginSource,
        kind: &BeginNavigationKind,
        devtools_initiator: Option<&str>,
        history_in_new_child_frame: bool,
        load_flags: LoadFlags,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        let main_frame = frame == self.frame_tree.root();
        // A local file only a local file's document may open.
        let local = match &initiator {
            Initiator::Here(initiator) => self.frame_tree.may_open_local_files(*initiator),
            Initiator::Elsewhere(state) => state.origin.local,
        };
        let (initiator, elsewhere) = match initiator {
            Initiator::Here(initiator) => (Some(initiator), None),
            Initiator::Elsewhere(state) => (None, Some(*state)),
        };
        let (post_data, form_submission) = match kind {
            BeginNavigationKind::To {
                post_data,
                form_submission,
                ..
            } => (post_data.clone(), *form_submission),
            BeginNavigationKind::Reload => (None, false),
        };
        let mut asked = Asked {
            begin: Some(begin),
            initiator,
            devtools_initiator: devtools_initiator.map(String::from),
            // A page's `location.reload()` validates; only the browser
            // reloads past the cache.
            bypass_cache: false,
            load_flags,
            renderer_initiated: true,
            elsewhere,
            has_user_activation,
            referrer_policy,
            post_data,
            form_submission,
        };
        // A new child frame of a document back or forward loaded: what the
        // session history has for it in the entry its parent's document is
        // of, if any (Chromium's `StartHistoryNavigationInNewSubframe`),
        // the history's own, not checked as what a page asks is.
        if history_in_new_child_frame && !self.frame_tree.has_committed_real_load(frame) {
            let restored = self
                .frame_tree
                .parent(frame)
                .and_then(|parent| self.frame_tree.history_place(parent))
                .and_then(|place| {
                    self.controller
                        .item_for_new_child_frame(&self.frame_tree, frame, place.entry)
                })
                .map(|(index, item)| (index, item.url.clone()));
            if let Some((index, url)) = restored {
                asked.post_data = None;
                asked.form_submission = false;
                return self.history_load(hosts, peers, frame, index, url, asked);
            }
        }
        let (url, navigation_type) = match kind {
            BeginNavigationKind::To { url, .. } => {
                match self.page_may_navigate_to(url, main_frame, local) {
                    Ok(PageNavigation::Loads) => {}
                    Ok(PageNavigation::HandsOver(external)) => {
                        self.hand_over(hosts, frame, &external, &asked);
                        return asked.dropped();
                    }
                    Err(why) => {
                        tracing::warn!(%url, why, "a page's navigation goes nowhere");
                        return asked.dropped();
                    }
                }
                (url.as_str().to_owned(), FrameLoadType::Standard)
            }
            BeginNavigationKind::Reload if main_frame => {
                return self.reload_as(hosts, peers, asked);
            }
            BeginNavigationKind::Reload => match self.frame_tree.url(frame) {
                Some(url) => (url.to_owned(), FrameLoadType::Reload),
                None => return asked.dropped(),
            },
        };
        if main_frame {
            let kind = match kind {
                BeginNavigationKind::To { replace: true, .. } => NavigationType::Replace,
                _ => NavigationType::NewEntry,
            };
            return self.begin_navigation(hosts, peers, url, kind, asked);
        }
        // A child frame's next document is a new entry, but in place of
        // the document it replaces if asked, and of its first: its initial
        // `about:blank`'s or another `about:blank`'s (Chromium's
        // `ShouldReplaceCurrentEntryForNavigationFromInitialEmptyDocumentOrEntry`,
        // by `has_committed_real_load` as it was), or one of the initial
        // entry.
        let kind = match kind {
            BeginNavigationKind::Reload => NavigationType::Reload,
            BeginNavigationKind::To { replace, .. }
                if *replace
                    || !self.frame_tree.has_committed_real_load(frame)
                    || self.controller.is_initial() =>
            {
                NavigationType::Replace
            }
            BeginNavigationKind::To { .. } => NavigationType::NewEntry,
        };
        let navigation_id = self.navigation_ids.get_next();
        let history = self
            .controller
            .entry_params_with_saved(&self.frame_tree, frame, kind);
        self.controller.did_start(navigation_id, frame, kind);
        self.start_navigation(
            hosts,
            peers,
            frame,
            navigation_id,
            url,
            asked,
            history,
            navigation_type,
            TimeTicks::now(),
        );
    }

    /// The tasks that asked for `renderer`'s navigations `ids` are over
    /// (`NavigationCancellationWindowEnded`): each still on its way may
    /// commit, and one ready commits now, as it was to.
    fn cancellation_windows_ended(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        ids: &[u64],
    ) {
        for &id in ids {
            // One this renderer's script asked of a frame of another tab
            // (its opener's, or a window it opened): that tab's, which
            // hears it too, as every tab does.
            let Some((frame, navigation_id)) = self.frame_tree.navigation_of_begin_id(renderer, id)
            else {
                continue;
            };
            let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
                continue;
            };
            navigation.cancellation_window = false;
            self.commit_held(hosts, peers, frame, navigation_id);
        }
    }

    /// `frame`'s navigation `navigation_id` commits, if it was held ready
    /// to, and nothing holds it any more.
    fn commit_held(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) {
        if self.holds_commit(frame, navigation_id) {
            return;
        }
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        match navigation.held.take() {
            None => {}
            Some(HeldCommit::Response) => self.commit_response(hosts, peers, frame, navigation_id),
            Some(HeldCommit::Failed) => {
                if let Some(status) = navigation.end.take() {
                    self.on_navigation_completed_with(hosts, peers, frame, navigation_id, status);
                }
            }
            // What it is made of hasn't come.
            Some(memory @ HeldCommit::Memory(..)) => navigation.held = Some(memory),
            Some(HeldCommit::Page(document, origin)) => {
                if let Some(navigation) = self.frame_tree.take_navigation(frame, navigation_id) {
                    let source = CommitSource {
                        begin: navigation.begin,
                        initiator_renderer: navigation.initiator_renderer,
                    };
                    self.commit_about_page(
                        hosts,
                        peers,
                        frame,
                        navigation_id,
                        navigation.commit_params,
                        *document,
                        origin,
                        source,
                    );
                }
            }
        }
    }

    /// The processes said what they have (`None`: they can't be asked), for
    /// `frame`'s navigation `navigation_id` to `about:memory`, if it is there
    /// still: the page is made of it, and commits.
    fn on_memory_dumped(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        processes: Option<&[ProcessMemory]>,
    ) {
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        match navigation.held.take() {
            Some(HeldCommit::Memory(mut document, origin)) => {
                document.body = crate::about_memory::markup(processes).into();
                navigation.held = Some(HeldCommit::Page(document, origin));
            }
            held => navigation.held = held,
        }
        self.commit_held(hosts, peers, frame, navigation_id);
    }

    /// Whether `frame`'s navigation `navigation_id`, ready to commit, is to
    /// wait: for the task that asked for it to end, or for script to go on
    /// after its dialog.
    fn holds_commit(&mut self, frame: FrameTreeNodeId, navigation_id: u64) -> bool {
        let Some(navigation) = self
            .frame_tree
            .navigation(frame)
            .filter(|navigation| navigation.id == navigation_id)
        else {
            return false;
        };
        let (window, renderer_initiated, user_gesture) = (
            navigation.cancellation_window,
            navigation.renderer_initiated,
            navigation.user_gesture,
        );
        window || self.dialog_defers_commit(frame, renderer_initiated, user_gesture)
    }

    /// `RenderFrameHostImpl::OpenURL`: a link the renderer followed to a new
    /// tab, which the embedder opens (`take_opened`), if a page may
    /// navigate a main frame there.
    #[expect(
        clippy::too_many_arguments,
        reason = "the renderer's `OpenUrl` has that many parts"
    )]
    fn open_url(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        initiator: LocalFrameToken,
        url: &str,
        disposition: WindowOpenDisposition,
        new_window: bool,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
        noreferrer: bool,
    ) {
        let initiator = match self.frame_tree.lookup_local(renderer, initiator) {
            Some(LocalLookup::Current(node)) => node,
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
            None => {
                return self.received_bad_message_from(
                    hosts,
                    renderer,
                    BadMessageReason::NavigationByUnknownFrame,
                );
            }
        };
        let Some(origin) = self.frame_tree.committed_origin(initiator) else {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::NavigationByUnknownFrame,
            );
        };
        use protocol::sandbox::SandboxFlags;
        // A new window's: its renderer refuses one first (Blink's
        // `CreateNewWindow`); the browser defends against one that didn't
        // (Chromium's `RenderFrameHostImpl::CreateNewWindow`). The user's
        // keys' new tab is of no sandbox (`OpenURL`).
        let sandbox = if new_window {
            self.frame_tree.sandbox(initiator)
        } else {
            SandboxFlags::NONE
        };
        if sandbox.contains(SandboxFlags::POPUPS) {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::NewTabOfSandboxedFrame,
            );
        }
        match self.page_may_navigate_to(url, true, origin.local) {
            Ok(PageNavigation::Loads) => {}
            Ok(PageNavigation::HandsOver(external)) => {
                return self.hand_over_for_no_window(
                    hosts,
                    initiator,
                    &external,
                    has_user_activation,
                    false,
                );
            }
            Err(why) => {
                tracing::warn!(%url, why, "a page's new tab goes nowhere");
                return;
            }
        }
        let sandbox = if sandbox.contains(SandboxFlags::PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS) {
            sandbox
        } else {
            SandboxFlags::NONE
        };
        let policy_container = self.frame_tree.policy_container(initiator);
        let (referrer, referrer_policy) = if noreferrer {
            (None, protocol::network::ReferrerPolicy::NoReferrer)
        } else {
            (self.frame_tree.referrer_url(initiator), referrer_policy)
        };
        self.opened.push(OpenUrlParams {
            url: url.to_owned(),
            disposition,
            initiator: origin,
            sandbox,
            policy_container,
            has_user_activation,
            referrer,
            referrer_policy,
            post_data: None,
            form_submission: false,
            reporter: self.csp_reporter_elsewhere(initiator),
        });
    }

    /// `RenderFrameHostImpl::CreateNewWindow`: script in frame `asked.opener`
    /// opens a new window, which the embedder opens (`take_new_windows`)
    /// unless it opens none, or the popup blocker blocks it (no user
    /// activation; none blocked for automation, as wptrunner has Chrome
    /// allow popups): those answered blocked at once. A frame sandboxed
    /// without `allow-popups` is refused first by its renderer (Blink's
    /// `CreateNewWindow`); the browser defends against one that wasn't.
    ///
    /// If the new window's initial `about:blank` site would violate the
    /// opener host's `ProcessLock`, falls back to an isolated `noopener`
    /// window rather than weakening the process lock.
    fn create_new_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        asked: NewWindowAsked<'_>,
    ) {
        if !protocol::network::PostData::check_for_url(asked.url, asked.post_data) {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::InvalidPostData,
            );
        }
        let opener_node = match self.frame_tree.lookup_local(renderer, asked.opener) {
            Some(LocalLookup::Current(node)) => node,
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => {
                if let Some(host) = hosts.host_by_id(renderer) {
                    host.send_process(RendererMsg::NewWindowCreated {
                        request_id: asked.request_id,
                        reply: CreateNewWindowReply::Blocked,
                    });
                }
                return;
            }
            None => {
                return self.received_bad_message_from(
                    hosts,
                    renderer,
                    BadMessageReason::NavigationByUnknownFrame,
                );
            }
        };
        let Some((opener_site, opener_handle)) = self
            .frame_tree
            .host(opener_node)
            .map(|host| (Rc::clone(&host.site_instance), host.handle.clone()))
        else {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::NavigationByUnknownFrame,
            );
        };
        let Some(origin) = self.frame_tree.committed_origin(opener_node) else {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::NavigationByUnknownFrame,
            );
        };
        use protocol::sandbox::SandboxFlags;
        let sandbox = self.frame_tree.sandbox(opener_node);
        if sandbox.contains(SandboxFlags::POPUPS) {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::NewTabOfSandboxedFrame,
            );
        }
        if !self.opens_windows {
            opener_handle.send(RendererMsg::NewWindowCreated {
                request_id: asked.request_id,
                reply: CreateNewWindowReply::Blocked,
            });
            return;
        }
        let propagated_sandbox =
            if sandbox.contains(SandboxFlags::PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS) {
                sandbox
            } else {
                SandboxFlags::NONE
            };
        let root = self.frame_tree.root();
        let top = self
            .frame_tree
            .origin(root)
            .map(|top_origin| (top_origin, self.frame_tree.opener_policy(root)));
        // A `same-origin` page's frames of another origin open their windows
        // with no opener and no name.
        let suppressed = top.is_some_and(|(top_origin, top_policy)| {
            cross_origin_opener_policy::suppresses_opener(&origin.origin, top_origin, top_policy)
        });
        let top_pc = self.frame_tree.policy_container(root);
        let same_origin_with_top = top.is_some_and(|(top_origin, _)| origin.origin == *top_origin);
        let opener_policy = top.map_or(
            CrossOriginOpenerPolicy::UnsafeNone,
            |(top_origin, top_policy)| {
                cross_origin_opener_policy::popup_opener_policy(
                    &origin.origin,
                    top_origin,
                    top_policy,
                )
            },
        );
        let policy_container = net::policy_container::PolicyContainer {
            opener_policy,
            opener_policy_report_only: if same_origin_with_top {
                top_pc.opener_policy_report_only
            } else {
                CrossOriginOpenerPolicy::UnsafeNone
            },
            opener_policy_reporting_endpoint: if same_origin_with_top {
                top_pc.opener_policy_reporting_endpoint
            } else {
                None
            },
            opener_policy_report_only_reporting_endpoint: if same_origin_with_top {
                top_pc.opener_policy_report_only_reporting_endpoint
            } else {
                None
            },
            ..self.frame_tree.policy_container(opener_node)
        };
        let allows_unprompted = self
            .block_popups_override
            .map_or(self.launch.flags.automation, |block| !block);
        if !asked.user_gesture && !allows_unprompted {
            if self.is_popup_allowed_for_top_origin() {
                self.popup_allowed_on_page = true;
            } else {
                opener_handle.send(RendererMsg::NewWindowCreated {
                    request_id: asked.request_id,
                    reply: CreateNewWindowReply::Blocked,
                });
                let reporter = self.csp_reporter(opener_node);
                let initiator_url = self.frame_tree.url(opener_node).map(str::to_owned);
                self.record_blocked_popup(
                    asked.url,
                    origin,
                    initiator_url.as_deref(),
                    reporter,
                    propagated_sandbox,
                    policy_container,
                    if asked.noreferrer {
                        None
                    } else {
                        self.frame_tree.referrer_url(opener_node)
                    },
                    if asked.noreferrer {
                        protocol::network::ReferrerPolicy::NoReferrer
                    } else {
                        asked.referrer_policy
                    },
                );
                return;
            }
        }
        let initial_origin = if propagated_sandbox.contains(SandboxFlags::ORIGIN) {
            url::Origin::new_opaque()
        } else {
            origin.origin.clone()
        };
        let lock_allows = hosts
            .host(&opener_site)
            .is_some_and(|host| site_info::allows_origin(host.site_info(), &initial_origin));
        let noopener = asked.noopener || asked.noreferrer || !lock_allows || suppressed;
        // A noopener window's navigation is the browser's: one a page may
        // not make goes nowhere, the window staying at its `about:blank`.
        // For another program's URL there is no window at all: the page can't
        // tell, and the user is asked where they are. The others' are their
        // renderer's, checked as they come.
        let (mut url, mut post_data) = (asked.url.to_owned(), asked.post_data.cloned());
        if noopener && !url.is_empty() {
            match self.page_may_navigate_to(&url, true, origin.local) {
                Ok(PageNavigation::Loads) => {}
                Ok(PageNavigation::HandsOver(external)) => {
                    opener_handle.send(RendererMsg::NewWindowCreated {
                        request_id: asked.request_id,
                        reply: CreateNewWindowReply::Ignored,
                    });
                    return self.hand_over_for_no_window(
                        hosts,
                        opener_node,
                        &external,
                        asked.user_gesture,
                        asked.form_submission,
                    );
                }
                Err(why) => {
                    tracing::warn!(url, why, "a page's new window goes nowhere");
                    (url, post_data) = (String::new(), None);
                }
            }
        }
        let (referrer, referrer_policy) = if asked.noreferrer {
            (None, protocol::network::ReferrerPolicy::NoReferrer)
        } else {
            (
                self.frame_tree.referrer_url(opener_node),
                asked.referrer_policy,
            )
        };
        self.new_windows.push(NewWindowParams {
            request_id: asked.request_id,
            opener: asked.opener,
            opener_renderer: renderer,
            url,
            name: if suppressed {
                protocol::BoundedFrameName::new()
            } else {
                asked.name.clone()
            },
            noopener,
            initiator: origin,
            sandbox: propagated_sandbox,
            opener_sandboxed_navigation: sandbox.contains(SandboxFlags::NAVIGATION),
            policy_container,
            has_user_activation: asked.user_gesture,
            referrer,
            referrer_policy,
            post_data,
            form_submission: asked.form_submission,
            reporter: self.csp_reporter_elsewhere(opener_node),
            initial_coop_url: if same_origin_with_top {
                self.frame_tree
                    .url(root)
                    .map(crate::render_process_host::strip_url_for_reporting_str)
            } else {
                None
            },
            initial_coop_reporting_source: if same_origin_with_top {
                self.frame_tree.reporting_source(root)
            } else {
                None
            },
        });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "what a window opens with, of the document that asked for it"
    )]
    fn record_blocked_popup(
        &mut self,
        asked_url: &str,
        initiator: CommittedOrigin,
        initiator_url: Option<&str>,
        reporter: Option<CspReporter>,
        sandbox: protocol::sandbox::SandboxFlags,
        policy_container: net::policy_container::PolicyContainer,
        referrer: Option<String>,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        self.blocked_popup_total = self.blocked_popup_total.saturating_add(1);
        if self.blocked_popups.len() >= MAX_BLOCKED_POPUPS {
            return;
        }
        // Validate before storing so the popup blocker UI never displays or
        // later opens a URL a page may not navigate to (matching `noopener`).
        // Blocked popups never retain POST bodies (which can be up to 64 MiB
        // and hold blob leases): if the user later opens one, it opens as GET.
        let mut url = "about:blank".to_owned();
        let mut handed_over = None;
        if !asked_url.is_empty() {
            match self.page_may_navigate_to(asked_url, true, initiator.local) {
                Ok(PageNavigation::Loads) => url = asked_url.to_owned(),
                Ok(PageNavigation::HandsOver(external)) => {
                    let origin = Some(&initiator.origin);
                    let initiator =
                        ExternalProtocolInitiator::document(origin, initiator_url, reporter);
                    url = external.to_string();
                    handed_over = Some((external, initiator));
                }
                Err(why) => {
                    tracing::warn!(url = asked_url, why, "a page's blocked popup goes nowhere");
                }
            }
        }
        // Cap `display_url` at 4,096 UTF-16 code units so the popup blocker
        // bubble never shapes multi-megabyte URLs while keeping the full
        // bounded URL on `open_params` if the user chooses to open it.
        const MAX_BLOCKED_POPUP_DISPLAY_URL_CHARS: usize = 4096;
        self.blocked_popups.push(BlockedPopup {
            display_url: protocol::truncate_utf16_units(&url, MAX_BLOCKED_POPUP_DISPLAY_URL_CHARS)
                .to_owned(),
            open_params: OpenUrlParams {
                url,
                disposition: WindowOpenDisposition::NewForegroundTab,
                initiator,
                sandbox,
                policy_container,
                has_user_activation: true,
                referrer,
                referrer_policy,
                post_data: None,
                form_submission: false,
                reporter: None,
            },
            handed_over,
        });
    }

    fn clear_blocked_popups(&mut self) {
        self.blocked_popups.clear();
        self.blocked_popup_total = 0;
        self.popup_allowed_on_page = false;
    }

    /// Answers the renderer's `CreateNewWindow`; if the answer didn't get
    /// there, the call failed (the channel refused it, and the renderer is
    /// told so) and the window is the embedder's to close.
    fn answer_new_window(
        &self,
        params: &NewWindowParams,
        reply: CreateNewWindowReply,
    ) -> Result<(), SendError> {
        let handle = self
            .frame_tree
            .lookup_local(params.opener_renderer, params.opener)
            .and_then(|lookup| match lookup {
                LocalLookup::Current(node) => self.frame_tree.host(node).map(|h| &h.handle),
                LocalLookup::Speculative(_) | LocalLookup::Retired => None,
            })
            .unwrap_or_else(|| self.main_handle());
        let route = RequestRoute {
            local_root: Some(handle.local_root()),
            worker: None,
        };
        Responder::new(handle.sender(), params.request_id, route)
            .try_respond(|request_id| RendererMsg::NewWindowCreated { request_id, reply })
    }

    /// The embedder opens the new windows script asks for, answering each
    /// it takes (`take_new_windows`); else every one is blocked.
    pub fn set_opens_windows(&mut self, opens: bool) {
        self.opens_windows = opens;
    }

    /// Overrides popup blocking for this tab (`Some(true)` enforces blocking
    /// even under automation; `Some(false)` allows unprompted popups; `None`
    /// restores the default `!flags.automation`).
    pub fn set_block_popups_override(&mut self, block: Option<bool>) {
        self.block_popups_override = block;
    }

    /// Popups blocked on the current main-frame document, in order, capped at
    /// [`MAX_BLOCKED_POPUPS`].
    pub fn blocked_popups(&self) -> &[BlockedPopup] {
        &self.blocked_popups
    }

    /// Total popups blocked on the current main-frame document (including
    /// those beyond [`MAX_BLOCKED_POPUPS`], minus any already removed via
    /// [`take_blocked_popup`](Self::take_blocked_popup)).
    pub fn blocked_popup_total(&self) -> u32 {
        self.blocked_popup_total
    }

    /// Whether unprompted popups were allowed on the current main-frame
    /// document via the profile's [`ContentSettings`](crate::ContentSettings)
    /// or toggled on while on this document.
    pub fn popup_allowed_on_page(&self) -> bool {
        self.popup_allowed_on_page
    }

    /// Serialized origin of the main frame's current document when it is a
    /// tuple origin eligible for persisted popup permission, or `None` for
    /// opaque origins (`file:`, `data:`, `about:blank`, sandboxed).
    pub fn top_popup_permission_origin(&self) -> Option<String> {
        let origin = self.frame_tree.origin(self.frame_tree.root())?;
        origin.is_tuple().then(|| origin.ascii_serialization())
    }

    /// Whether the profile's [`ContentSettings`](crate::ContentSettings)
    /// currently allows unprompted popups for the main frame's origin.
    pub fn is_popup_allowed_for_top_origin(&self) -> bool {
        self.frame_tree
            .origin(self.frame_tree.root())
            .is_some_and(|origin| self.partition.content_settings().is_popup_allowed(origin))
    }

    /// Updates the profile's [`ContentSettings`](crate::ContentSettings) for
    /// the main frame's current origin and synchronizes
    /// [`popup_allowed_on_page`](Self::popup_allowed_on_page). Returns `false`
    /// without mutating state if the main frame has an opaque origin.
    pub fn set_popup_allowed_for_top_origin(&mut self, allowed: bool) -> bool {
        let Some(origin) = self.frame_tree.origin(self.frame_tree.root()).cloned() else {
            return false;
        };
        if !self
            .partition
            .content_settings()
            .set_popup_allowed(&origin, allowed)
        {
            return false;
        }
        self.popup_allowed_on_page = allowed;
        true
    }

    /// Removes and returns the blocked popup at `index`, which the user
    /// opens, so the embedder can open it via
    /// [`navigate_opened`](Self::navigate_opened). Returns `None` if `index`
    /// is out of bounds, and for another program's URL, which is handed over
    /// here, as no page can have a window of it.
    pub fn take_blocked_popup(
        &mut self,
        hosts: &RenderProcessHosts,
        index: usize,
    ) -> Option<OpenUrlParams> {
        if index >= self.blocked_popups.len() {
            return None;
        }
        self.blocked_popup_total = self.blocked_popup_total.saturating_sub(1);
        let BlockedPopup {
            open_params,
            handed_over,
            ..
        } = self.blocked_popups.remove(index);
        let Some((url, mut initiator)) = handed_over else {
            return Some(open_params);
        };
        // The user asked for it themself, whatever has become of its frame.
        initiator.reporter = initiator
            .reporter
            .filter(|reporter| self.is_shown(reporter));
        self.external_protocols.handler.permit_launch();
        // Its frame may open windows, which none may that has no leave for
        // this (`SandboxFlags::TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS`).
        self.launch_url(hosts, &url, initiator, SandboxFlags::NONE, true);
        None
    }

    /// The new windows script asked for since last asked, in order, for
    /// the embedder to open and answer before anything else (the renderer
    /// waits): a noopener one as a link's new tab, its navigation
    /// `open_url_params`'s (answered by [`window_ignored`](Self::window_ignored));
    /// another made by [`new_window_in`](Self::new_window_in), in this tab's
    /// renderer (answered by [`window_opened`](Self::window_opened)).
    pub fn take_new_windows(&mut self) -> Vec<NewWindowParams> {
        std::mem::take(&mut self.new_windows)
    }

    /// `params`' same-process window opened (`opened` its tab, with
    /// `initial_loader` registered for its initial `about:blank`): the
    /// renderer that asked creates its page and local root synchronously.
    /// An error: the answer didn't get there, and `window.open` returned
    /// `null`; the embedder closes the tab rather than leave it nobody's.
    pub fn window_opened(
        &self,
        params: &NewWindowParams,
        opened: &WebContents,
        initial_loader: u64,
    ) -> Result<(), SendError> {
        let reply = if params.noopener {
            CreateNewWindowReply::Ignored
        } else {
            CreateNewWindowReply::Created {
                page: opened.page_token,
                local_root: opened.frame_tree.root_local_token(),
                devtools_frame_token: opened.devtools_frame_token(),
                frame_sink_id: opened.frame_sink_id(),
                visual_properties: opened.visual_properties,
                hidden: !opened.visible,
                focused: opened.focused,
                initial_loader,
            }
        };
        self.answer_new_window(params, reply)
    }

    /// `params`' `noopener` (or process-lock-isolated) window opened in an
    /// independent browsing context group: `window.open` returns `null`.
    /// An error: the answer didn't get there, and the page had no user
    /// activation consumed; the embedder closes the tab, as a window that
    /// didn't open.
    pub fn window_ignored(&self, params: &NewWindowParams) -> Result<(), SendError> {
        self.answer_new_window(params, CreateNewWindowReply::Ignored)
    }

    /// `params`' window didn't open (the embedder couldn't make its tab).
    pub fn window_not_opened(&self, params: &NewWindowParams) {
        // Refused, the renderer is told the call failed: `null` all the
        // same.
        if let Err(error) = self.answer_new_window(params, CreateNewWindowReply::Blocked) {
            tracing::warn!(?error, "a window that didn't open wasn't answered");
        }
    }

    /// Whether a page may navigate a frame to `url` (the main frame, or a
    /// new tab's, if `main_frame`), as a document that may open local files
    /// if `local` asked: the browser's checks of what any renderer asks,
    /// in one place. Only schemes the browser loads are navigated to; others
    /// (`mailto:`) are other programs', to be handed over
    /// ([`Self::hand_over`]). A `data:` URL is loaded, but not for a page's main frame, here
    /// or in a new tab (Chromium's `DataUrlNavigationThrottle`: a page that
    /// makes its own URL is a phishing tool); child frames and the user's
    /// navigations may have one. Of `about:` URLs a page may navigate to
    /// `about:blank`, and a child frame to `about:srcdoc`: the browser's own
    /// pages and its debug URLs are the user's alone, so that no page can
    /// crash the GPU. A local file only a local file's document may open,
    /// as Blink's `SecurityOrigin::CanDisplay` has it.
    fn page_may_navigate_to(
        &self,
        url: &str,
        main_frame: bool,
        local: bool,
    ) -> Result<PageNavigation, &'static str> {
        let scheme = url.split_once(':').map_or(url, |(scheme, _)| scheme);
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" | "file" | "blob" => {}
            "data" if main_frame => return Err("a page may not navigate to a data: URL"),
            "data" => {}
            "about" => match crate::loader::about_path(url) {
                Some("blank") => {}
                Some("srcdoc") if !main_frame => {}
                _ => return Err("a page may not navigate to that about: URL"),
            },
            _ => {
                return external_protocol_handler::external_url(url)
                    .map(PageNavigation::HandsOver)
                    .ok_or("no handler for the scheme");
            }
        }
        if is_file_url(url) && !local {
            return Err("only a local file's document may open local files");
        }
        Ok(PageNavigation::Loads)
    }

    /// `asked`, `frame` was to navigate to `url`, which another program opens,
    /// if a page may have it do so ([`Self::launch_url`]). The policies any
    /// navigation is asked of come first; one they refuse leaves its frame as
    /// it is, too (Chromium's shows an error page where `frame-src` refused).
    fn hand_over(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        url: &url::Url,
        asked: &Asked,
    ) {
        let sandbox = self.frame_tree.pending_sandbox(frame);
        self.hand_over_as(hosts, frame, sandbox, url, asked);
    }

    /// [`Self::hand_over`], for a new tab that a link or script of `opener`
    /// was to open for `url`: none does, as the page can't have it. As if the
    /// tab's page were to go there, but that it is up to `opener`'s sandbox.
    fn hand_over_for_no_window(
        &mut self,
        hosts: &RenderProcessHosts,
        opener: FrameTreeNodeId,
        url: &url::Url,
        has_user_activation: bool,
        form_submission: bool,
    ) {
        let asked = Asked {
            initiator: Some(opener),
            has_user_activation,
            form_submission,
            ..Asked::default()
        };
        let sandbox = self.frame_tree.pending_sandbox(opener);
        self.hand_over_as(hosts, self.frame_tree.root(), sandbox, url, &asked);
    }

    fn hand_over_as(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        sandbox: SandboxFlags,
        url: &url::Url,
        asked: &Asked,
    ) {
        let csp = self.navigation_csp(frame, asked);
        if self.check_navigation_csp(hosts, &csp, url.as_str(), url.as_str(), None, false)
            != NavigationCspOutcome::Allowed
        {
            return self.external_protocol_request_over();
        }
        let initiator = match (asked.initiator, &asked.elsewhere) {
            (Some(initiator), _) => ExternalProtocolInitiator::document(
                self.frame_tree.origin(initiator),
                self.frame_tree.url(initiator),
                self.csp_reporter(initiator),
            ),
            (None, Some(elsewhere)) => ExternalProtocolInitiator::document(
                Some(&elsewhere.origin.origin),
                elsewhere.url.as_deref(),
                elsewhere.reporter,
            ),
            (None, None) => ExternalProtocolInitiator::document(None, None, None),
        };
        self.launch_url(hosts, url, initiator, sandbox, asked.has_user_activation);
    }

    /// Has another program open `url` for `initiator`, in a frame sandboxed by
    /// `sandbox`, if it may (Chromium's `LaunchURL`, then
    /// `ExternalProtocolHandler::LaunchUrl`): once the system has said which
    /// one does (`on_external_protocol_looked_up`), and the user said yes.
    fn launch_url(
        &mut self,
        hosts: &RenderProcessHosts,
        url: &url::Url,
        initiator: ExternalProtocolInitiator,
        sandbox: SandboxFlags,
        has_user_activation: bool,
    ) {
        self.look_up_program(hosts, url, initiator, sandbox, has_user_activation);
        self.external_protocol_request_over();
    }

    fn look_up_program(
        &mut self,
        hosts: &RenderProcessHosts,
        url: &url::Url,
        initiator: ExternalProtocolInitiator,
        sandbox: SandboxFlags,
        has_user_activation: bool,
    ) {
        let scheme = url.scheme();
        let reporter = initiator.reporter;
        let refused = |contents: &Self, why: &str| {
            tracing::warn!(scheme, why, "a page may not launch another program");
            let text = format!("Not allowed to launch '{scheme}:'{why}");
            contents.tell_of_external_protocol(hosts, reporter, ConsoleMessageLevel::Error, text);
        };
        let block_state = external_protocol_handler::block_state(scheme);
        // One question at a time: the user can't have done anything in the
        // page under it, and another in its place would take a click meant
        // for it.
        if block_state == BlockState::Block || self.external_protocols.dialog().is_some() {
            return refused(self, ".");
        }
        // Another program coming to the front is as good as the top-level
        // page navigating. The sandbox is the frame's, not what the document
        // that asked was given besides. A main frame has leave: it is only
        // sandboxed as the popup of a frame with `allow-popups`, which is it.
        if sandbox.contains(SandboxFlags::TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS)
            && (sandbox.contains(SandboxFlags::TOP_NAVIGATION_BY_USER_ACTIVATION)
                || !has_user_activation)
        {
            tracing::warn!(scheme, "a sandboxed frame may not launch another program");
            return self.tell_of_external_protocol(
                hosts,
                self.csp_reporter(self.frame_tree.root()),
                ConsoleMessageLevel::Error,
                EXTERNAL_PROTOCOL_SANDBOXED.to_owned(),
            );
        }
        if !self.external_protocols.handler.take_permit() {
            return refused(self, " because a user gesture is required.");
        }
        let settings = self.partition.content_settings();
        let is_allowed = initiator
            .remembered_of
            .as_ref()
            .is_some_and(|origin| settings.is_external_protocol_allowed(origin, scheme));
        let request = ExternalProtocolRequest::new(
            url,
            block_state == BlockState::Ask && !is_allowed,
            initiator,
            self.frame_tree.origin(self.frame_tree.root()).cloned(),
        );
        let post = self.poster();
        self.external_protocols
            .look_up(request, move |id, application| {
                post(ContentsEvent::ExternalProtocolLookedUp { id, application });
            });
    }

    /// `application` opens the URL of request `id`
    /// (`OnDefaultSchemeClientWorkerFinished`).
    fn on_external_protocol_looked_up(
        &mut self,
        hosts: &RenderProcessHosts,
        id: u64,
        application: Option<String>,
    ) {
        if let Some(request) = self.external_protocols.looked_up(id) {
            self.on_program_known(hosts, id, request, application);
            self.external_protocol_request_over();
        }
    }

    fn on_program_known(
        &mut self,
        hosts: &RenderProcessHosts,
        id: u64,
        request: ExternalProtocolRequest,
        application: Option<String>,
    ) {
        let Some(application) = application else {
            let text = format!(
                "Failed to launch '{}:' because the scheme does not have a registered handler.",
                request.scheme
            );
            return self.tell_of_external_protocol(
                hosts,
                request.initiator.reporter,
                ConsoleMessageLevel::Error,
                text,
            );
        };
        if !request.asks {
            return self.launch(hosts, request);
        }
        // The user would be asked for a page they no longer see.
        let reporter = request.initiator.reporter;
        let has_gone = reporter.is_some_and(|reporter| !self.is_shown(&reporter));
        let root = self.frame_tree.root();
        if has_gone || self.frame_tree.origin(root) != request.main_frame_origin.as_ref() {
            return;
        }
        // The site that asks is to be seen in the address bar.
        self.exit_fullscreen();
        self.external_protocols.ask(id, application, request);
        self.page_covered();
        self.post(ContentsEvent::ExternalProtocolStateChanged);
    }

    /// Has another program open `request`'s URL, all being well with it
    /// (`LaunchUrlWithoutSecurityCheck`).
    fn launch(&mut self, hosts: &RenderProcessHosts, request: ExternalProtocolRequest) {
        let text = format!("Launched external handler for '{}:'.", request.scheme);
        let ExternalProtocolInitiator {
            remembered_of,
            reporter,
            ..
        } = request.initiator;
        self.tell_of_external_protocol(hosts, reporter, ConsoleMessageLevel::Info, text);
        self.external_protocols.handler.open(request.url);
        self.external_protocols.launched_for.extend(remembered_of);
        self.post(ContentsEvent::ExternalProtocolStateChanged);
    }

    /// Something came of a page's request that another program open a URL,
    /// whatever it is: a tab opened for no more than that has had its use
    /// (`ExternalProtocolHandler::LaunchUrlWithoutSecurityCheck` closes one
    /// too, but leaves the user with it where no program opened the URL).
    fn external_protocol_request_over(&self) {
        if self.is_left_empty() {
            self.post(ContentsEvent::LeftEmpty);
        }
    }

    /// Whether a page opened the tab and there is nothing in it, nor to come:
    /// only the `about:blank` it started with, which no script wrote to.
    /// What script did to that document without `document.open()` the browser
    /// isn't told.
    pub fn is_left_empty(&self) -> bool {
        let root = self.frame_tree.root();
        self.is_as_a_page_opened_it
            && !self.frame_tree.has_committed_real_load(root)
            && !self.frame_tree.is_navigating(root)
            && self.external_protocols.is_empty()
    }

    /// Whether `reporter`'s document is still the one its frame shows: one of
    /// another tab's is, for all that this one knows.
    fn is_shown(&self, reporter: &CspReporter) -> bool {
        reporter.document.is_none_or(|(frame, document)| {
            self.frame_tree.document_sequence(frame) == Some(document)
        })
    }

    /// `reporter`'s document's console says what came of a URL that another
    /// program opens.
    fn tell_of_external_protocol(
        &self,
        hosts: &RenderProcessHosts,
        reporter: Option<CspReporter>,
        level: ConsoleMessageLevel,
        text: String,
    ) {
        if let Some(reporter) = reporter {
            let source = protocol::renderer::ConsoleMessageSource::Other;
            self.tell_console_message(hosts, reporter, source, level, text);
        }
    }

    /// What hands the URLs of other programs over to the system: one for all
    /// of an embedder's tabs. With none, as by default, no program opens any.
    pub fn set_external_protocol_handler(&mut self, handler: ExternalProtocolHandler) {
        self.external_protocols.handler = handler;
    }

    pub fn external_protocol_handler(&self) -> &ExternalProtocolHandler {
        &self.external_protocols.handler
    }

    /// What to ask the user on the tab, if a page asked for another program
    /// to open a URL ([`ContentsEvent::ExternalProtocolStateChanged`] as
    /// that changes).
    pub fn external_protocol_dialog(&self) -> Option<&ExternalProtocolDialog> {
        self.external_protocols.dialog()
    }

    /// What the user is no longer asked about that has to do with the page:
    /// what they allowed the sites that are in it, and those that had a
    /// program open a URL on it. Any of them can be taken back
    /// ([`ContentSettings::set_external_protocol_allowed`]).
    pub fn external_protocol_permissions(&self) -> Vec<ExternalProtocolPermission> {
        if self.is_crashed() {
            return Vec::new();
        }
        let launched_for = &self.external_protocols.launched_for;
        self.partition
            .content_settings()
            .external_protocols_allowed_to(self.frame_tree.origins().chain(launched_for))
    }

    /// The user answered dialog `id`. Nothing, if the dialog has gone.
    pub fn respond_external_protocol_dialog(
        &mut self,
        hosts: &RenderProcessHosts,
        id: u64,
        reply: ExternalProtocolReply,
    ) {
        let Some(request) = self.external_protocols.answered(id) else {
            return;
        };
        match reply {
            ExternalProtocolReply::Open { always } => {
                if always && let Some(origin) = request.initiator.remembered_of.clone() {
                    let scheme = request.scheme.clone();
                    self.partition
                        .content_settings()
                        .set_external_protocol_allowed(
                            &ExternalProtocolPermission { origin, scheme },
                            true,
                        );
                }
                self.launch(hosts, request);
            }
            ExternalProtocolReply::Cancel => {
                self.post(ContentsEvent::ExternalProtocolStateChanged);
            }
        }
        self.external_protocol_request_over();
    }

    /// The user isn't asked about another program any more.
    fn close_external_protocol_dialog(&mut self) {
        if self.external_protocols.close() {
            self.post(ContentsEvent::ExternalProtocolStateChanged);
        }
    }

    /// The links followed to new tabs since last asked, in order.
    pub fn take_opened(&mut self) -> Vec<OpenUrlParams> {
        std::mem::take(&mut self.opened)
    }

    /// Whether what opened this tab asked to bring it to the front
    /// (`RendererHostMsg::FocusPage`) since last asked.
    pub fn take_focus_requested(&mut self) -> bool {
        std::mem::take(&mut self.focus_requested)
    }

    /// The dropdown a select of this tab asked for since last asked, with
    /// its select's box in the tab's viewport whichever renderer its frame
    /// is in. The embedder shows it and says how it closed
    /// (`popup_menu_closed`).
    pub fn take_popup_menu(&mut self) -> Option<protocol::renderer::PopupMenu> {
        self.popup_menu.take()
    }

    /// Whether the dropdown the embedder shows is to go, since last asked.
    pub fn take_popup_menu_hidden(&mut self) -> bool {
        std::mem::take(&mut self.popup_menu_hidden)
    }

    /// Whether script asked to close this tab (`RendererHostMsg::RequestClose`)
    /// since last asked.
    pub fn take_close_requested(&mut self) -> bool {
        std::mem::take(&mut self.close_requested)
    }

    /// Whether the renderer has gone: its sad tab shows until the next
    /// navigation.
    /// Hands the tab's renderer's side a message, for a renderer with
    /// nothing at the other end (`RendererLauncher::Detached`): it goes
    /// the way a renderer's does, through the checks made where its
    /// channel is read, and what passes comes out as the tab's events do.
    pub fn deliver_from_renderer(&mut self, hosts: &mut RenderProcessHosts, msg: RendererHostMsg) {
        let local_root = (!msg.is_process_level()).then_some(self.main_handle().local_root());
        let main_site = Rc::clone(self.main_site_instance());
        if let Some(host) = hosts.host_mut(&main_site) {
            host.deliver(Routed { local_root, msg });
        }
    }

    /// The renderer with nothing at the other end goes, as one whose
    /// channel is over.
    pub fn deliver_renderer_gone(&mut self, hosts: &mut RenderProcessHosts) {
        let main_site = Rc::clone(self.main_site_instance());
        if let Some(host) = hosts.host_mut(&main_site) {
            host.deliver_gone();
        }
    }

    /// What the browser has sent the tab's renderer since last asked, for
    /// a renderer with nothing at the other end
    /// (`RendererLauncher::Detached`), with the local root each is for
    /// (`None`: the process's), then its answers to the renderer's sync
    /// calls (with `None`): what the caller, speaking for it, answers.
    /// Nothing for any other renderer.
    pub fn take_sent_to_renderer(
        &self,
        hosts: &RenderProcessHosts,
    ) -> Vec<(Option<LocalFrameToken>, RendererMsg)> {
        let Some(host) = hosts.host(self.main_site_instance()) else {
            return Vec::new();
        };
        let mut sent = host.drain_detached_messages_for_testing();
        sent.extend(
            host.take_detached_replies_for_testing()
                .into_iter()
                .map(|reply| (None, reply)),
        );
        sent
    }

    /// The process the tab's renderer is, if it is one of its own
    /// (Chromium's `RenderProcessHost::GetProcess`).
    pub fn renderer_pid(&self, hosts: &RenderProcessHosts) -> Option<u32> {
        hosts
            .host(self.main_site_instance())
            .and_then(RenderProcessHost::pid)
    }

    /// Every OS process hosting a live local root in this tab — the main
    /// frame and any out-of-process subframes (Chromium's
    /// `RenderProcessHost::AllHostsIterator`, scoped to one tab).
    pub fn renderer_pids(&self, hosts: &RenderProcessHosts) -> Vec<u32> {
        let mut pids: Vec<u32> = self
            .frame_tree
            .distinct_local_roots()
            .into_iter()
            .filter(|root| !root.crashed)
            .filter_map(|root| {
                hosts
                    .host(&root.site_instance)
                    .and_then(RenderProcessHost::pid)
            })
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// The OS process id of `frame`'s active (`current`) renderer, if `frame`
    /// is hosted in an out-of-process renderer.
    pub fn frame_pid(&self, hosts: &RenderProcessHosts, frame: FrameTreeNodeId) -> Option<u32> {
        let host = self.frame_tree.host(frame)?;
        hosts
            .host(&host.site_instance)
            .and_then(RenderProcessHost::pid)
    }

    /// The shared memory the browser keeps for what it sends the tab's
    /// renderer process: its bytes, and how many of its regions are free.
    /// None for a renderer in this process.
    pub fn renderer_shared_memory(&self, hosts: &RenderProcessHosts) -> Option<(usize, usize)> {
        hosts
            .host(self.main_site_instance())
            .and_then(RenderProcessHost::shared_memory)
    }

    /// How the tab's renderer process ended, if it has: what the system
    /// says of it (an exit code, or the signal that ended it), and whether
    /// it ran out of the memory its sandbox lets it have.
    pub fn renderer_exit(
        &self,
        hosts: &RenderProcessHosts,
    ) -> Option<crate::ChildProcessTerminationInfo> {
        hosts
            .host(self.main_site_instance())
            .and_then(RenderProcessHost::exit)
    }

    pub fn is_crashed(&self) -> bool {
        self.frame_tree.root_host().crashed
    }

    /// How the main frame's renderer ended, once it has (Chromium's
    /// `WebContents::GetCrashedStatus` and `GetCrashedErrorCode`).
    pub fn crashed_info(&self) -> Option<crate::ChildProcessTerminationInfo> {
        let host = self.frame_tree.root_host();
        host.crashed.then(|| host.exit.unwrap_or_default())
    }

    /// How the renderer of `frame` (a [`FrameTarget`]'s id) ended, once
    /// it has and the frame shows that it is gone: what its DevTools target
    /// is told as it stops being one (Chromium's
    /// `RenderFrameDevToolsAgentHost::RenderProcessExited`). None for a
    /// frame that is gone, or whose renderer is.
    pub fn frame_crashed_info(&self, frame: &str) -> Option<crate::ChildProcessTerminationInfo> {
        let node = DevToolsFrameToken::parse(frame)
            .and_then(|token| self.frame_tree.node_of_devtools(token))?;
        let host = self.frame_tree.host(node)?;
        host.crashed.then(|| host.exit.unwrap_or_default())
    }

    /// Whether another renderer has taken the tab's place since this was
    /// last asked (a navigation to another site, or the next after one
    /// had gone): the UI's state of the one before (its cursor, the
    /// pointer's capture, its dropdown) is to go.
    pub fn take_renderer_replaced(&mut self) -> bool {
        std::mem::take(&mut self.renderer_replaced)
    }

    /// `RenderFrameHostManager`'s new process for a navigation after a
    /// crash: the same tab, the size and visibility it had, and a new frame
    /// sink, as Chromium's new process has. Viz forgets the old sink and its
    /// surface, so the old renderer's last frame doesn't show until the new
    /// one draws, and what the old renderer still sends (it isn't waited
    /// for: it may hang) is dropped: an answer to a `BeginFrame`, or that
    /// it wants none, would otherwise stand for the new one's. Viz hears of
    /// the new sink before the new renderer hears anything.
    fn relaunch(&mut self, hosts: &mut RenderProcessHosts, peers: &mut Peers<'_>) {
        // The frame tree is the main frame alone already: it was reset as
        // the renderer before went. The new one tells of its frames.
        let browsing_instance = self.main_site_instance().browsing_instance();
        if let Some(Some(gone)) =
            self.replace_renderer(hosts, peers, None, false, browsing_instance)
        {
            gone.abandon();
        }
    }

    /// Whether the main frame's new document, of `origin`, may show over
    /// the last frame of the one before till it can be drawn (Chromium's
    /// `allow_main_frame_paint_holding`, which `Navigator::DidNavigate`
    /// decides): from the tab's first, empty document, from one of the
    /// same origin, or from one the user acted on. A page that navigates
    /// to another origin itself, which then draws nothing, would otherwise
    /// keep its own drawing up under the other's URL (Chromium's issue
    /// 40942531): "Commonly used attacks are done without user activation".
    fn allows_paint_holding(&self, origin: &url::Origin) -> bool {
        let root = self.frame_tree.root();
        self.committed_url.is_none()
            || self.frame_tree.user_activated(root)
            || self
                .frame_tree
                .committed_origin(root)
                .is_some_and(|before| before.origin == *origin)
    }

    /// Whether the user's activation goes on to `frame`'s next document, at
    /// `url` (Chromium's `NavigationRequest`, as its response comes, which
    /// sets `was_activated`): a page of the same site took the frame there
    /// that they had acted on, or opened it as they did. Only the browser
    /// can tell: neither page need be in the renderer the next is in.
    fn carries_user_activation(
        &self,
        frame: FrameTreeNodeId,
        params: &CommitParams,
        url: &str,
    ) -> bool {
        let Ok(url) = url::Url::parse(url) else {
            return false;
        };
        let to = url.origin();
        let before = self.frame_tree.ever_user_activated(frame);
        let shown = self.frame_tree.origin(frame).filter(|_| before);
        !params.browser_initiated()
            && shown
                .into_iter()
                .chain(params.acted_on())
                .any(|from| propagates_user_activation(from, &to))
    }

    /// `RenderFrameHostManager::CommitPending` for a navigation to another
    /// site or script engine: a new renderer takes the tab's place, as
    /// after a crash, and the one it replaces unloads its document and
    /// ends, given a while, without the tab waiting for it
    /// (`RenderProcessHost::unload`). Its document's frames go with it.
    /// With `paint_holding`, its last frame shows till the new one's first
    /// does. False if no renderer could be launched: the tab stays with
    /// the one it has, at its page.
    fn swap_renderer(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        target: Option<Rc<SiteInstance>>,
        paint_holding: bool,
        browsing_instance: BrowsingInstanceId,
    ) -> bool {
        let Some(replaced) =
            self.replace_renderer(hosts, peers, target, paint_holding, browsing_instance)
        else {
            return false;
        };
        if let Some(replaced) = replaced {
            replaced.unload();
        }
        // What it was handed it will never acknowledge.
        self.reset_input_router();
        self.cancel_idle_frames();
        true
    }

    /// Moves this tab onto `target` (an existing shared `SiteInstance` in the
    /// same `BrowsingInstance`) or launches a fresh renderer in
    /// `browsing_instance` (the tab's, or a new one it swaps to), with a new
    /// frame sink and fresh `LocalFrameToken`.
    /// Returns `None` if no renderer could be launched; otherwise returns
    /// `Some(released)` where `released` is `Some(host)` if this tab held
    /// the last local root on the replaced host.
    fn replace_renderer(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        target: Option<Rc<SiteInstance>>,
        keep_drawn: bool,
        browsing_instance: BrowsingInstanceId,
    ) -> Option<Option<RenderProcessHost>> {
        let frame_sink_id = FrameSinkId {
            client_id: self.frame_sink_client_id,
            sink_id: self.sink_ids.get_next(),
        };
        let local_root = local_frame_token();
        let root_node = self.frame_tree.root();
        // Whether the tab stays among the windows that reach it: a renderer
        // swap within its browsing instance (`RenderFrameHostManager::
        // CommitPending` keeps the main frame's proxies, leaves one in the
        // renderer it leaves if another frame is there, and gives the new
        // one the opener chain's), with site isolation or without (a
        // window that goes to another site changes renderer either way).
        // Otherwise every reference to it goes, as its opener does:
        // another browsing instance's windows don't reach it.
        let related = browsing_instance == self.main_site_instance().browsing_instance();
        if !related {
            self.opener = None;
            self.permitted_sandboxed_navigator = None;
        }
        let replication = self
            .frame_tree
            .replication_state(root_node)
            .unwrap_or_default();
        let mut next_allocator = self.local_surface_id_allocator;
        let next_lsid = next_allocator.reset_with_token(
            embed_token(),
            u32::from(
                self.visual_properties
                    .local_surface_id
                    .parent_sequence_number
                    != 0,
            ),
        );
        let (viewport_size, device_scale_factor) = self.desired_resize.unwrap_or((
            self.visual_properties.viewport_size,
            self.visual_properties.device_scale_factor,
        ));
        let new_visual_properties = VisualProperties {
            viewport_size,
            device_scale_factor,
            local_surface_id: next_lsid,
            ..self.visual_properties
        };
        let mut init = LocalRootInit {
            local_root,
            devtools_frame_token: self.frame_tree.root_devtools_token(),
            page: self.page_token,
            is_main_frame: true,
            parent: None,
            replication: replication.clone(),
            replaces: None,
            opener: None,
            permitted_sandboxed_navigator: None,
            opened_by_script: self.opened_by_script,
            frame_sink_id,
            visual_properties: new_visual_properties,
            hidden: !self.visible,
            focused: self.focused,
            is_focused_frame: true,
        };
        // If reusing a renderer that already held remote proxies for this tab
        // (e.g. a main-frame navigation into an existing OOPIF's site), delete
        // those stale proxies before creating the new main-frame local root:
        // but for the main frame's own, which the local root takes the place
        // of (the window that renderer's frames hold of it stays the same).
        if let Some(existing) = &target
            && let Some(target_renderer) = hosts.host(existing).map(RenderProcessHost::id)
        {
            if related {
                init.replaces = self
                    .frame_tree
                    .remove_proxy(root_node, target_renderer)
                    .map(|proxy| proxy.token);
            }
            let removed_proxies = self.frame_tree.remove_all_proxies_for(target_renderer);
            if !removed_proxies.is_empty() {
                let retire_epoch = hosts
                    .next_frame_lifecycle_epoch(target_renderer)
                    .unwrap_or(0);
                if let Some(target_rph) = hosts.host_by_id(target_renderer) {
                    for proxy in removed_proxies {
                        target_rph.send_process(RendererMsg::DeleteRemoteFrame {
                            remote: proxy.token,
                            retire_epoch,
                        });
                    }
                }
            }
        }
        let new_instance = if let Some(existing) = target
            && let Some(shared) = hosts.share(&existing, local_root, self.tab, root_node)
        {
            shared
        } else {
            let process = match self.launch.process(&self.viz, &self.partition) {
                Ok(process) => process,
                Err(e) => {
                    tracing::error!("failed to launch a renderer: {e}");
                    return None;
                }
            };
            hosts.add(browsing_instance, process, local_root, self.tab, root_node)
        };
        let handle = hosts.host(&new_instance)?.handle_for(local_root);
        let new_renderer = handle.id();
        if related {
            self.create_opener_proxies(hosts, peers, &new_instance);
            init.opener = self.opener_token_in(peers, new_renderer);
            init.permitted_sandboxed_navigator =
                self.permitted_sandboxed_navigator_token_in(peers, new_renderer);
        }
        let old_surface = self.surface_id();
        let old_sink = old_surface.frame_sink_id;
        let old_root_host = self.frame_tree.root_host().clone();
        // The main frame's proxies stay with it, in the renderers that go
        // on reaching it; its document's frames' go with them.
        let kept_proxies = if related {
            self.frame_tree.proxies(root_node)
        } else {
            Vec::new()
        };
        let remaining_proxies: Vec<_> = self
            .frame_tree
            .all_proxies()
            .into_iter()
            .filter(|(_, proxy)| {
                kept_proxies
                    .iter()
                    .all(|(_, kept)| kept.token != proxy.token)
            })
            .collect();
        hosts.revoke_all_embeds(old_root_host.renderer_id(), old_sink);
        // Release any out-of-process child local roots before resetting the tree.
        for child_root in self.frame_tree.distinct_local_roots() {
            if child_root.local_root == old_root_host.local_root {
                continue;
            }
            if let Some(sink) = child_root.frame_sink_id {
                hosts.revoke_all_embeds(child_root.renderer_id(), sink);
                self.frame_sinks.invalidate(&self.viz, sink);
            }
            if let Some(released) =
                hosts.release_local_root(&child_root.site_instance, child_root.local_root)
            {
                released.unload();
            }
        }
        // The renderer it leaves, if other frames stay there (what opened
        // it, what it opened, a frame of another tab's that holds its
        // window): its main frame is a proxy there from now on.
        let old_renderer = old_root_host.renderer_id();
        let swap = (related
            && !old_root_host.crashed
            && old_renderer != new_renderer
            && hosts.has_other_local_roots(&old_root_host.site_instance, old_root_host.local_root))
        .then(|| protocol::renderer::RemoteMainFrame {
            token: remote_frame_token(),
            devtools_frame_token: self.frame_tree.root_devtools_token(),
            replication,
            opener: self.opener_token_in(peers, old_renderer),
            permitted_sandboxed_navigator: self
                .permitted_sandboxed_navigator_token_in(peers, old_renderer),
        });
        let swapped = swap.as_ref().map(|swap| swap.token);
        let replaced = hosts.release_local_root_swapping(
            &old_root_host.site_instance,
            old_root_host.local_root,
            swap,
        );
        // The renderer it left ended with it: the other tabs' trees have
        // no proxies there any more.
        if replaced.is_some() {
            for contents in &mut peers.tabs {
                drop(contents.frame_tree.remove_all_proxies_for(old_renderer));
            }
        }
        // Clean up any remaining proxies held in renderers that stayed alive
        // for other tabs.
        for (proxy_renderer, proxy) in remaining_proxies {
            if let Some(rph) = hosts.host_by_id(proxy_renderer) {
                rph.send_process(RendererMsg::DeleteRemoteFrame {
                    remote: proxy.token,
                    retire_epoch: 0,
                });
            }
        }
        self.frame_tree.reset_with_host(FrameHost::new_local_root(
            Rc::clone(&new_instance),
            handle,
            local_root,
            frame_sink_id,
        ));
        for (renderer, proxy) in kept_proxies {
            if renderer != new_renderer {
                self.frame_tree.insert_proxy(root_node, renderer, proxy);
            }
        }
        // Where the renderer it left is gone with it, no proxy was made.
        if let Some(token) = swapped.filter(|_| replaced.is_none()) {
            self.frame_tree.insert_proxy(
                root_node,
                old_renderer,
                RemoteFrameProxy {
                    token,
                    site_instance: Rc::clone(&old_root_host.site_instance),
                },
            );
            self.send_remote_main_frame_state(hosts, Some(old_renderer));
        }
        self.local_surface_id_allocator = next_allocator;
        self.visual_properties = new_visual_properties;
        self.desired_resize = None;
        self.resize_ack_pending = None;
        self.renderer_replaced = true;
        if self.fullscreen.clear_without_ipc() {
            self.post(ContentsEvent::FullscreenChanged(false));
        }
        self.dismiss_storage_access_prompt_without_ipc();
        self.refuse_clipboard_read();
        self.cancel_javascript_dialog();
        // The replaced renderer, unloading, answers nothing more: what each
        // caller waits for is asked of the new one below, once its local
        // root is made. A frame drawn from now on shows what is on the
        // screen, which is what the caller asked for, however many times.
        let visual_state_callers: Vec<u64> = self
            .visual_states
            .drain(..)
            .map(|pending| pending.caller_id)
            .collect();
        // WebDriver's requests of the tab's frames go unanswered: the
        // embedder decides which commands go again (what changes the page
        // fails rather than act on another document). The place of an
        // answer given fails: the frames it was in are gone.
        for (_, (_, asking)) in self.webdriver_asked.drain() {
            match asking {
                Asking::Command(id) => self.webdriver_dropped.push(id),
                Asking::Place(placing) => self
                    .webdriver_failed
                    .push((placing.request_id, RequestFailure::Dropped)),
            }
        }
        self.viz_frame_tokens.clear();
        // One that drew nothing leaves nothing to show (Chromium's
        // `TakeFallbackContentFrom` takes none from a view showing
        // nothing): what showed in its place goes too.
        self.forget_fallback();
        if keep_drawn && self.sink_drawn {
            let now = Instant::now();
            let deadline = now.checked_add(Self::FALLBACK_SINK_TIMEOUT).unwrap_or(now);
            self.fallback_sink = Some((old_surface, deadline));
        } else {
            self.frame_sinks.invalidate(&self.viz, old_sink);
        }
        self.sink_drawn = false;
        // Register the new sink with Viz strictly after invalidating the old
        // sink and strictly before `CreateLocalRoot` so the renderer's first
        // `SetNeedsBeginFrame` or `SubmitCompositorFrame` can never beat
        // `RegisterFrameSinkId` and be dropped by Viz.
        let process = self.frame_sink_process();
        let client = self.frame_sink_client();
        self.frame_sinks
            .register(&self.viz, frame_sink_id, process, client);
        if let Some(host) = hosts.host_mut(&new_instance) {
            let _ = host.create_local_root(init);
        }
        self.entries_heard.clear();
        if let Some(window_screen_rect) = self.window_screen_rect {
            self.main_handle().send(RendererMsg::UpdateScreenRects {
                view_screen_rect: self.view_screen_rect.unwrap_or(window_screen_rect),
                window_screen_rect,
                screen_info: self.screen_info,
            });
        }
        // The DevTools sessions, before anything the new renderer loads
        // (Chromium reattaches them as the navigation is ready to commit,
        // `RenderFrameDevToolsAgentHost::UpdateFrameHost`).
        let main_handle = self.main_handle().clone();
        for session in self
            .devtools_sessions
            .iter_mut()
            .filter(|s| s.frame.is_none())
        {
            session.attachment = Some(main_handle.attach_devtools_session());
            main_handle.send(RendererMsg::DevToolsAttach {
                session: session.id.clone(),
                state: session.state.clone(),
            });
            session.url_breakpoints.replay_to(&session.id, &main_handle);
        }
        for request_id in visual_state_callers {
            self.request_visual_state(request_id);
        }
        Some(replaced)
    }

    /// The main frame's navigation to `url`, a new entry or another of
    /// the session history's (`kind`).
    fn begin_navigation(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        url: String,
        kind: NavigationType,
        asked: Asked,
    ) {
        // The new document's time origin (HR-Time), whatever starts it.
        let navigation_start = ipc::TimeTicks::now();
        // A dialog doesn't keep the user from leaving the page.
        self.cancel_javascript_dialog();
        if self.is_crashed() {
            self.relaunch(hosts, peers);
        }
        let navigation_id = self.navigation_ids.get_next();
        self.document_navigation_id = navigation_id;
        let root = self.frame_tree.root();
        let history = self
            .controller
            .entry_params_with_saved(&self.frame_tree, root, kind);
        self.controller.did_start(navigation_id, root, kind);
        tracing::info!(%url, navigation_id, ?kind, "navigate");
        self.document_navigation_url = Some(url.clone());
        let new_entry = matches!(
            kind,
            NavigationType::NewEntry | NavigationType::Replace | NavigationType::Initial
        );
        let shows_nothing_yet =
            self.controller.current_index().is_none() || self.controller.is_initial();
        self.shown_navigation = (new_entry && (asked.begin_id().is_none() || shows_nothing_yet))
            .then_some(navigation_id);
        let navigation_type = match kind {
            NavigationType::Reload if asked.bypass_cache => FrameLoadType::ReloadBypassingCache,
            NavigationType::Reload => FrameLoadType::Reload,
            NavigationType::HistoryIndex(_) => FrameLoadType::BackForward,
            NavigationType::NewEntry | NavigationType::Replace | NavigationType::Initial => {
                FrameLoadType::Standard
            }
        };
        self.start_navigation(
            hosts,
            peers,
            self.frame_tree.root(),
            navigation_id,
            url,
            asked,
            history,
            navigation_type,
            navigation_start,
        );
    }

    /// `frame`'s `NavigationRequest`, navigation `navigation_id` to `url`:
    /// loaded, then committed (`on_navigation_completed`), a page of the
    /// browser's own at once. The frame's navigation before stops (Chromium
    /// resets its `NavigationRequest`), the renderer told if it asked for
    /// it.
    #[expect(
        clippy::too_many_arguments,
        reason = "a navigation has that many parts"
    )]
    fn start_navigation(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: String,
        asked: Asked,
        history: (HistoryEntryParams, Option<OriginBound<SavedHistoryState>>),
        navigation_type: FrameLoadType,
        navigation_start: TimeTicks,
    ) {
        let Some(devtools_frame) = self.frame_tree.devtools_token(frame) else {
            return;
        };
        let main_frame = frame == self.frame_tree.root();
        // The policy container a document of a local scheme it commits
        // inherits (HTML's "determine navigation params policy
        // container"): its history item's, a traversal's to it, else its
        // initiator's as it starts; none for the browser's own.
        let initiator_policy_container = self
            .controller
            .kept_policy_container(&self.frame_tree, frame, navigation_id, &url)
            .or_else(|| {
                asked
                    .initiator
                    .map(|initiator| self.frame_tree.policy_container(initiator))
            })
            .or_else(|| {
                asked
                    .elsewhere
                    .as_ref()
                    .map(|elsewhere| elsewhere.policy_container.clone())
            });
        // Authoritative navigation referrer URL & policy: reloads and history
        // traversals replay the history item's stored referrer (HTML's reload /
        // session history document state); fresh navigations read the
        // initiator's URL from `FrameTree` (walking past `about:srcdoc`).
        let (nav_referrer, nav_request_policy, nav_trusted_policy) =
            if let Some((kept_referrer, kept_policy)) =
                self.controller
                    .kept_referrer(&self.frame_tree, frame, navigation_id, &url)
            {
                (
                    kept_referrer,
                    kept_policy,
                    protocol::network::ReferrerPolicy::Default,
                )
            } else if matches!(
                navigation_type,
                FrameLoadType::Reload
                    | FrameLoadType::ReloadBypassingCache
                    | FrameLoadType::BackForward
            ) {
                (
                    None,
                    protocol::network::ReferrerPolicy::Default,
                    protocol::network::ReferrerPolicy::Default,
                )
            } else {
                let source_url = asked
                    .initiator
                    .and_then(|initiator| self.frame_tree.referrer_url(initiator))
                    .or_else(|| {
                        asked
                            .elsewhere
                            .as_ref()
                            .and_then(|elsewhere| elsewhere.referrer.clone())
                    });
                let env_policy = asked
                    .initiator
                    .map(|initiator| self.frame_tree.policy_container(initiator).referrer_policy)
                    .or_else(|| {
                        asked
                            .elsewhere
                            .as_ref()
                            .map(|elsewhere| elsewhere.policy_container.referrer_policy)
                    })
                    .unwrap_or_default();
                (source_url, asked.referrer_policy, env_policy)
            };
        let effective_nav_policy = nav_request_policy.or_fallback(nav_trusted_policy);
        let (nav_post_data, nav_post_initiator) = if matches!(
            navigation_type,
            FrameLoadType::Reload
                | FrameLoadType::ReloadBypassingCache
                | FrameLoadType::BackForward
        ) {
            match self
                .controller
                .kept_post_data(&self.frame_tree, frame, navigation_id, &url)
            {
                Some((post, init)) => (Some(post), init),
                None => (None, None),
            }
        } else {
            (asked.post_data.clone(), None)
        };
        let (mut url, page) = if url.len() > protocol::MAX_URL_BYTES {
            let error = NetError::new(NetErrorCode::InvalidUrl, "URL exceeds maximum length");
            let document = CommittedDocument::error_page(protocol::BLOCKED_URL.to_owned(), error);
            (
                protocol::BLOCKED_URL.to_owned(),
                Some((document, CommittedOrigin::opaque())),
            )
        } else {
            let page = self.about_document(
                frame,
                &url,
                &asked,
                initiator_policy_container.clone(),
                nav_referrer.as_deref(),
                effective_nav_policy,
            );
            (url, page)
        };
        // W3C Upgrade Insecure Requests §4.1: upgrade navigation URLs before
        // computing site-for-cookies, enforced CSP, Mixed Content, and
        // `NavigationStarted`, while preserving `pre_upgrade_url` for
        // `Content-Security-Policy-Report-Only` checks (§3.4).
        let parent_insecure_policy = if main_frame {
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
        } else {
            self.frame_tree.parent(frame).map_or(
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                |parent| {
                    self.frame_tree
                        .policy_container(parent)
                        .insecure_requests_policy
                },
            )
        };
        let parent_prohibits_mixed = !main_frame
            && self.frame_tree.parent(frame).is_some_and(|parent| {
                self.frame_tree
                    .policy_container(parent)
                    .prohibits_mixed_security_contexts
            });
        let mut pre_upgrade_url: Option<String> = None;
        let mut nav_upgrade_if_insecure = false;
        let mut nav_upgrade_set: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]> =
            Arc::from([]);
        if page.is_none() {
            let initiator_nav_set: Arc<[site::mixed_content::UpgradeInsecureNavigationHost]> =
                if asked.renderer_initiated || asked.elsewhere.is_some() {
                    asked
                        .initiator
                        .map(|initiator| {
                            Arc::clone(
                                &self
                                    .frame_tree
                                    .policy_container(initiator)
                                    .upgrade_insecure_navigations_set,
                            )
                        })
                        .or_else(|| {
                            asked.elsewhere.as_ref().map(|elsewhere| {
                                Arc::clone(
                                    &elsewhere.policy_container.upgrade_insecure_navigations_set,
                                )
                            })
                        })
                        .unwrap_or_else(|| Arc::from([]))
                } else {
                    Arc::from([])
                };
            if !main_frame && parent_insecure_policy.upgrades_insecure_requests() {
                nav_upgrade_if_insecure = true;
                if let Ok(parsed) = url::Url::parse(&url)
                    && site::mixed_content::should_upgrade_insecure_request(
                        parent_insecure_policy,
                        &parsed,
                    )
                    && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(&parsed)
                    && upgraded.as_str().len() <= protocol::MAX_URL_BYTES
                {
                    pre_upgrade_url = Some(url);
                    url = upgraded.into();
                }
            } else if !initiator_nav_set.is_empty() {
                nav_upgrade_set = initiator_nav_set;
                if let Ok(parsed) = url::Url::parse(&url)
                    && site::mixed_content::should_upgrade_top_level_navigation(
                        &nav_upgrade_set,
                        &parsed,
                    )
                    && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(&parsed)
                    && upgraded.as_str().len() <= protocol::MAX_URL_BYTES
                {
                    pre_upgrade_url = Some(url);
                    url = upgraded.into();
                }
            }
        }
        // Its parent's `frame-src` and its form's `form-action`, asked as
        // it loads and at each redirect (Chromium's `CheckCSPDirectives`
        // as it begins); a page of the browser's own is asked of none,
        // `about:blank` and `about:srcdoc` among them, the only `about:`
        // URLs a page may navigate to (Chromium asks no `about:` URL).
        let csp = if page.is_none() {
            self.navigation_csp(frame, &asked)
        } else {
            Vec::new()
        };
        self.post(ContentsEvent::NavigationStarted(NavigationStarted {
            frame: devtools_frame,
            main_frame,
            navigation_id,
            url: url.clone(),
            devtools_initiator: asked.devtools_initiator,
            loads: page.is_none(),
        }));
        // Sandboxed by the frame's flags as it starts (Chromium takes its
        // pending frame policy into the commit's params then); an
        // `about:blank` or a `data:` URL its initiator asked for by the
        // initiator's too, as a local scheme's document inherits its
        // initiator's policies.
        let mut sandbox = self.frame_tree.pending_sandbox(frame);
        let local_scheme = crate::loader::about_path(&url) == Some("blank")
            || url
                .get(..5)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
        if local_scheme {
            if let Some(initiator) = asked.initiator {
                sandbox = sandbox | self.frame_tree.sandbox(initiator);
            } else if let Some(elsewhere) = &asked.elsewhere {
                sandbox = sandbox | elsewhere.sandbox;
            }
        }
        let (history, saved_history) = history;
        let mut commit_params = CommitParams::new(
            asked.begin.as_ref().map(|begin| begin.id),
            history,
            navigation_start,
            navigation_type,
            sandbox,
        );
        let mut container_policy = self.frame_tree.pending_container_policy(frame).to_vec();
        // Per W3C Permissions Policy §7.3, `'src'` on an opaque-origin iframe
        // (`matches_opaque_src`) applies only to container-initiated loads or
        // reloads of the same URL, not after the frame navigates itself elsewhere.
        if asked.initiator == Some(frame) && self.frame_tree.url(frame) != Some(url.as_str()) {
            for decl in &mut container_policy {
                decl.allowlist.matches_opaque_src = false;
            }
        }
        commit_params.set_container_policy(container_policy);
        commit_params.set_saved_history(saved_history);
        commit_params.set_browser_initiated(!asked.renderer_initiated && asked.elsewhere.is_none());
        if let Some(host) = asked.initiator.and_then(|node| self.frame_tree.host(node)) {
            commit_params.set_initiator(host.renderer_id(), host.local_token);
        }
        if asked.has_user_activation {
            let acted_on = match asked.initiator {
                Some(initiator) => self.frame_tree.origin(initiator).cloned(),
                None => asked
                    .elsewhere
                    .as_ref()
                    .map(|elsewhere| elsewhere.origin.origin.clone()),
            };
            commit_params.set_acted_on(acted_on);
        }
        let renderer_initiated = asked.renderer_initiated;
        let user_gesture = asked.has_user_activation;
        let initiator_renderer = asked
            .initiator
            .and_then(|node| self.frame_tree.host(node))
            .map(FrameHost::renderer_id)
            .or_else(|| asked.begin.as_ref().map(|begin| begin.renderer));
        if let Some((document, origin)) = page {
            // The renderer's: held till the task that asked is over.
            let cancellation_window = asked.begin.is_some();
            let of_memory = document.error_page.is_none()
                && crate::loader::about_path(&url) == Some(crate::loader::MEMORY);
            if cancellation_window
                || of_memory
                || self.dialog_defers_commit(frame, renderer_initiated, user_gesture)
            {
                let navigation = NavigationRequest {
                    id: navigation_id,
                    begin: asked.begin,
                    current_url: url.clone(),
                    url,
                    redirects: RedirectChain::default(),
                    commit_params,
                    renderer_initiated,
                    user_gesture,
                    initiator_renderer,
                    parent_asked: false,
                    reporter: None,
                    load: Loading::default(),
                    response: None,
                    end: None,
                    cancellation_window,
                    held: Some(if of_memory {
                        HeldCommit::Memory(Box::new(document), origin)
                    } else {
                        HeldCommit::Page(Box::new(document), origin)
                    }),
                    opener_policy: None,
                    blob_policy_container: net::policy_container::PolicyContainer::default(),
                    initiator_policy_container,
                    request_referrer_policy: effective_nav_policy,
                    is_post: false,
                    post_data: None,
                    post_initiator: None,
                    storage_access_inherit_origin: None,
                    current_url_credentials: None,
                    csp: Vec::new(),
                    mixed_form: None,
                };
                if let Ok(Some(before)) = self.frame_tree.set_navigation(frame, navigation) {
                    self.replaced(before);
                }
                if of_memory {
                    let post = self.poster();
                    let asked = hosts.request_memory_dump(move |processes| {
                        post(ContentsEvent::MemoryDumped {
                            frame,
                            navigation_id,
                            processes: Some(processes),
                        });
                    });
                    if let Err(error) = asked {
                        tracing::warn!(%error, "about:memory has no one to ask");
                        self.poster()(ContentsEvent::MemoryDumped {
                            frame,
                            navigation_id,
                            processes: None,
                        });
                    }
                }
                return;
            }
            if let Some(before) = self.frame_tree.take_any_navigation(frame) {
                self.replaced(before);
            }
            self.commit_about_page(
                hosts,
                peers,
                frame,
                navigation_id,
                commit_params,
                document,
                origin,
                CommitSource {
                    begin: None,
                    initiator_renderer,
                },
            );
            return;
        }
        let destination = if main_frame {
            RequestDestination::Document
        } else {
            RequestDestination::Iframe
        };
        let bounded_url =
            protocol::BoundedUrl::try_new(url.clone()).unwrap_or_else(|_| protocol::blocked_url());
        let mut request = ResourceRequest::new(bounded_url, destination);
        request.mode = protocol::network::RequestMode::Navigate;
        request.referrer_policy = nav_request_policy;
        request.upgrade_if_insecure = nav_upgrade_if_insecure;
        let mut trusted = self
            .frame_tree
            .navigation_params(frame, &url, asked.initiator);
        // Same-site-initiated (including self-initiated) same-origin child-frame
        // navigation / reload inherits per-document Storage Access while the
        // grant remains active and not sandboxed out.
        let mut storage_access_inherit_origin: Option<url::Origin> = None;
        if !main_frame
            && self.frame_tree.has_storage_access(frame)
            && !self
                .frame_tree
                .pending_sandbox(frame)
                .contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)
            && let Some(current_origin) = self.frame_tree.origin(frame)
            && current_origin.is_tuple()
            && url::Url::parse(&url)
                .ok()
                .is_some_and(|target| target.origin() == *current_origin)
        {
            let frame_site = Site::of(current_origin);
            let same_site_initiator = asked
                .initiator
                .and_then(|init| self.frame_tree.origin(init))
                .is_some_and(|init_origin| Site::of(init_origin) == frame_site);
            let top_site = self.frame_tree.origin(self.frame_tree.root()).map(Site::of);
            if same_site_initiator
                && let Some(top_site) = top_site
                && !top_site.is_opaque()
                && (frame_site == top_site
                    || self
                        .partition
                        .content_settings()
                        .is_storage_access_allowed(&frame_site, &top_site))
            {
                trusted.has_storage_access = true;
                storage_access_inherit_origin = Some(current_origin.clone());
            }
        }
        trusted.referrer = nav_referrer
            .as_deref()
            .and_then(protocol::network::sanitize_referrer_url);
        if let Some(elsewhere) = asked
            .elsewhere
            .as_ref()
            .filter(|_| asked.initiator.is_none())
        {
            trusted.initiator = Some(crate::frame_tree::serialize_origin(
                &elsewhere.origin.origin,
            ));
        }
        trusted.has_user_activation =
            asked.has_user_activation || (!asked.renderer_initiated && asked.elsewhere.is_none());
        trusted.referrer_policy = nav_trusted_policy;
        let is_post = nav_post_data.is_some();
        let mut upload_body: Option<net::UploadBody> = None;
        let mut broken_upload = false;
        if let Some(post) = nav_post_data.as_ref() {
            request.method = "POST".to_owned();
            request
                .headers
                .push(("content-type".to_owned(), post.content_type.clone()));
            if post.has_blob_parts() {
                match post
                    .resolved_token
                    .and_then(|token| self.partition.resolved_post_bodies().take(token))
                {
                    Some(Ok(upload)) => upload_body = Some(upload),
                    Some(Err(())) | None => broken_upload = true,
                }
            } else {
                upload_body = net::UploadBody::from_parts(vec![net::UploadBodyPart::Bytes(
                    post.body.as_bytes().clone(),
                )]);
            }
            if trusted.initiator.is_none()
                && let Some(init) = nav_post_initiator.as_ref()
            {
                trusted.initiator = Some(init.clone());
            }
        }
        let post_initiator = is_post.then(|| trusted.initiator.clone()).flatten();
        request.trusted = Some(trusted);
        request.load_flags = navigation_load_flags(navigation_type).union(asked.load_flags);
        // DevTools' cache disabled: past it, whatever the navigation
        // (`ApplyNetworkRequestOverrides`).
        if self.cache_disabled {
            request.load_flags = LoadFlags {
                bypass_cache: true,
                ..LoadFlags::default()
            };
        }
        let client_hints = if main_frame {
            net::ClientHintContext::top_level()
        } else {
            let parent_policy = self
                .frame_tree
                .parent(frame)
                .and_then(|parent| self.frame_tree.permissions_policy(parent))
                .cloned()
                .map(Arc::new);
            net::ClientHintContext {
                top_level_origin: self.frame_tree.top_level_origin(),
                policy: match parent_policy {
                    Some(parent) => net::ClientHintPolicy::ChildNavigation {
                        parent,
                        container: Arc::from(commit_params.container_policy()),
                        opaque_origin: commit_params
                            .sandbox_flags()
                            .contains(protocol::sandbox::SandboxFlags::ORIGIN),
                    },
                    None => net::ClientHintPolicy::TopLevel,
                },
            }
        };
        let nav_initiator_origin: Option<url::Origin> = asked
            .initiator
            .and_then(|initiator| self.frame_tree.origin(initiator).cloned())
            .or_else(|| {
                asked
                    .elsewhere
                    .as_ref()
                    .map(|elsewhere| elsewhere.origin.origin.clone())
            });
        let opener_policy =
            main_frame.then(|| self.opener_policy_status(hosts, peers, &url, nav_initiator_origin));
        let current_url_credentials =
            crate::render_process_host::EmbeddedCredentials::from_url_str(&url);
        let csp_outcome =
            self.check_navigation_csp(hosts, &csp, &url, &url, pre_upgrade_url.as_deref(), false);
        let mixed_form = (asked.form_submission && main_frame)
            .then(|| self.navigation_mixed_form(asked.initiator, asked.elsewhere.as_ref()))
            .flatten();
        let has_begin = asked.begin.is_some();
        let parent_asked =
            asked.initiator.is_some() && asked.initiator == self.frame_tree.parent(frame);
        let reporter = match asked.initiator {
            Some(initiator) => self.csp_reporter(initiator),
            None => asked.elsewhere.and_then(|elsewhere| elsewhere.reporter),
        };
        let navigation = NavigationRequest {
            id: navigation_id,
            begin: asked.begin,
            current_url: url.clone(),
            url,
            redirects: RedirectChain::default(),
            commit_params,
            renderer_initiated,
            user_gesture,
            initiator_renderer,
            parent_asked,
            reporter,
            load: Loading::default(),
            response: None,
            end: None,
            cancellation_window: has_begin,
            held: None,
            opener_policy,
            blob_policy_container: net::policy_container::PolicyContainer::default(),
            initiator_policy_container,
            request_referrer_policy: effective_nav_policy,
            is_post,
            post_data: nav_post_data,
            post_initiator,
            storage_access_inherit_origin,
            current_url_credentials,
            csp,
            mixed_form: mixed_form.clone(),
        };
        match self.frame_tree.set_navigation(frame, navigation) {
            Ok(Some(before)) => self.replaced(before),
            Ok(None) => {}
            // Its frame went.
            Err(_) => return,
        }
        if csp_outcome == NavigationCspOutcome::FormRefused {
            return self.abort_navigation(frame, navigation_id);
        }
        // A blob URL's document has the policy container of what made the
        // blob, as the blob is now.
        let is_blob = crate::render_process_host::is_blob_url(&request.url);
        if is_blob {
            let policy_container = self
                .partition
                .network()
                .blob_url_policy_container(&request.url);
            if let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) {
                navigation.blob_policy_container = policy_container;
            }
        }
        // Its redirects, its response and its end, to the UI thread
        // (`NavigationURLLoader` tells its `NavigationRequest`).
        let mut client = NavigationClient {
            frame,
            devtools_frame,
            navigation_id,
            post: self.poster(),
        };
        let failed = if csp_outcome == NavigationCspOutcome::FrameRefused {
            Some(NetError::new(
                NetErrorCode::BlockedByCsp,
                format!(
                    "{}: its parent's Content Security Policy refuses it",
                    request.url
                ),
            ))
        } else if self.check_subframe_mixed_content(hosts, frame, &request.url, &request.url, false)
        {
            Some(NetError::new(
                NetErrorCode::BlockedByMixedContent,
                format!("{}: mixed content", request.url),
            ))
        } else if broken_upload {
            Some(NetError::new(
                NetErrorCode::Failed,
                format!("{}: blob upload is unreadable", request.url),
            ))
        } else {
            None
        };
        if let Some(error) = failed {
            net::UrlLoaderClient::on_complete(
                &mut client,
                protocol::network::CompletionStatus {
                    error: Some(error),
                    encoded_body_length: 0,
                    decoded_body_length: 0,
                    completion_time: ipc::TimeTicks::now(),
                },
            );
            return;
        }
        if let Some(mixed_form) = &mixed_form {
            self.warn_if_mixed_form(hosts, mixed_form, &request.url);
        }
        // A blob URL's blob, as it is now: looked up at once, then loaded as
        // a response of any other scheme (`BlobURLLoaderFactory`).
        let load = if is_blob {
            self.partition
                .network()
                .load_blob_url(&request, None, client)
        } else {
            self.partition.network().load_with_options(
                request,
                net::LoadOptions {
                    upload_body,
                    client_hints,
                    top_frame: None,
                    redirect_check: None,
                    external_redirects: Some(external_protocol_handler::is_external),
                    coep_reporting: None,
                    prohibits_mixed_security_contexts: parent_prohibits_mixed,
                    insecure_requests_policy: parent_insecure_policy,
                    upgrade_insecure_navigations: nav_upgrade_set,
                    media_urls: None,
                },
                net::AtRedirects::Wait,
                client,
            )
        };
        if let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) {
            navigation.load.set(load);
        }
    }

    /// Whether the main frame's document committing with `params`, of
    /// `site`, goes in a browsing instance of its own, and why (Chromium's
    /// `RenderFrameHostManager::ShouldSwapBrowsingInstancesForNavigation`):
    /// its opener policy requires it; or the browser started it to another
    /// site than the one the tab shows (the address bar, automation:
    /// Chromium's `kSecuritySwap` for the transitions `TYPED` and the like,
    /// `IsBrowsingInstanceSwapAllowedForPageTransition`), not a reload or a
    /// traversal, not to a `data:` or `file:` URL, not an error page, from a
    /// document the tab has committed (a new tab's first navigation keeps
    /// the browsing instance it opened in).
    fn browsing_instance_swap(
        &self,
        hosts: &RenderProcessHosts,
        params: &CommitParams,
        document: &CommittedDocument,
        site: Option<&SiteInfo>,
    ) -> Option<BrowsingInstanceSwap> {
        if params.opener_policy_swap() {
            return Some(BrowsingInstanceSwap::OpenerPolicy);
        }
        let root = self.frame_tree.root();
        let local_scheme = ["data:", "file:"].iter().any(|scheme| {
            document
                .url
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        });
        let current = hosts
            .host(self.main_site_instance())
            .and_then(RenderProcessHost::site_info);
        // A document of no site (an opaque `about:blank`) is of the same
        // site as any (Chromium's `IsSameSite`: "about:blank URLs should
        // always be considered same site"). Compare site and isolation group
        // ignoring origin-keyed process narrowing so same-site navigations to
        // or from an `Origin-Agent-Cluster: ?1` origin keep their browsing
        // instance.
        let cross_site = current
            .zip(site)
            .is_some_and(|(current, site)| !current.is_same_site(site));
        (params.browser_initiated()
            && params.navigation_type() == FrameLoadType::Standard
            && document.error_page.is_none()
            && !local_scheme
            && self.frame_tree.has_committed_real_load(root)
            && cross_site)
            .then_some(BrowsingInstanceSwap::Security)
    }

    /// The opener policy and COOP navigation reporting state of a main-frame
    /// navigation from the currently committed document (or a popup's initial
    /// `about:blank` inherited from its opener).
    fn opener_policy_status(
        &self,
        hosts: &RenderProcessHosts,
        peers: &Peers<'_>,
        initial_url: &str,
        initiator_origin: Option<url::Origin>,
    ) -> CrossOriginOpenerPolicyStatus {
        let root = self.frame_tree.root();
        let pc = self.frame_tree.policy_container(root);
        let from_initial_empty = !self.frame_tree.has_committed_real_load(root);
        let (url, reporting_source) = if from_initial_empty
            && let Some((opener_url, opener_source)) = &self.initial_coop_reporter
        {
            (opener_url.clone(), *opener_source)
        } else {
            (
                self.frame_tree
                    .url(root)
                    .map(crate::render_process_host::strip_url_for_reporting_str)
                    .unwrap_or_default(),
                self.frame_tree.reporting_source(root),
            )
        };
        let bi = self.browsing_instance();
        let has_other_windows_in_bcg = peers
            .tabs
            .iter()
            .any(|other| other.tab != self.tab && other.browsing_instance() == bi)
            || hosts.has_other_tabs_in_browsing_instance(bi, self.tab);
        CrossOriginOpenerPolicyStatus::new_with_reporting(
            cross_origin_opener_policy::CoopNavigationStart {
                policy: net::cross_origin_opener_policy::OpenerPolicy {
                    value: pc.opener_policy,
                    reporting_endpoint: pc.opener_policy_reporting_endpoint,
                    report_only_value: pc.opener_policy_report_only,
                    report_only_reporting_endpoint: pc.opener_policy_report_only_reporting_endpoint,
                },
                origin: self
                    .frame_tree
                    .origin(root)
                    .cloned()
                    .unwrap_or_else(url::Origin::new_opaque),
                url,
                reporting_source,
                from_initial_empty,
                has_other_windows_in_bcg,
                initial_url: crate::render_process_host::strip_url_for_reporting_str(initial_url),
                initiator_origin,
            },
        )
    }

    /// Parses `Reporting-Endpoints` for a top-level response only when its
    /// COOP or COOP-Report-Only policy specifies a `report-to` endpoint.
    fn coop_response_destination(
        url: &str,
        origin: &url::Origin,
        headers: &[(String, String)],
        policy: &net::cross_origin_opener_policy::OpenerPolicy,
    ) -> Option<cross_origin_opener_policy::CoopReportDestination> {
        if policy.reporting_endpoint.is_none() && policy.report_only_reporting_endpoint.is_none() {
            return None;
        }
        let parsed = url::Url::parse(url).ok()?;
        let values = headers.iter().filter_map(|(name, value)| {
            name.eq_ignore_ascii_case("reporting-endpoints")
                .then_some(value.as_str())
        });
        let endpoints = site::reporting::parse_reporting_endpoints(&parsed, values);
        if endpoints.is_empty() {
            return None;
        }
        Some(
            cross_origin_opener_policy::CoopReportDestination::ResponseEndpoints {
                origin: origin.clone(),
                url: parsed,
                endpoints,
            },
        )
    }

    /// Queues browser-originated COOP navigation breakage reports into
    /// `ReportingService` (`type: "coop"`, never delivered to
    /// `ReportingObserver`).
    fn dispatch_coop_reports(&self, reports: Vec<cross_origin_opener_policy::CoopPendingReport>) {
        if reports.is_empty() {
            return;
        }
        let network = self.partition.network();
        for report in reports {
            let queued = net::QueuedReport {
                endpoint: report.endpoint,
                report_type: "coop".to_owned(),
                url: report.url,
                body_json: report.fields.to_reporting_api_json(),
            };
            match report.destination {
                cross_origin_opener_policy::CoopReportDestination::LiveSource(source_id) => {
                    network.queue_report(source_id, queued);
                }
                cross_origin_opener_policy::CoopReportDestination::ResponseEndpoints {
                    origin,
                    url,
                    endpoints,
                } => {
                    if endpoints.is_empty() {
                        continue;
                    }
                    let site = site::Site::of(&origin);
                    let site_str = (!site.is_opaque()).then(|| site.serialize());
                    let trusted = protocol::network::TrustedParams {
                        site_for_cookies: site_str.clone(),
                        top_frame_site: site_str.clone(),
                        frame_site: site_str,
                        initiator: Some(origin.ascii_serialization()),
                        ..protocol::network::TrustedParams::default()
                    };
                    let source_id = network.allocate_reporting_source();
                    network.register_reporting_source(net::ReportingSourceRegistration {
                        source_id,
                        storage_key: site::StorageKey::first_party(&origin),
                        origin,
                        url,
                        trusted,
                        endpoints,
                    });
                    network.queue_report(source_id, queued);
                    network.destroy_reporting_source(source_id);
                }
            }
        }
    }

    /// What posts an event to the UI thread, as the network's are.
    fn poster(&self) -> Poster {
        let on_event = self.launch.on_event.clone();
        let tab = self.tab;
        Arc::new(move |event| {
            let on_event = on_event.lock().unwrap_or_else(|e| e.into_inner());
            on_event(Some(tab), event);
        })
    }

    /// The document of `frame`'s navigation to `url`, as `initiator` asked
    /// (or a page of another tab, of origin `opener`), if it loads nothing
    /// (Chromium's `NeedsUrlLoader`), and its origin: `about:blank`'s
    /// empty, of the initiator's origin (an opaque one for one the browser
    /// starts); a child frame's `about:srcdoc`, its
    /// iframe's `srcdoc`, of its parent's origin, if it may have it
    /// (`may_commit_srcdoc`), else the error page; the main frame's other
    /// built-in pages, of no origin. `None` for any other URL.
    /// Why child frame `frame`'s navigation response at `url` with
    /// `headers` is refused by its parent's embedder policy, if it is: its
    /// Queues a COEP report into `parent`'s `Reporting-Endpoints` (when
    /// configured) and delivers it to `parent`'s `ReportingObserver`s.
    fn emit_parent_coep_report(
        &self,
        parent: FrameTreeNodeId,
        fields: site::reporting::CoepReportFields,
    ) {
        let context_url = self
            .frame_tree
            .url(parent)
            .map(site::reporting::sanitize_coep_blocked_url_str)
            .unwrap_or_else(|| "about:blank".to_owned());
        let parent_pc = self.frame_tree.policy_container(parent);
        let endpoint = match fields.disposition {
            site::reporting::ReportDisposition::Enforce => {
                parent_pc.embedder_policy_reporting_endpoint
            }
            site::reporting::ReportDisposition::Reporting => {
                parent_pc.embedder_policy_report_only_reporting_endpoint
            }
        };
        if let (Some(source_id), Some(endpoint)) =
            (self.frame_tree.reporting_source(parent), endpoint)
        {
            self.partition.network().queue_report(
                source_id,
                net::QueuedReport {
                    endpoint,
                    report_type: "coep".to_owned(),
                    url: context_url.clone(),
                    body_json: fields.to_reporting_api_json(),
                },
            );
        }
        if let Some(host) = self.frame_tree.host(parent)
            && let Some(report) =
                crate::render_process_host::build_coep_delivered_report(&context_url, &fields)
        {
            host.handle.send(RendererMsg::DeliverReport {
                request_id: None,
                target: protocol::reporting::ReportTarget::Frame(host.local_token),
                report,
            });
        }
    }

    /// Checks a child frame navigation response's `Cross-Origin-Resource-Policy`
    /// against its parent's report-only and enforced embedder policies (at each
    /// redirect hop and the final response; HTML's "cross-origin resource
    /// policy check" / Chromium's `NavigationRequest::EnforceCOEP`).
    ///
    /// Emits `corp` COEP reports when a missing CORP header is defaulted to
    /// `same-origin` by the parent's report-only or enforced COEP, using the
    /// stripped `initial_url` as `blockedURL` so cross-origin redirect targets
    /// are never leaked.
    fn check_child_navigation_corp(
        &self,
        frame: FrameTreeNodeId,
        initial_url: &str,
        response_url: &str,
        headers: &[(String, String)],
    ) -> Option<BlockedByResponseReason> {
        let parent = self.frame_tree.parent(frame)?;
        if is_local_scheme(response_url) {
            return None;
        }
        let Ok(parsed) = url::Url::parse(response_url) else {
            return None;
        };
        let parent_origin = crate::frame_tree::serialize_origin(self.frame_tree.origin(parent)?);
        let parent_pc = self.frame_tree.policy_container(parent);
        if parent_pc.embedder_policy_report_only
            != protocol::network::CrossOriginEmbedderPolicy::UnsafeNone
            && net::blocks_navigation(
                &parent_origin,
                &parsed,
                headers,
                parent_pc.embedder_policy_report_only,
            ) == Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep)
        {
            self.emit_parent_coep_report(
                parent,
                site::reporting::CoepReportFields {
                    report_type: site::reporting::CoepReportType::Corp,
                    blocked_url: site::reporting::sanitize_coep_blocked_url_str(initial_url),
                    destination: Some("iframe".to_owned()),
                    disposition: site::reporting::ReportDisposition::Reporting,
                },
            );
        }
        if let Some(reason) =
            net::blocks_navigation(&parent_origin, &parsed, headers, parent_pc.embedder_policy)
        {
            if reason == BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep
            {
                self.emit_parent_coep_report(
                    parent,
                    site::reporting::CoepReportFields {
                        report_type: site::reporting::CoepReportType::Corp,
                        blocked_url: site::reporting::sanitize_coep_blocked_url_str(initial_url),
                        destination: Some("iframe".to_owned()),
                        disposition: site::reporting::ReportDisposition::Enforce,
                    },
                );
            }
            return Some(reason);
        }
        None
    }

    /// Checks a child frame navigation's final response embedder policy
    /// (`document`) against its parent's report-only and enforced embedder
    /// policies (HTML's "check a navigation response's adherence to its
    /// embedder policy" / Chromium's `CheckResponseAdherenceToCoep`).
    fn check_child_navigation_coep_adherence(
        &self,
        frame: FrameTreeNodeId,
        response_url: &str,
        document: protocol::network::CrossOriginEmbedderPolicy,
    ) -> Option<BlockedByResponseReason> {
        let parent = self.frame_tree.parent(frame)?;
        let parent_pc = self.frame_tree.policy_container(parent);
        if parent_pc
            .embedder_policy_report_only
            .compatible_with_cross_origin_isolation()
            && !document.compatible_with_cross_origin_isolation()
        {
            self.emit_parent_coep_report(
                parent,
                site::reporting::CoepReportFields {
                    report_type: site::reporting::CoepReportType::Navigation,
                    blocked_url: site::reporting::sanitize_coep_blocked_url_str(response_url),
                    destination: None,
                    disposition: site::reporting::ReportDisposition::Reporting,
                },
            );
        }
        if parent_pc
            .embedder_policy
            .compatible_with_cross_origin_isolation()
            && !document.compatible_with_cross_origin_isolation()
        {
            self.emit_parent_coep_report(
                parent,
                site::reporting::CoepReportFields {
                    report_type: site::reporting::CoepReportType::Navigation,
                    blocked_url: site::reporting::sanitize_coep_blocked_url_str(response_url),
                    destination: None,
                    disposition: site::reporting::ReportDisposition::Enforce,
                },
            );
            return Some(BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader);
        }
        None
    }

    /// Commits a local `about:` document after checking child-frame COEP
    /// adherence (HTML's "check a navigation response's adherence to its
    /// embedder policy" also applies when a local scheme inherits `COEP: none`
    /// from its initiator inside a `COEP: require-corp` parent).
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards the navigation commit fields to commit or commit_refused"
    )]
    fn commit_about_page(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        mut commit_params: CommitParams,
        document: CommittedDocument,
        origin: CommittedOrigin,
        source: CommitSource,
    ) {
        if document.error_page.is_none() {
            let csp_sandbox =
                site::csp::sandbox_flags_of(&document.policy_container.content_security_policies);
            commit_params.union_sandbox_flags(csp_sandbox);
        }
        if document.error_page.is_none()
            && let Some(reason) = self.check_child_navigation_coep_adherence(
                frame,
                &document.url,
                document.policy_container.embedder_policy,
            )
        {
            let error = NetError::blocked_by_response(
                reason,
                format!(
                    "{}: its parent's Cross-Origin-Embedder-Policy refuses it",
                    document.url
                ),
            );
            tracing::warn!(url = %document.url, ?reason, "a frame's response refused");
            self.commit_refused(
                hosts,
                peers,
                frame,
                navigation_id,
                commit_params,
                source,
                document.url,
                error,
            );
            return;
        }
        self.commit(
            hosts,
            peers,
            frame,
            navigation_id,
            commit_params,
            document,
            Some(origin),
            source,
        );
    }

    /// `frame`'s navigation `navigation_id` to `url` refused, as `error`
    /// says (`NavigationRefused`): its error page commits in its place.
    #[expect(
        clippy::too_many_arguments,
        reason = "a refused navigation's commit has that many parts"
    )]
    fn commit_refused(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        commit_params: CommitParams,
        source: CommitSource,
        url: String,
        error: NetError,
    ) {
        let devtools_frame = self
            .frame_tree
            .devtools_token(frame)
            .unwrap_or_else(|| self.frame_tree.root_devtools_token());
        self.post(ContentsEvent::NavigationRefused {
            frame: devtools_frame,
            navigation_id,
            error: error.clone(),
        });
        let document = CommittedDocument::error_page(url, error);
        self.commit(
            hosts,
            peers,
            frame,
            navigation_id,
            commit_params,
            document,
            None,
            source,
        );
    }

    /// The full enforced and report-only embedder policy (including `report-to`
    /// endpoints) of a document of `frame` from a response at `url` with
    /// `headers`: its headers', in a secure context, by the top-level
    /// document's URL (`top_level_url`).
    fn embedder_policy_of_response(
        &self,
        frame: FrameTreeNodeId,
        url: &str,
        headers: &[(String, String)],
    ) -> net::cross_origin_embedder_policy::EmbedderPolicy {
        self.top_level_url(frame, url)
            .map_or_else(Default::default, |top| {
                net::cross_origin_embedder_policy::of_response_full(&top, headers)
            })
    }

    /// The isolated group a document of `frame` committing (`document`, of
    /// `origin`) is of (Chromium's `NavigationRequest::
    /// ComputeWebExposedIsolationInfo`): a main frame's, its own origin if
    /// its opener policy is `same-origin-plus-COEP` (its browsing instance
    /// cross-origin isolated: the opener policy's table has it swap to one
    /// of its own whenever this changes); a child frame's, its main frame's
    /// document's. None for one that isn't isolated. Recomputed as it
    /// commits, a traversal's too, not kept with its history entry.
    fn isolation_of(
        &self,
        frame: FrameTreeNodeId,
        document: &CommittedDocument,
        origin: &CommittedOrigin,
    ) -> Option<url::Origin> {
        if frame == self.frame_tree.root() {
            (document.policy_container.opener_policy == CrossOriginOpenerPolicy::SameOriginPlusCoep)
                .then(|| origin.origin.clone())
        } else {
            self.frame_tree.isolation()
        }
    }

    /// The URL of the top-level document of a document of `frame` at `url`
    /// committing (HTML's top-level creation URL): `url` itself for the
    /// main frame's.
    fn top_level_url(&self, frame: FrameTreeNodeId, url: &str) -> Option<url::Url> {
        let root = self.frame_tree.root();
        let top = if frame == root {
            Some(url)
        } else {
            self.frame_tree.url(root)
        };
        top.and_then(|top| url::Url::parse(top).ok())
    }

    fn about_document(
        &self,
        frame: FrameTreeNodeId,
        url: &str,
        asked: &Asked,
        inherited: Option<net::policy_container::PolicyContainer>,
        nav_referrer: Option<&str>,
        nav_policy: protocol::network::ReferrerPolicy,
    ) -> Option<(CommittedDocument, CommittedOrigin)> {
        let main_frame = frame == self.frame_tree.root();
        let page = |markup: &str| CommittedDocument::page(url.to_owned(), markup.to_owned());
        // The initiator's document's origin: a frame of this tab's, or of
        // another's.
        let initiator = asked
            .initiator
            .and_then(|initiator| self.frame_tree.committed_origin(initiator))
            .or_else(|| {
                asked
                    .elsewhere
                    .as_ref()
                    .map(|elsewhere| elsewhere.origin.clone())
            });
        // Its policy container: an `about:blank`'s, the one it inherits
        // (`inherited`: its history item's or its initiator's), or an empty
        // one for the browser's own; an `about:srcdoc`'s, its parent's.
        let with = |mut document: CommittedDocument, policy_container| {
            document.policy_container = policy_container;
            document
        };
        match crate::loader::about_path(url)? {
            "blank" => {
                let origin = initiator.unwrap_or_else(CommittedOrigin::opaque);
                let mut document = with(page(""), inherited.unwrap_or_default());
                document.referrer = nav_referrer
                    .and_then(|src| url::Url::parse(src).ok())
                    .zip(url::Url::parse(url).ok())
                    .and_then(|(src, dst)| {
                        net::referrer::determine_referrer(&src, &dst, nav_policy)
                    })
                    .unwrap_or_default();
                document.request_referrer_policy = nav_policy;
                Some((document, origin))
            }
            "srcdoc" if !main_frame => {
                if initiator
                    .is_some_and(|initiator| !self.may_commit_srcdoc(frame, &initiator.origin))
                {
                    tracing::warn!(url, "a navigation to about:srcdoc the page may not make");
                    let error = NetError::new(NetErrorCode::InvalidUrl, url);
                    let document = CommittedDocument::error_page(url.to_owned(), error);
                    return Some((document, CommittedOrigin::opaque()));
                }
                let parent = self.frame_tree.parent(frame)?;
                let origin = self.frame_tree.committed_origin(parent)?;
                let document = page(self.frame_tree.srcdoc(frame)?);
                Some((
                    with(document, self.frame_tree.policy_container(parent)),
                    origin,
                ))
            }
            // Made once the processes have said what they have
            // (`on_memory_dumped`).
            crate::loader::MEMORY if main_frame => Some((page(""), CommittedOrigin::opaque())),
            _ if main_frame => {
                let markup = crate::loader::about_page(url)?;
                Some((page(markup), CommittedOrigin::opaque()))
            }
            _ => None,
        }
    }

    /// Whether `by` may have child frame `frame` commit its
    /// `about:srcdoc` (Chromium's `NavigationRequest::CheckAboutSrcDoc`):
    /// its content is its parent's, so an initiator of its parent's origin
    /// may, or one of its own origin while it shows one already (it
    /// reloads). Any other may not: HTML has no navigations to it.
    fn may_commit_srcdoc(&self, frame: FrameTreeNodeId, by: &url::Origin) -> bool {
        let tree = &self.frame_tree;
        let reloads = tree
            .url(frame)
            .is_some_and(|url| crate::loader::about_path(url) == Some("srcdoc"))
            && tree.origin(frame) == Some(by);
        let parents = tree
            .parent(frame)
            .is_some_and(|parent| tree.origin(parent) == Some(by));
        reloads || parents
    }

    /// `before`, `frame`'s navigation, stops for another: its load goes with
    /// it, and the renderer hears that one it asked for won't commit.
    /// `FrameTree::StopLoading`: every frame's navigation on its way stops,
    /// the renderer told of those it asked for, and the session history
    /// forgets them; and every frame's document whose body still comes
    /// stops loading.
    fn stop_loading(&mut self) {
        self.stop_loading_subtree(self.frame_tree.root(), true, false);
    }

    /// Stops pending navigations and ongoing document body streams for `root`
    /// and every frame beneath it. History traversals are stopped only when
    /// `stop_traversals` is `true` (browser-driven stop); `window.stop()`
    /// passes `false` per HTML and sets `notify_descendant_local_roots` so
    /// out-of-process subframes (including same-process frames nested beneath
    /// a remote frame) abort their own local subtrees.
    fn stop_loading_subtree(
        &mut self,
        root: FrameTreeNodeId,
        stop_traversals: bool,
        notify_descendant_local_roots: bool,
    ) {
        for frame in self.frame_tree.subtree(root) {
            let navigation = if stop_traversals {
                self.frame_tree.take_any_navigation(frame)
            } else {
                self.frame_tree.take_non_traversal_navigation(frame)
            };
            if let Some(navigation) = navigation {
                self.controller.did_stop(navigation.id);
                self.replaced(navigation);
            }
            drop(self.frame_tree.take_any_document_load(frame));
            if notify_descendant_local_roots
                && frame != root
                && let Some(host) = self.frame_tree.host(frame)
                && !host.crashed
                && host.is_local_root()
            {
                host.handle.send(RendererMsg::StopFrameLoading {
                    frame: host.local_token,
                });
            }
        }
    }

    fn replaced(&self, before: NavigationRequest) {
        if let Some(begin) = before.begin {
            begin.dropped();
        }
    }

    /// `event` to the UI thread, as the network's are.
    fn post(&self, event: ContentsEvent) {
        let on_event = self
            .launch
            .on_event
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        on_event(Some(self.tab), event);
    }

    /// Prepares the target `SiteInstance` and renderer lock for a main-frame
    /// commit (`frame == root`), swapping the tab's main renderer if its site
    /// or script engine does not match. Kept separate from subframe process
    /// assignment so main-frame browsing-instance changes remain self-contained.
    fn prepare_main_frame_commit(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        navigation_id: u64,
        params: &mut CommitParams,
        document: &CommittedDocument,
        origin: &CommittedOrigin,
    ) -> bool {
        let root = self.frame_tree.root();
        let paint_holding = self.allows_paint_holding(&origin.origin);
        params.set_paint_holding(paint_holding);
        let script_engine = ScriptEngineKind::of_document(
            &document.mime_type,
            &document.body,
            self.launch.launcher.has_wasm_engine(),
        );
        params.set_script_engine(script_engine);
        // A reload's or a traversal's to the same URL, the site its
        // entry's document committed as (a `data:` URL's or sandboxed
        // document's opaque one), discarded if the response flipped between
        // opaque sandboxed and tuple origins across reloads.
        let isolation = self.isolation_of(root, document, origin);
        let sandboxed_origin = document.error_page.is_none()
            && params
                .sandbox_flags()
                .contains(protocol::sandbox::SandboxFlags::ORIGIN);
        let base_site = self
            .controller
            .kept_site(&self.frame_tree, root, navigation_id, &document.url)
            .filter(|kept| {
                if document.error_page.is_some() {
                    true
                } else if sandboxed_origin {
                    kept.is_opaque_web()
                } else if origin.origin.is_tuple() {
                    !kept.is_opaque_web()
                } else {
                    true
                }
            })
            .or_else(|| SiteInfo::of_document(&document.url, origin, sandboxed_origin))
            .map(|site| site.isolated(isolation.clone()));
        let main_site = Rc::clone(self.main_site_instance());
        // In a browsing instance of its own, it is in a renderer of its
        // own: `instance_for` finds none of a new one's.
        let swap = self.browsing_instance_swap(hosts, params, document, base_site.as_ref());
        let browsing_instance = if swap.is_some() {
            BrowsingInstanceId::new()
        } else {
            main_site.browsing_instance()
        };
        let oac = hosts.resolve_origin_agent_cluster(
            browsing_instance,
            &origin.origin,
            isolation.is_some(),
            document.origin_agent_cluster_header,
        );
        params.set_origin_agent_cluster(oac.is_origin_keyed());
        let site = match base_site {
            Some(_) if oac.isolates_process() => {
                Some(SiteInfo::for_origin(origin.origin.clone()).isolated(isolation))
            }
            Some(site) => Some(site.with_origin(None)),
            None => None,
        };
        let shared = hosts
            .instance_for(browsing_instance, site.as_ref(), script_engine)
            .filter(|existing| !Rc::ptr_eq(existing, &main_site));
        let needs_swap = swap.is_some()
            || shared.is_some()
            || hosts.host(&main_site).is_none_or(|host| {
                !site_info::admits(host.site_info(), site.as_ref())
                    || !host.admits_script_engine(script_engine)
            });
        // Clear `window.name` before `swap_renderer` so `CreateLocalRoot` in
        // the new browsing instance never receives the previous group's name
        // (HTML `#resetBCName`).
        if swap.is_some_and(BrowsingInstanceSwap::clears_name) {
            self.frame_tree
                .set_name(root, protocol::BoundedFrameName::new());
        }
        if needs_swap {
            if let Some(swap) = swap {
                tracing::info!(?swap, url = %document.url, "a new browsing instance");
            }
            if !self.swap_renderer(hosts, peers, shared, paint_holding, browsing_instance) {
                self.controller.did_stop(navigation_id);
                return false;
            }
            // The new renderer asked for nothing: the number was the
            // one before's.
            params.forget_begin_id();
        }
        self.controller.committing_site(navigation_id, site.clone());
        let main_site = Rc::clone(self.main_site_instance());
        let main_renderer = self.main_handle().id();
        if let Some(site) = site {
            let set = hosts
                .host_mut(&main_site)
                .map(|host| host.set_site_info(site.clone()));
            if let Some(Err(lock)) = set {
                self.lock_mismatch(
                    hosts,
                    main_renderer,
                    &Some(*lock),
                    &format!("{site:?}"),
                    "a document",
                );
                self.controller.did_stop(navigation_id);
                return false;
            }
        }
        let set_engine = hosts
            .host_mut(&main_site)
            .map(|host| host.set_script_engine(script_engine));
        if let Some(Err(locked)) = set_engine {
            tracing::error!(
                ?locked,
                ?script_engine,
                "a renderer's script engine lock refuses what it was to commit"
            );
            self.received_bad_message_from(
                hosts,
                main_renderer,
                BadMessageReason::ProcessLockMismatch,
            );
            self.controller.did_stop(navigation_id);
            return false;
        }
        true
    }

    /// What `renderer` knows `frame` by: its local frame there (its current
    /// document's, or a child's swapped back into its parent's process and
    /// not committed yet), or its proxy.
    fn token_in(&self, frame: FrameTreeNodeId, renderer: RendererId) -> Option<FrameToken> {
        if let Some(host) = self
            .frame_tree
            .host(frame)
            .filter(|host| host.renderer_id() == renderer)
        {
            return Some(FrameToken::Local(host.local_token));
        }
        if let Some(proxy) = self.frame_tree.proxy(frame, renderer) {
            return Some(FrameToken::Remote(proxy.token));
        }
        self.frame_tree
            .speculative_host(frame)
            .filter(|spec| !spec.is_local_root() && spec.renderer_id() == renderer)
            .map(|spec| FrameToken::Local(spec.local_token))
    }

    /// A proxy for `frame` in `target_instance`'s renderer, unless the frame
    /// is of that renderer or has one there already
    /// (`RenderFrameHostManager::CreateRenderFrameProxy`): told with its
    /// parent and the sibling before it as that renderer knows them, so the
    /// frames a remote window's script counts (`length`, `frames[i]`, named)
    /// are in the tree's order there too. Its parent and the siblings before
    /// it are to have theirs first.
    fn ensure_proxy(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        target_instance: &Rc<SiteInstance>,
        opener: Option<FrameToken>,
        permitted_sandboxed_navigator: Option<FrameToken>,
    ) {
        let Some(target_rph) = hosts.host(target_instance) else {
            return;
        };
        let target_renderer = target_rph.id();
        if self.token_in(frame, target_renderer).is_some() {
            return;
        }
        let parent = self.frame_tree.parent(frame);
        let parent_token = parent.and_then(|parent| self.token_in(parent, target_renderer));
        let previous_sibling = parent.and_then(|parent| {
            let siblings = self.frame_tree.children(parent);
            let at = siblings.iter().position(|&sibling| sibling == frame)?;
            let before = *siblings.get(at.checked_sub(1)?)?;
            self.token_in(before, target_renderer)
        });
        let Some(devtools_frame_token) = self.frame_tree.devtools_token(frame) else {
            return;
        };
        let replication = self.frame_tree.replication_state(frame).unwrap_or_default();
        let token = remote_frame_token();
        target_rph.send_process(RendererMsg::CreateRemoteFrame {
            page: self.page_token,
            token,
            devtools_frame_token,
            parent: parent_token,
            previous_sibling,
            is_main_frame: frame == self.frame_tree.root(),
            replication,
            opener,
            permitted_sandboxed_navigator,
        });
        self.frame_tree.insert_proxy(
            frame,
            target_renderer,
            RemoteFrameProxy {
                token,
                site_instance: Rc::clone(target_instance),
            },
        );
        if frame == self.frame_tree.root() {
            self.send_remote_main_frame_state(hosts, Some(target_renderer));
        }
    }

    /// Proxies inside `target_instance`'s renderer for every frame of the
    /// tree that isn't of that renderer (`CreateProxiesForSiteInstance`): a
    /// renderer with a frame in the tree mirrors all of it, since script
    /// reaches any frame from any other (`top.frames[1].frames[0]`) and
    /// counts and names them with no round trip to the browser. In tree
    /// order: each after its parent and the siblings before it.
    /// `root_opener` and `root_permitted_sandboxed_navigator` are what that
    /// renderer knows the main frame's opener and permitted sandboxed
    /// navigator by, for its proxy there.
    fn create_proxies_for_site_instance(
        &mut self,
        hosts: &RenderProcessHosts,
        target_instance: &Rc<SiteInstance>,
        root_opener: Option<FrameToken>,
        root_permitted_sandboxed_navigator: Option<FrameToken>,
    ) {
        let root = self.frame_tree.root();
        let mut stack = vec![root];
        while let Some(frame) = stack.pop() {
            let opener = root_opener.filter(|_| frame == root);
            let permitted_sandboxed_navigator =
                root_permitted_sandboxed_navigator.filter(|_| frame == root);
            self.ensure_proxy(
                hosts,
                frame,
                target_instance,
                opener,
                permitted_sandboxed_navigator,
            );
            stack.extend(self.frame_tree.children(frame).iter().rev().copied());
        }
    }

    /// Each renderer that has the main frame's proxy told what its script
    /// decides a `close()` of that window by: whether script opened the
    /// tab, and its session history's length (Chromium gives every
    /// `blink::Page` of a tab these: `SetOpenedByDOM`, and the history
    /// length to each of its views). To `only`, or to all of them.
    fn send_remote_main_frame_state(&self, hosts: &RenderProcessHosts, only: Option<RendererId>) {
        let (_, length) = self.controller.offset_and_length();
        for (renderer, proxy) in self.frame_tree.proxies(self.frame_tree.root()) {
            if only.is_some_and(|only| only != renderer) {
                continue;
            }
            if let Some(host) = hosts.host_by_id(renderer) {
                host.send_process(RendererMsg::RemoteMainFrameState {
                    remote: proxy.token,
                    opened_by_script: self.opened_by_script,
                    history_length: length,
                });
            }
        }
    }

    /// `send_remote_main_frame_state` to every renderer with the main
    /// frame's proxy, if the session history's length isn't what they were
    /// last told: after whatever may have changed it (a renderer's
    /// message, a navigation's step).
    fn sync_remote_main_frame_state(&mut self, hosts: &RenderProcessHosts) {
        let (_, length) = self.controller.offset_and_length();
        if length != self.told_history_length {
            self.told_history_length = length;
            self.send_remote_main_frame_state(hosts, None);
        }
    }

    /// What `renderer` knows the frame that opened this tab by, if it
    /// knows it (`RenderFrameHostManager::GetOpenerFrameToken`): its local
    /// frame there, or its proxy.
    fn opener_token_in(&self, peers: &Peers<'_>, renderer: RendererId) -> Option<FrameToken> {
        let (tab, node) = self.opener?;
        peers
            .tabs
            .iter()
            .find(|contents| contents.tab == tab)?
            .token_in(node, renderer)
    }

    /// What `renderer` knows this tab's one permitted sandboxed navigator by,
    /// if it knows it (its local frame there or its proxy).
    fn permitted_sandboxed_navigator_token_in(
        &self,
        peers: &Peers<'_>,
        renderer: RendererId,
    ) -> Option<FrameToken> {
        let (tab, node) = self.permitted_sandboxed_navigator?;
        peers
            .tabs
            .iter()
            .find(|contents| contents.tab == tab)?
            .token_in(node, renderer)
    }

    /// `RenderFrameHostManager::CreateOpenerProxies`: `target_instance`'s
    /// renderer, which a frame of this tab goes to, mirrors the tree of
    /// the tab that opened this one, and of the one that opened that, and
    /// so on up: this tab's script reaches each (`opener`, `opener.top`,
    /// `opener.opener`, any frame of theirs). The furthest first, so each
    /// main frame's proxy is made knowing its own opener's. A chain that
    /// comes back to a tab it passed ends there (Chromium tells those
    /// their openers after, which nothing here needs yet: no script reads
    /// an opener's opener's back link before it is one of this renderer's
    /// own frames).
    fn create_opener_proxies(
        &self,
        hosts: &RenderProcessHosts,
        peers: &mut Peers<'_>,
        target_instance: &Rc<SiteInstance>,
    ) {
        let Some(renderer) = hosts.host(target_instance).map(RenderProcessHost::id) else {
            return;
        };
        let mut chain = Vec::new();
        let mut opener = self.opener;
        while let Some((tab, _)) = opener {
            let Some(at) = peers.position(tab) else {
                break;
            };
            if chain.contains(&at) {
                break;
            }
            chain.push(at);
            opener = peers.tabs.get(at).and_then(|contents| contents.opener);
        }
        for &at in chain.iter().rev() {
            let opener = peers
                .tabs
                .get(at)
                .and_then(|contents| contents.opener_token_in(peers, renderer));
            let permitted = peers.tabs.get(at).and_then(|contents| {
                contents.permitted_sandboxed_navigator_token_in(peers, renderer)
            });
            if let Some(contents) = peers.tabs.get_mut(at) {
                contents.create_proxies_for_site_instance(
                    hosts,
                    target_instance,
                    opener,
                    permitted,
                );
            }
        }
    }

    /// A proxy for `frame`, new in the tree, in every renderer that mirrors
    /// it (`CreateProxiesForChildFrame`): those with a proxy of its parent.
    fn create_proxies_for_child_frame(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
    ) {
        let Some(parent) = self.frame_tree.parent(frame) else {
            return;
        };
        for (_, proxy) in self.frame_tree.proxies(parent) {
            self.ensure_proxy(hosts, frame, &proxy.site_instance, None, None);
        }
    }

    /// Releases `host` (an out-of-process local root), revoking any embedder
    /// authorization and Viz `FrameSinkHierarchy` edge for `parent_embedder`,
    /// invalidating its Viz sink, removing it from `hosts` (unloading or
    /// abandoning if it was the last local root on its process), and cleaning
    /// up any proxies for its renderer if this tab no longer uses that
    /// renderer. Returns the parent embedder's new `embed_epoch` if an active
    /// embed grant was retired so the caller can deliver it to the parent.
    fn release_local_root_host(
        &mut self,
        hosts: &mut RenderProcessHosts,
        host: &FrameHost,
        parent_embedder: Option<(RendererId, FrameSinkId)>,
        abandon: bool,
    ) -> Option<(RendererId, FrameSinkId, u64)> {
        let mut revoked_epoch = None;
        if let Some(sink) = host.frame_sink_id {
            hosts.revoke_all_embeds(host.renderer_id(), sink);
            if let Some((parent_renderer, parent_sink)) = parent_embedder {
                match hosts.revoke_embed(parent_renderer, parent_sink, sink) {
                    Ok(Some(epoch)) => {
                        revoked_epoch = Some((parent_renderer, parent_sink, epoch));
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.received_bad_message_from(
                            hosts,
                            parent_renderer,
                            BadMessageReason::FrameSink(
                                protocol::viz::InvalidFrameSinkMsg::EmbedsSurface,
                            ),
                        );
                    }
                }
                self.frame_sinks
                    .unregister_hierarchy(&self.viz, parent_sink, sink);
            }
            self.frame_sinks.invalidate(&self.viz, sink);
            self.viz_frame_tokens.remove(&sink);
        }
        self.drop_visual_state_waits_for_local_root(host.local_root);
        self.drop_idle_frame_waits_for_local_root(host.local_root);
        self.on_local_root_gone(host.local_root);
        if let Some(released) = hosts.release_local_root(&host.site_instance, host.local_root) {
            if abandon {
                released.abandon();
            } else {
                released.unload();
            }
        }
        self.cleanup_unused_renderer_proxies(hosts, host.renderer_id());
        revoked_epoch
    }

    /// If `renderer` no longer hosts any node (`current` or `speculative`) in
    /// this tab, deletes all proxies belonging to `renderer` in this tab's
    /// frame tree and retires those proxy tokens until `renderer` acknowledges
    /// `DeleteRemoteFrame` (keeping any earlier retired tokens intact while
    /// `renderer` stays alive).
    fn cleanup_unused_renderer_proxies(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
    ) {
        if self.frame_tree.has_renderer(renderer) {
            return;
        }
        self.entries_heard.remove(&renderer);
        let removed_proxies = self.frame_tree.remove_all_proxies_for(renderer);
        if removed_proxies.is_empty() || hosts.host_by_id(renderer).is_none() {
            return;
        }
        let epoch = hosts.next_frame_lifecycle_epoch(renderer);
        let items = removed_proxies.iter().map(|proxy| {
            (
                crate::frame_lifecycle::RetiredFrameToken::Remote(proxy.token),
                None,
            )
        });
        let retire_epoch = match self.frame_tree.retire_batch_at(renderer, items, epoch) {
            Ok(Some(e)) => e,
            Ok(None) => 0,
            Err(_) => {
                self.received_bad_message_from(
                    hosts,
                    renderer,
                    BadMessageReason::DetachUnknownFrame,
                );
                return;
            }
        };
        if let Some(rph) = hosts.host_by_id(renderer) {
            for proxy in removed_proxies {
                rph.send_process(RendererMsg::DeleteRemoteFrame {
                    remote: proxy.token,
                    retire_epoch,
                });
            }
        }
    }

    /// Discards `frame`'s pending `speculative` host (if any), stopping its
    /// pending history navigations, releasing any out-of-process local root,
    /// or swapping an uncommitted `SwapRemoteToLocal` child back into a remote
    /// proxy in its parent process.
    fn discard_speculative(&mut self, hosts: &mut RenderProcessHosts, frame: FrameTreeNodeId) {
        let Some(spec_token) = self
            .frame_tree
            .speculative_host(frame)
            .map(|spec| spec.local_token)
        else {
            return;
        };
        for nav_id in self.frame_tree.committing_ids_for(frame, spec_token) {
            self.controller.did_stop(nav_id);
        }
        let Some(spec) = self.frame_tree.take_speculative_host(frame) else {
            return;
        };
        if spec.is_local_root() {
            if !spec.crashed {
                let spec_renderer = spec.renderer_id();
                let epoch = hosts.next_frame_lifecycle_epoch(spec_renderer);
                if self
                    .frame_tree
                    .retire_child_token_at(spec_renderer, spec.local_token, None, epoch)
                    .is_err()
                {
                    self.received_bad_message_from(
                        hosts,
                        spec_renderer,
                        BadMessageReason::CommitOfUnknownFrame,
                    );
                }
            }
            self.release_local_root_host(hosts, &spec, None, false);
        } else if !spec.crashed {
            // An uncommitted `SwapRemoteToLocal` had already replaced the
            // parent's remote proxy with `spec.local_token`; swap it back to a
            // remote proxy so the parent's `<iframe>` stays consistent with
            // `frame`'s remote `current`.
            let remote = remote_frame_token();
            let replication = self.frame_tree.replication_state(frame).unwrap_or_default();
            let spec_renderer = spec.renderer_id();
            self.frame_tree.insert_proxy(
                frame,
                spec_renderer,
                RemoteFrameProxy {
                    token: remote,
                    site_instance: Rc::clone(&spec.site_instance),
                },
            );
            let epoch = hosts.next_frame_lifecycle_epoch(spec_renderer);
            let retire_epoch = match self.frame_tree.retire_child_token_at(
                spec_renderer,
                spec.local_token,
                Some(frame),
                epoch,
            ) {
                Ok(e) => e,
                Err(_) => {
                    self.received_bad_message_from(
                        hosts,
                        spec_renderer,
                        BadMessageReason::DetachUnknownFrame,
                    );
                    return;
                }
            };
            spec.handle.send(RendererMsg::SwapLocalToRemote {
                frame: spec.local_token,
                remote,
                replication,
                retire_epoch,
            });
        }
    }

    /// Prepares the target `(SiteInstance, RendererHandle, LocalFrameToken)`
    /// for a subframe commit:
    ///
    /// - Commits in place on `current` when `current` is live and already
    ///   matches the subframe's assigned site and script engine.
    /// - Swaps `Remote -> Local` (`SwapRemoteToLocal`) in `speculative` when
    ///   the target matches `parent`'s live process while `current` is remote.
    /// - Otherwise creates/reuses a site-locked `SiteInstance`, ensures all
    ///   ancestor remote proxies exist in that process, creates a new subframe
    ///   local root in `speculative` (`CreateLocalRoot`), and locks the target
    ///   host before committing.
    #[expect(
        clippy::too_many_arguments,
        reason = "subframe process selection needs hosts, frame, navigation id, params, document, origin, and commit source"
    )]
    fn prepare_subframe_commit(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        params: &mut CommitParams,
        document: &CommittedDocument,
        origin: &CommittedOrigin,
        source: &CommitSource,
    ) -> Option<(Rc<SiteInstance>, RendererHandle, LocalFrameToken)> {
        let parent = self.frame_tree.parent(frame)?;
        let parent_host = self.frame_tree.host(parent)?.clone();
        let current_host = self.frame_tree.host(frame)?.clone();
        let isolation = self.isolation_of(frame, document, origin);
        let base_site = self
            .controller
            .kept_site(&self.frame_tree, frame, navigation_id, &document.url)
            .or_else(|| SiteInfo::of_subframe(&document.url, origin))
            .map(|site| site.isolated(isolation.clone()));
        let about_srcdoc = crate::loader::about_path(&document.url) == Some("srcdoc");
        let browsing_instance = self.browsing_instance();
        let oac = hosts.resolve_origin_agent_cluster(
            browsing_instance,
            &origin.origin,
            isolation.is_some(),
            document.origin_agent_cluster_header,
        );
        params.set_origin_agent_cluster(oac.is_origin_keyed());
        let site = match base_site {
            Some(_) if oac.isolates_process() => {
                Some(SiteInfo::for_origin(origin.origin.clone()).isolated(isolation))
            }
            Some(site) => Some(site.with_origin(None)),
            None => None,
        };
        // What its scripts are: what it declares, unless it goes where
        // another document is and so runs as that one does.
        let script_engine = inherited_script_engine(
            hosts,
            &document.url,
            site.is_some(),
            &parent_host,
            &current_host,
            source.initiator_renderer,
        )
        .unwrap_or_else(|| {
            ScriptEngineKind::of_document(
                &document.mime_type,
                &document.body,
                self.launch.launcher.has_wasm_engine(),
            )
        });
        params.set_script_engine(script_engine);

        // 1. Check whether `current_host` can commit this document in place.
        let can_stay_in_current = !current_host.crashed
            && hosts.host(&current_host.site_instance).is_some_and(|rph| {
                if rph.is_ending() || !rph.admits_script_engine(script_engine) {
                    return false;
                }
                if about_srcdoc {
                    return current_host.renderer_id() == parent_host.renderer_id();
                }
                match &site {
                    None => {
                        current_host.renderer_id() == parent_host.renderer_id()
                            || source.initiator_renderer == Some(current_host.renderer_id())
                    }
                    Some(target_site) => rph.site_info() == Some(target_site),
                }
            });
        if can_stay_in_current {
            self.discard_speculative(hosts, frame);
            self.controller.committing_site(navigation_id, site);
            if source
                .begin_renderer()
                .is_some_and(|renderer| renderer != current_host.renderer_id())
            {
                params.forget_begin_id();
            }
            if let Some(Err(locked)) = hosts
                .host_mut(&current_host.site_instance)
                .map(|host| host.set_script_engine(script_engine))
            {
                tracing::error!(
                    ?locked,
                    ?script_engine,
                    "a subframe renderer's script engine lock refuses what it was to commit"
                );
                self.received_bad_message_from(
                    hosts,
                    current_host.renderer_id(),
                    BadMessageReason::ProcessLockMismatch,
                );
                self.controller.did_stop(navigation_id);
                return None;
            }
            return Some((
                current_host.site_instance,
                current_host.handle,
                current_host.local_token,
            ));
        }

        // 2. Check whether the target belongs in `parent_host`'s process
        //    (Remote -> Local via `SwapRemoteToLocal`).
        let targets_parent = current_host.renderer_id() != parent_host.renderer_id()
            && !parent_host.crashed
            && hosts.host(&parent_host.site_instance).is_some_and(|rph| {
                if rph.is_ending() || !rph.admits_script_engine(script_engine) {
                    return false;
                }
                about_srcdoc || site.is_none() || rph.site_info() == site.as_ref()
            });
        if targets_parent {
            let parent_renderer = parent_host.renderer_id();
            // Reuse an existing uncommitted `SwapRemoteToLocal` speculative
            // child in `parent`'s process if one is already in place.
            if let Some(spec) = self.frame_tree.speculative_host(frame)
                && !spec.is_local_root()
                && !spec.crashed
                && spec.renderer_id() == parent_renderer
            {
                let target = (
                    Rc::clone(&spec.site_instance),
                    spec.handle.clone(),
                    spec.local_token,
                );
                self.controller.committing_site(navigation_id, site);
                params.forget_begin_id();
                return Some(target);
            }
            self.discard_speculative(hosts, frame);
            let old_proxy = self.frame_tree.remove_proxy(frame, parent_renderer)?;
            let epoch = hosts.next_frame_lifecycle_epoch(parent_renderer);
            let retire_epoch = match self.frame_tree.retire_remote_token_at(
                parent_renderer,
                old_proxy.token,
                Some(frame),
                epoch,
            ) {
                Ok(e) => e,
                Err(_) => {
                    self.received_bad_message_from(
                        hosts,
                        parent_renderer,
                        BadMessageReason::DetachUnknownFrame,
                    );
                    self.controller.did_stop(navigation_id);
                    return None;
                }
            };
            let devtools_frame_token = self.frame_tree.devtools_token(frame)?;
            let new_local = local_frame_token();
            let spec_host = parent_host.child(new_local);
            let sandbox = params.sandbox_flags();
            parent_host.handle.send(RendererMsg::SwapRemoteToLocal {
                remote: old_proxy.token,
                new_local,
                devtools_frame_token,
                sandbox,
                retire_epoch,
            });
            self.frame_tree
                .set_speculative_host(frame, spec_host.clone());
            self.controller.committing_site(navigation_id, site);
            params.forget_begin_id();
            return Some((spec_host.site_instance, spec_host.handle, new_local));
        }

        // 3. Cross-process subframe local root (`CreateLocalRoot` in a shared
        //    or newly launched site-locked renderer).
        self.discard_speculative(hosts, frame);
        let devtools_frame_token = self.frame_tree.devtools_token(frame)?;
        let replication = self.frame_tree.replication_state(frame).unwrap_or_default();
        let local_root = local_frame_token();
        let frame_sink_id = FrameSinkId {
            client_id: self.frame_sink_client_id,
            sink_id: self.sink_ids.get_next(),
        };
        let dsf = self.visual_properties.device_scale_factor;
        let mut spec_allocator = ParentLocalSurfaceIdAllocator::new(embed_token());
        let spec_visual_properties = match self.frame_tree.child_reported_geometry(frame) {
            Some(geometry) => {
                let (viewport_size, intersection, throttled) =
                    physical_subframe_geometry(geometry, dsf);
                let local_surface_id = if viewport_size.width > 0 && viewport_size.height > 0 {
                    spec_allocator.generate_id()
                } else {
                    spec_allocator.current()
                };
                VisualProperties {
                    viewport_size,
                    device_scale_factor: dsf,
                    local_surface_id,
                    viewport_intersection: Some(intersection),
                    throttled,
                    scrolling_disabled: geometry.scrolling_disabled,
                }
            }
            None => VisualProperties {
                viewport_size: Size::new(0, 0),
                device_scale_factor: dsf,
                local_surface_id: spec_allocator.current(),
                viewport_intersection: None,
                throttled: false,
                scrolling_disabled: false,
            },
        };
        let existing = hosts.instance_for(browsing_instance, site.as_ref(), script_engine);
        let (target_instance, parent_remote, replaces) = if let Some(existing) = existing {
            let target_renderer = hosts.host(&existing)?.id();
            self.create_opener_proxies(hosts, peers, &existing);
            let root_opener = self.opener_token_in(peers, target_renderer);
            let root_permitted =
                self.permitted_sandboxed_navigator_token_in(peers, target_renderer);
            self.create_proxies_for_site_instance(hosts, &existing, root_opener, root_permitted);
            let parent_remote = self
                .frame_tree
                .proxy(parent, target_renderer)
                .map(|proxy| proxy.token);
            let replaces = self
                .frame_tree
                .proxy(frame, target_renderer)
                .map(|proxy| proxy.token);
            let shared = hosts.share(&existing, local_root, self.tab, frame)?;
            (shared, parent_remote, replaces)
        } else {
            let process = match self.launch.process(&self.viz, &self.partition) {
                Ok(process) => process,
                Err(e) => {
                    tracing::error!("failed to launch a subframe renderer: {e}");
                    self.controller.did_stop(navigation_id);
                    return None;
                }
            };
            let instance = hosts.add(browsing_instance, process, local_root, self.tab, frame);
            let target_renderer = hosts.host(&instance)?.id();
            // The frame's script reaches what opened its tab too
            // (`top.opener`): the new renderer mirrors those trees first.
            self.create_opener_proxies(hosts, peers, &instance);
            let root_opener = self.opener_token_in(peers, target_renderer);
            let root_permitted =
                self.permitted_sandboxed_navigator_token_in(peers, target_renderer);
            self.create_proxies_for_site_instance(hosts, &instance, root_opener, root_permitted);
            let parent_remote = self
                .frame_tree
                .proxy(parent, target_renderer)
                .map(|proxy| proxy.token);
            let replaces = self
                .frame_tree
                .proxy(frame, target_renderer)
                .map(|proxy| proxy.token);
            (instance, parent_remote, replaces)
        };
        let handle = hosts.host(&target_instance)?.handle_for(local_root);
        // Register the subframe sink with Viz strictly before `CreateLocalRoot`
        // so the renderer's first `SetNeedsBeginFrame` or `SubmitCompositorFrame`
        // can never beat `RegisterFrameSinkId` and be dropped by Viz.
        self.frame_sinks.register(
            &self.viz,
            frame_sink_id,
            handle.id().child_process_id(),
            handle.frame_sink_client(),
        );
        let handle = hosts
            .host_mut(&target_instance)?
            .create_local_root(LocalRootInit {
                local_root,
                devtools_frame_token,
                page: self.page_token,
                is_main_frame: false,
                parent: parent_remote,
                replication,
                replaces,
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: false,
                frame_sink_id,
                visual_properties: spec_visual_properties,
                hidden: !self.visible,
                focused: self.focused,
                is_focused_frame: false,
            });
        if let Some(window_screen_rect) = self.window_screen_rect {
            handle.send(RendererMsg::UpdateScreenRects {
                view_screen_rect: self.view_screen_rect.unwrap_or(window_screen_rect),
                window_screen_rect,
                screen_info: self.screen_info,
            });
        }
        let spec_host = FrameHost::new_local_root(
            Rc::clone(&target_instance),
            handle.clone(),
            local_root,
            frame_sink_id,
        )
        .with_visual_properties(spec_visual_properties);
        self.frame_tree.set_speculative_host(frame, spec_host);
        self.controller.committing_site(navigation_id, site.clone());
        let target_renderer = handle.id();
        if let Some(site) = site {
            let set = hosts
                .host_mut(&target_instance)
                .map(|host| host.set_site_info(site.clone()));
            if let Some(Err(lock)) = set {
                self.lock_mismatch(
                    hosts,
                    target_renderer,
                    &Some(*lock),
                    &format!("{site:?}"),
                    "a subframe document",
                );
                self.controller.did_stop(navigation_id);
                return None;
            }
        }
        let set_engine = hosts
            .host_mut(&target_instance)
            .map(|host| host.set_script_engine(script_engine));
        if let Some(Err(locked)) = set_engine {
            tracing::error!(
                ?locked,
                ?script_engine,
                "a subframe renderer's script engine lock refuses what it was to commit"
            );
            self.received_bad_message_from(
                hosts,
                target_renderer,
                BadMessageReason::ProcessLockMismatch,
            );
            self.controller.did_stop(navigation_id);
            return None;
        }
        if let Some(name) = self
            .frame_tree
            .bounded_name(frame)
            .filter(|n| !n.is_empty())
        {
            params.set_frame_name(name.clone());
        }
        params.forget_begin_id();
        Some((target_instance, handle, local_root))
    }

    /// Completes promotion of `node`'s `speculative` host into `current`:
    /// tears down any descendants that belonged to `old_host`'s document, and
    /// either swaps `old_host` in place into a remote proxy in its parent
    /// process (`SwapLocalToRemote`) or releases the old out-of-process local
    /// root.
    fn finish_speculative_promotion(
        &mut self,
        hosts: &mut RenderProcessHosts,
        node: FrameTreeNodeId,
        old_host: FrameHost,
    ) {
        let focused_in_subtree = self
            .frame_tree
            .is_in_subtree(self.frame_tree.focused_frame(), node);
        let parent_node = self.frame_tree.parent(node);
        let parent_embedder = parent_node.and_then(|p| self.frame_tree.local_root_sink_of(p));
        let removed_children = self.frame_tree.remove_children_of(node);
        self.teardown_removed_nodes(hosts, removed_children);
        // The renderer it is of now took its proxy's place as it committed
        // (`CreateLocalRoot`'s `replaces`): the proxy is no more, with no
        // word to the renderer.
        if let Some(new_renderer) = self
            .frame_tree
            .host(node)
            .filter(|host| host.is_local_root())
            .map(FrameHost::renderer_id)
        {
            let _ = self.frame_tree.remove_proxy(node, new_renderer);
        }
        let mut revoked_parent_embed = None;
        if old_host.is_local_root() {
            // Immediately revoke old cross-process child hierarchy and sink
            // without keeping cross-origin fallback content (matching Chromium
            // `RenderWidgetHostViewChildFrame::TakeFallbackContentFrom`).
            revoked_parent_embed =
                self.release_local_root_host(hosts, &old_host, parent_embedder, false);
            // Still with frames in the tree, the renderer it left mirrors
            // it: a proxy where its local root was.
            if self.frame_tree.has_renderer(old_host.renderer_id()) {
                self.ensure_proxy(hosts, node, &old_host.site_instance, None, None);
            }
        } else if !old_host.crashed {
            let remote = remote_frame_token();
            let replication = self.frame_tree.replication_state(node).unwrap_or_default();
            let old_renderer = old_host.renderer_id();
            self.frame_tree.insert_proxy(
                node,
                old_renderer,
                RemoteFrameProxy {
                    token: remote,
                    site_instance: Rc::clone(&old_host.site_instance),
                },
            );
            let epoch = hosts.next_frame_lifecycle_epoch(old_renderer);
            match self.frame_tree.retire_child_token_at(
                old_renderer,
                old_host.local_token,
                Some(node),
                epoch,
            ) {
                Ok(retire_epoch) => {
                    old_host.handle.send(RendererMsg::SwapLocalToRemote {
                        frame: old_host.local_token,
                        remote,
                        replication,
                        retire_epoch,
                    });
                }
                Err(_) => {
                    self.received_bad_message_from(
                        hosts,
                        old_renderer,
                        BadMessageReason::DetachUnknownFrame,
                    );
                }
            }
        }
        let Some(new_host) = self.frame_tree.host(node).cloned() else {
            return;
        };
        if new_host.is_local_root() {
            if let Some(parent_node) = parent_node
                && let Some(parent_host) = self.frame_tree.host(parent_node).cloned()
                && !parent_host.crashed
                && let Some((embedder_renderer, embedder_sink)) = parent_embedder
                && let Some(surface_id) = new_host.surface_id()
                && let Some(proxy) = self.frame_tree.proxy(node, parent_host.renderer_id())
            {
                // Tell Viz the grant and the `FrameSinkHierarchy` strictly
                // before telling the parent to embed `surface_id`.
                let embed_epoch = match hosts.grant_embed(
                    embedder_renderer,
                    embedder_sink,
                    surface_id.frame_sink_id,
                    surface_id.local_surface_id.embed_token,
                ) {
                    Ok(epoch) => epoch,
                    Err(_) => {
                        self.received_bad_message_from(
                            hosts,
                            embedder_renderer,
                            BadMessageReason::FrameSink(
                                protocol::viz::InvalidFrameSinkMsg::EmbedsSurface,
                            ),
                        );
                        return;
                    }
                };
                self.frame_sinks.register_hierarchy(
                    &self.viz,
                    embedder_sink,
                    surface_id.frame_sink_id,
                );
                parent_host.handle.send(RendererMsg::SetRemoteFrameSurface {
                    remote: proxy.token,
                    surface_id: Some(surface_id),
                    embed_epoch,
                });
                self.mark_visual_state_dirty(parent_host.local_root);
            }
            if new_host.visual_properties.is_some_and(|vp| {
                !vp.throttled && vp.viewport_size.width > 0 && vp.viewport_size.height > 0
            }) {
                self.mark_visual_state_dirty(new_host.local_root);
            }
        } else {
            self.frame_tree.set_child_reported_geometry(node, None);
            if let Some((parent_renderer, parent_sink, embed_epoch)) = revoked_parent_embed
                && let Some(parent_host) = self
                    .frame_tree
                    .live_local_root_for_sink(parent_renderer, parent_sink)
            {
                parent_host
                    .handle
                    .send(RendererMsg::SetEmbedEpoch { embed_epoch });
            }
        }
        if focused_in_subtree {
            // Either `node` itself swapped to a new host or its focused
            // descendant was torn down with the outgoing document: re-sync
            // focus onto `node`'s newly promoted host and its ancestors.
            self.set_focused_frame(node, None, true);
        }
        self.advance_visual_states();
        self.advance_idle_frames();
    }

    /// `frame` commits `document`, navigation `navigation_id`'s, with
    /// `params`, in the renderer the tab has now (a new one if the one
    /// before has gone since the navigation started: Chromium's crashed
    /// frame `must_be_replaced_for_crash`), as the renderer reports it
    /// committed: of `origin` if it has one from another document, else
    /// its URL's (an error page's, opaque). Whether the renderer may read
    /// local files goes with it (`ChildProcessSecurityPolicy::
    /// GrantCommitURL`), before the renderer has it: the main frame's new
    /// document decides, its child frames going with the one before; a
    /// child frame's local one lets it too.
    ///
    /// The main frame's new document commits in another renderer if the
    /// tab's renderer's lock doesn't take its site (`SiteInfo::of_document`,
    /// or what its history entry committed as: `site_info::admits`) or
    /// its script engine (`ScriptEngineKind::of_document`,
    /// `admits_script_engine`); its site and script engine lock a renderer
    /// that has none yet. Subframes likewise isolate into per-site
    /// renderers via `speculative` hosts and remote proxies. A document or loader the lock refuses ends the
    /// renderer as for a bad message, and nothing commits.
    #[expect(
        clippy::too_many_arguments,
        reason = "committing a navigation takes hosts, frame, id, params, document, origin, and commit source"
    )]
    fn commit(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        mut params: CommitParams,
        mut document: CommittedDocument,
        origin: Option<CommittedOrigin>,
        source: CommitSource,
    ) -> Option<crate::render_process_host::LoadCompleter> {
        if self.is_crashed() {
            self.relaunch(hosts, peers);
        }
        let origin = origin.unwrap_or_else(|| document.origin());
        // Sandboxed so, its origin is a new opaque one (Chromium's
        // `GetOriginForURLLoaderFactoryBeforeResponse`): its loader, its
        // storage and its site are of none.
        let sandbox = params.sandbox_flags();
        let origin = if sandbox.contains(protocol::sandbox::SandboxFlags::ORIGIN) {
            CommittedOrigin::opaque()
        } else {
            origin
        };
        let committed_origin = origin.origin.clone();
        self.controller
            .committing_origin(navigation_id, committed_origin.clone());
        let root = self.frame_tree.root();
        if let Some(error) = &document.error_page {
            let place = if frame == root {
                error_page::Place::MainFrame {
                    scripts: !sandbox.contains(protocol::sandbox::SandboxFlags::SCRIPTS),
                }
            } else {
                error_page::Place::ChildFrame
            };
            let locale = hosts.application_locale();
            document.body = error_page::markup(error, &document.url, place, &locale).into();
        }
        if let Some(loaded) = document.loaded.as_mut() {
            let no_referrer = frame != root
                && document.request_referrer_policy
                    == protocol::network::ReferrerPolicy::NoReferrer;
            loaded.redirects = document
                .redirects
                .summarize_for(&committed_origin, no_referrer);
        }
        // A child frame's document has its top-level document's opener
        // policy if of its origin, else none, whatever it inherits
        // (Chromium's "Set embedded documents' cross-origin-opener-policy
        // from their top level"): what an `about:blank` it navigates a
        // window to inherits.
        if frame != root {
            document.policy_container.opener_policy =
                if self.frame_tree.origin(root) == Some(&origin.origin) {
                    self.frame_tree.opener_policy(root)
                } else {
                    CrossOriginOpenerPolicy::UnsafeNone
                };
        }
        // W3C Secure Contexts: a document is a secure context iff it is not an
        // error page, its own URL (not its sandboxed opaque origin) is
        // potentially trustworthy — or, for local schemes (`about:`, `blob:`,
        // `data:`), its inherited creator/parent policy container is — and its
        // parent frame (hence every ancestor up to the top-level frame) is also
        // a secure context.
        let parsed_doc_url = url::Url::parse(&document.url).ok();
        let doc_is_local = is_local_scheme(&document.url);
        let own_or_inherited = if doc_is_local {
            document.policy_container.is_web_secure_context
        } else {
            parsed_doc_url
                .as_ref()
                .is_some_and(site::is_potentially_trustworthy_url)
        };
        let parent_pc = self
            .frame_tree
            .parent(frame)
            .map(|parent| self.frame_tree.policy_container(parent));
        let parent_secure = parent_pc
            .as_ref()
            .is_none_or(|parent| parent.is_web_secure_context);
        document.policy_container.is_web_secure_context =
            document.error_page.is_none() && own_or_inherited && parent_secure;
        // Mixed Content Level 2 §3.1 (Chromium's `DoesOriginSchemeRestrictMixedContent`):
        // `prohibits_mixed_security_contexts` is OR'd across ancestors (unlike
        // `is_web_secure_context`, which is AND), and only cryptographic schemes
        // (`https:` / `wss:`) initiate it (excluding `http://localhost`, loopback,
        // and top-level `file:` documents).
        let parent_prohibits_mixed = parent_pc
            .as_ref()
            .is_some_and(|parent| parent.prohibits_mixed_security_contexts);
        let own_or_inherited_prohibits_mixed = if document.error_page.is_some() {
            false
        } else if doc_is_local {
            document.policy_container.prohibits_mixed_security_contexts
        } else {
            parsed_doc_url
                .as_ref()
                .is_some_and(site::mixed_content::prohibits_mixed_security_contexts_for_url)
        };
        document.policy_container.prohibits_mixed_security_contexts =
            own_or_inherited_prohibits_mixed || parent_prohibits_mixed;
        // Mixed Content §5 / Upgrade Insecure Requests §3.1: child frames
        // (including cross-origin OOPIFs) inherit their parent's
        // `insecure_requests_policy` and union it with local-scheme inheritance
        // and their own enforced CSP directives.
        let parent_insecure_policy = parent_pc.as_ref().map_or(
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            |parent| parent.insecure_requests_policy,
        );
        let own_insecure_policy = if document.error_page.is_some() {
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
        } else {
            site::csp::insecure_requests_policy_of(
                &document.policy_container.content_security_policies,
            )
        };
        document.policy_container.insecure_requests_policy = if document.error_page.is_some() {
            parent_insecure_policy
        } else {
            let inherited_insecure_policy = if doc_is_local {
                document.policy_container.insecure_requests_policy
            } else {
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
            };
            parent_insecure_policy | inherited_insecure_policy | own_insecure_policy
        };
        // W3C Upgrade Insecure Requests §3.1: inherit parent's
        // `upgrade_insecure_navigations_set` across frames (including
        // cross-origin OOPIFs) and local schemes, and add this document's own
        // normalized `(host, port)` from its URL when its own enforced CSP sets
        // `upgrade-insecure-requests` (using URL so sandboxed iframes work).
        let parent_nav_set = parent_pc
            .as_ref()
            .map_or(&[][..], |parent| &parent.upgrade_insecure_navigations_set);
        let inherited_nav_set = if document.error_page.is_none() && doc_is_local {
            &document.policy_container.upgrade_insecure_navigations_set[..]
        } else {
            &[][..]
        };
        let own_nav_host =
            if document.error_page.is_none() && own_insecure_policy.upgrades_insecure_requests() {
                parsed_doc_url
                    .as_ref()
                    .and_then(site::mixed_content::UpgradeInsecureNavigationHost::from_url)
            } else {
                None
            };
        document.policy_container.upgrade_insecure_navigations_set =
            site::mixed_content::merge_upgrade_insecure_navigations(
                parent_nav_set,
                inherited_nav_set.iter().cloned().chain(own_nav_host),
            );
        // A document of a local scheme (but `about:srcdoc`, its parent's
        // again) keeps its policy container in its history item, for a
        // traversal to it.
        let kept = is_local_scheme(&document.url)
            && document.error_page.is_none()
            && crate::loader::about_path(&document.url) != Some("srcdoc");
        self.controller.committing_policy_container(
            navigation_id,
            kept.then(|| document.policy_container.clone()),
        );
        self.controller.committing_referrer(
            navigation_id,
            (document.error_page.is_none() && !document.referrer.is_empty())
                .then(|| document.referrer.clone()),
            if document.error_page.is_some() {
                protocol::network::ReferrerPolicy::Default
            } else {
                document.request_referrer_policy
            },
        );
        self.controller.committing_post_data(
            navigation_id,
            document.error_page.is_none() && document.is_post,
            if document.error_page.is_some() {
                None
            } else {
                document.post_data.clone()
            },
            if document.error_page.is_some() {
                None
            } else {
                document.post_initiator.clone()
            },
        );
        params.set_user_activated(self.carries_user_activation(frame, &params, &document.url));
        let (target_site, target_handle, local_frame) = if frame == self.frame_tree.root() {
            if !self.prepare_main_frame_commit(
                hosts,
                peers,
                navigation_id,
                &mut params,
                &document,
                &origin,
            ) {
                return None;
            }
            let root = self.frame_tree.root_host();
            (
                Rc::clone(&root.site_instance),
                root.handle.clone(),
                root.local_token,
            )
        } else {
            self.prepare_subframe_commit(
                hosts,
                peers,
                frame,
                navigation_id,
                &mut params,
                &document,
                &origin,
                &source,
            )?
        };
        if frame == self.frame_tree.root()
            && let Some(name) = self.frame_tree.bounded_name(frame)
        {
            params.set_frame_name(name.clone());
        }
        // Before its script can ask for any. A page takes itself to another as often as it
        // likes, and so does whoever has its renderer say that the user acted.
        if frame == self.frame_tree.root() && params.browser_initiated() {
            let site = webgl_blocks::site_of(&document.url);
            hosts.webgl_blocks().user_went_to(&site);
        }
        let local = origin.local;
        if frame == self.frame_tree.root() {
            target_handle.set_file_access(local);
        } else if local {
            target_handle.set_file_access(true);
        }
        // Its loader's params, by the frames it is in now (before its own
        // commit, which the renderer hasn't reported): its policy container
        // is its own, not the one before's.
        let mut loader_params = self.frame_tree.loader_params(frame, &origin.origin);
        loader_params.isolation = self.isolation_of(frame, &document, &origin);
        // A child frame's keepalive requests are counted under its top-level
        // document's, as it is now (the main frame's commit makes a new one).
        // Top-level embedded credentials propagate only to same-origin frames.
        if frame == self.frame_tree.root() {
            loader_params.top_level_credentials = document.embedded_credentials.clone();
        } else if let Some(top) = self
            .frame_tree
            .current_loader(self.frame_tree.root())
            .and_then(|(renderer, loader)| hosts.host_by_id(renderer)?.loader_params(loader))
        {
            loader_params.top_frame = top.top_frame;
            if let Some(creds) = top.top_level_credentials
                && origin.origin == creds.origin
            {
                loader_params.top_level_credentials = Some(creds);
            }
        }
        // Browser-authoritative Permissions Policy for this document (W3C §7.3,
        // Chromium's `RenderFrameHostImpl::CommitNavigation`): computed from
        // its parent's committed policy, its snapshotted `<iframe allow>`
        // container policy, its own HTTP `Permissions-Policy` header, and its
        // final committed origin (including sandboxed opaque origins).
        let header_policy = document
            .permissions_policy_header
            .as_deref()
            .map_or_else(Vec::new, |raw| {
                site::permissions_policy::parse_header_value(raw, &origin.origin)
            });
        let parent_policy = self
            .frame_tree
            .parent(frame)
            .and_then(|parent| self.frame_tree.permissions_policy(parent));
        let permissions_policy = site::PermissionsPolicy::create_from_parent(
            parent_policy,
            params.container_policy(),
            header_policy,
            origin.origin.clone(),
        );
        // Its realm's cross-origin isolated capability: of an isolated
        // group, and allowed `cross-origin-isolated` by its Permissions Policy
        // (Chromium's `LocalDOMWindow::CrossOriginIsolatedCapability`).
        params.set_cross_origin_isolated(
            loader_params.isolation.is_some()
                && permissions_policy
                    .is_feature_enabled(site::PermissionsPolicyFeature::CrossOriginIsolated),
        );
        params.set_permissions_policy(
            protocol::permissions_policy::WirePermissionsPolicy::from_site(&permissions_policy),
        );
        params.set_is_secure_context(document.policy_container.is_web_secure_context);
        loader_params.policy_container = document.policy_container.clone();
        loader_params.permissions_policy = Arc::new(permissions_policy.clone());
        let commit_has_storage_access = frame != self.frame_tree.root()
            && origin.origin.is_tuple()
            && document.policy_container.is_web_secure_context
            && !sandbox.contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)
            && (document.activate_storage_access_load
                || document.storage_access_inherit_origin.as_ref() == Some(&origin.origin))
            && self
                .frame_tree
                .origin(self.frame_tree.root())
                .map(Site::of)
                .is_some_and(|top_site| {
                    let frame_site = Site::of(&origin.origin);
                    !top_site.is_opaque()
                        && (frame_site == top_site
                            || self
                                .partition
                                .content_settings()
                                .is_storage_access_allowed(&frame_site, &top_site))
                });
        loader_params.trusted.has_storage_access = commit_has_storage_access;
        let reporting_source = if !document.reporting_endpoints.is_empty()
            && let Ok(parsed_url) = url::Url::parse(&document.url)
        {
            let network = self.partition.network();
            let source_id = network.allocate_reporting_source();
            network.register_reporting_source(net::ReportingSourceRegistration {
                source_id,
                storage_key: loader_params.storage_key.clone(),
                origin: loader_params.origin.clone(),
                url: parsed_url,
                trusted: loader_params.trusted.clone(),
                endpoints: document.reporting_endpoints.clone(),
            });
            Some(source_id)
        } else {
            None
        };
        loader_params.reporting_source = reporting_source;
        loader_params.document_url =
            crate::render_process_host::strip_url_for_reporting_str(&document.url);
        loader_params.reporting_target = Some((
            Some(target_handle.local_root()),
            protocol::reporting::ReportTarget::Frame(local_frame),
        ));
        let requested_label = crate::frame_tree::serialize_origin(&loader_params.origin);
        let loader = match hosts
            .host(&target_site)
            .map(|host| host.register_loader(loader_params))
        {
            Some(Ok(loader)) => loader,
            _ => {
                if let Some(source_id) = reporting_source {
                    self.partition.network().destroy_reporting_source(source_id);
                }
                let lock = hosts
                    .host(&target_site)
                    .and_then(RenderProcessHost::site_info)
                    .cloned();
                self.lock_mismatch(
                    hosts,
                    target_handle.id(),
                    &lock,
                    &requested_label,
                    "a loader",
                );
                self.controller.did_stop(navigation_id);
                return None;
            }
        };
        self.frame_tree.committing_on(
            frame,
            local_frame,
            navigation_id,
            &document.url,
            origin,
            sandbox,
            document.policy_container.clone(),
        );
        self.frame_tree.set_committing_loader(
            frame,
            local_frame,
            navigation_id,
            target_handle.id(),
            loader,
            reporting_source,
        );
        self.frame_tree.set_committing_storage_access(
            frame,
            local_frame,
            navigation_id,
            commit_has_storage_access,
        );
        self.frame_tree.set_committing_permissions_policy(
            frame,
            local_frame,
            navigation_id,
            permissions_policy,
        );
        self.frame_tree.set_committing_user_activated(
            frame,
            local_frame,
            navigation_id,
            params.user_activated(),
        );
        let browser_request_id = target_handle.next_request_id();
        self.frame_tree.set_committing_request(
            frame,
            local_frame,
            navigation_id,
            (target_handle.id(), browser_request_id),
            source.begin,
        );
        let before = self.frame_tree.take_any_document_load(frame);
        let place = self.controller.commit_place(navigation_id);
        let heard = self
            .entries_heard
            .get(&target_handle.id())
            .copied()
            .unwrap_or(0);
        params.set_history_place(place, heard);
        let history_blobs = params.apply_saved_history_for_origin(&committed_origin);
        // What its error page commits with if the channel refuses it: a
        // document whose body's pipe has no ring (the renderer's rings at
        // their limit) fails as a load whose body's pipe couldn't be made
        // does (Chromium's `URLLoader`, `ERR_INSUFFICIENT_RESOURCES`). An
        // error page's own refusal is its navigation's failure.
        let error_page = document.error_page.is_none().then(|| {
            (
                params.for_error_page(),
                document.url.clone(),
                source.initiator_renderer,
            )
        });
        let sent = self.partition.export_blobs_and_send(
            target_handle.id().0,
            history_blobs.as_ref(),
            |wire| {
                params.set_history_blobs_wire(wire);
                target_handle.commit_navigation(
                    local_frame,
                    params,
                    navigation_id,
                    browser_request_id,
                    document,
                    loader,
                )
            },
        );
        // The document before is no more: its body stops, and the renderer
        // hears it was aborted after the commit that takes its place (it
        // would commit what it has of it, else).
        drop(before);
        match (sent, error_page) {
            (Some(Ok(completer)), _) => Some(completer),
            (Some(Err(SendError::Refused)), Some((params, url, initiator_renderer))) => {
                self.commit_refused_by_channel(
                    hosts,
                    peers,
                    (target_handle.id(), browser_request_id),
                    params,
                    url,
                    initiator_renderer,
                );
                None
            }
            // Not sent: the renderer is gone (its blobs weren't exported
            // to it), or the channel refused an error page. It fails as
            // one the renderer let go of does.
            (Some(Err(_)) | None, _) => {
                self.commit_failed(hosts, target_handle.id(), browser_request_id);
                None
            }
        }
    }

    /// The commit that was to be `request` (a renderer's, by its number)
    /// the channel refused: it is taken back, as one that failed is, and
    /// its error page (`params`, for `url`) commits in its place, wherever
    /// that commits. The navigation goes on to it; its load is over.
    fn commit_refused_by_channel(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        (renderer, id): (RendererId, u64),
        params: CommitParams,
        url: String,
        initiator_renderer: Option<RendererId>,
    ) {
        let Some(failed) = self.frame_tree.take_failed_commit(renderer, id) else {
            return;
        };
        drop(
            self.frame_tree
                .take_document_load(failed.frame, failed.navigation_id),
        );
        // A speculative host made for it goes: the error page's commit
        // finds its own, as a failed load's does.
        if self
            .frame_tree
            .speculative_host(failed.frame)
            .is_some_and(|spec| spec.local_token == failed.local_token)
        {
            self.discard_speculative(hosts, failed.frame);
        }
        let error = NetError::new(
            NetErrorCode::InsufficientResources,
            format!("{url}: no shared memory for its body"),
        );
        tracing::warn!(
            url,
            code = error.code.name(),
            "a navigation's commit was refused"
        );
        let document = CommittedDocument::error_page(url, error);
        let source = CommitSource {
            begin: failed.begin,
            initiator_renderer,
        };
        self.commit(
            hosts,
            peers,
            failed.frame,
            failed.navigation_id,
            params,
            document,
            None,
            source,
        );
    }

    /// The commit that is `renderer`'s request `id` won't be answered (the
    /// renderer let it go, or it wasn't sent): its navigation is over, as
    /// one discarded before it commits is. A speculative host it was to
    /// commit in is discarded (`discard_speculative`, as when a navigation
    /// replaces it); in the frame's current host the entry goes and the
    /// navigation stops. The renderer that asked for it is told it was
    /// dropped. A failure of a commit that went another way since (it
    /// committed, or was discarded) is nothing.
    fn commit_failed(&mut self, hosts: &mut RenderProcessHosts, renderer: RendererId, id: u64) {
        let Some(failed) = self.frame_tree.take_failed_commit(renderer, id) else {
            return;
        };
        tracing::debug!(
            navigation_id = failed.navigation_id,
            "a navigation's commit failed"
        );
        drop(
            self.frame_tree
                .take_document_load(failed.frame, failed.navigation_id),
        );
        let speculative = self
            .frame_tree
            .speculative_host(failed.frame)
            .is_some_and(|spec| spec.local_token == failed.local_token);
        self.controller.did_stop(failed.navigation_id);
        if speculative {
            self.discard_speculative(hosts, failed.frame);
        }
        if let Some(begin) = failed.begin {
            begin.dropped();
        }
    }

    /// The renderer locked to `lock` was to be given `what` of `requested`'s
    /// site, which its lock doesn't let it have (Chromium's
    /// `CanAccessDataForOrigin` failing, its crash keys
    /// `expected_process_lock` and `requested_origin` told): the browser's
    /// own mistake, or what a renderer's message made it work out. Nothing
    /// is given, and the renderer ends as for a bad message: the error
    /// shows, and no site's data goes where it mustn't.
    fn lock_mismatch(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        lock: &Option<SiteInfo>,
        requested: &str,
        what: &str,
    ) {
        tracing::error!(
            ?lock,
            requested,
            what,
            "a renderer's lock refuses what it was to be given"
        );
        self.received_bad_message_from(hosts, renderer, BadMessageReason::ProcessLockMismatch);
    }

    /// One of a navigation's events (its redirect, response, body's data or
    /// end), on the UI thread, to the method that takes it; any other is no
    /// navigation's, and is left.
    pub fn on_navigation_event_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        event: ContentsEvent,
    ) {
        self.handle_navigation_event(hosts, peers, event);
        self.sync_javascript_dialog(hosts, peers);
        self.sync_remote_frame_loading();
        self.sync_remote_main_frame_state(hosts);
    }

    fn handle_navigation_event(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        event: ContentsEvent,
    ) {
        match event {
            ContentsEvent::NavigationRedirected {
                frame,
                navigation_id,
                redirect,
                ..
            } => self.on_navigation_redirected(hosts, frame, navigation_id, &redirect),
            ContentsEvent::MemoryDumped {
                frame,
                navigation_id,
                processes,
            } => self.on_memory_dumped(hosts, peers, frame, navigation_id, processes.as_deref()),
            ContentsEvent::ExternalProtocolLookedUp { id, application } => {
                self.on_external_protocol_looked_up(hosts, id, application);
            }
            ContentsEvent::NavigationResponseStarted {
                frame,
                navigation_id,
                head,
                body,
                ..
            } => self.on_navigation_response_started_with(
                hosts,
                peers,
                frame,
                navigation_id,
                head,
                body,
            ),
            ContentsEvent::NavigationBodyReadable {
                frame,
                navigation_id,
            } => self.on_navigation_body_readable_with(hosts, peers, frame, navigation_id),
            ContentsEvent::NavigationCompleted {
                frame,
                navigation_id,
                status,
                ..
            } => self.on_navigation_completed_with(hosts, peers, frame, navigation_id, status),
            ContentsEvent::SharedWorkerScriptFetched {
                worker,
                result,
                body_pipe,
            } => {
                hosts.on_shared_worker_script_fetched(worker, *result, body_pipe);
            }
            ContentsEvent::SharedWorkerScriptEnded { worker, status } => {
                hosts.on_shared_worker_script_ended(worker, status);
            }
            ContentsEvent::SharedWorkerScriptViolations { worker, violations } => {
                hosts.on_shared_worker_script_violations(worker, &violations);
            }
            ContentsEvent::FirstFrame(sink) => self.first_frame(sink),
            ContentsEvent::FrameTokenChanged(sink, token, local_surface_id) => {
                self.on_frame_token_changed(sink, token, local_surface_id);
            }
            ContentsEvent::HitTestRegions(regions) => self.set_hit_test_regions(regions),
            ContentsEvent::VisualStateReady { .. }
            | ContentsEvent::VisualStateFailed { .. }
            | ContentsEvent::TestReportDelivered { .. }
            | ContentsEvent::InputEventAck { .. }
            | ContentsEvent::IdleFrameReady { .. }
            | ContentsEvent::IdleFrameFailed
            | ContentsEvent::TakeFocus { .. }
            | ContentsEvent::ReadClipboard { .. }
            | ContentsEvent::WriteClipboard { .. }
            | ContentsEvent::WriteClipboardText { .. }
            | ContentsEvent::ReadClipboardText(_)
            | ContentsEvent::ClipboardReadDismissed
            | ContentsEvent::TextInputStateChanged(_)
            | ContentsEvent::FullscreenChanged(_)
            | ContentsEvent::StorageAccessPrompt { .. }
            | ContentsEvent::StorageAccessPromptDismissed
            | ContentsEvent::JavaScriptDialogChanged
            | ContentsEvent::ExternalProtocolStateChanged
            | ContentsEvent::LeftEmpty
            | ContentsEvent::Renderer { .. }
            | ContentsEvent::BadMessage { .. }
            | ContentsEvent::NavigationStarted(_)
            | ContentsEvent::NavigationRefused { .. }
            | ContentsEvent::NavigationAborted { .. }
            | ContentsEvent::CspViolation { .. }
            | ContentsEvent::AsksForWebGl { .. }
            | ContentsEvent::Gpu(_) => {}
        }
    }

    /// Viz has the first frame of frame sink `sink`: if it is the tab's
    /// renderer's, what showed in its place goes.
    fn first_frame(&mut self, sink: FrameSinkId) {
        if sink != self.main_frame_sink_id() {
            return;
        }
        self.sink_drawn = true;
        self.forget_fallback();
    }

    /// Viz forgets the sink shown in the tab's renderer's place, if one is.
    fn forget_fallback(&mut self) {
        if let Some((fallback, _)) = self.fallback_sink.take() {
            self.frame_sinks
                .invalidate(&self.viz, fallback.frame_sink_id);
        }
    }

    /// Navigation `navigation_id` of `frame` reached a redirect
    /// (`NavigationRequest::OnRequestRedirected`, on the UI thread): it
    /// goes on, unless another navigation has replaced it (its load was
    /// cancelled then), or its frame went.
    pub fn on_navigation_redirected(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        redirect: &RedirectInfo,
    ) {
        let Some(initial_url) = self
            .frame_tree
            .navigation_mut(frame, navigation_id)
            .map(|navigation| navigation.url.clone())
        else {
            return;
        };
        // A child frame's redirect its parent's embedder policy refuses
        // (Chromium's `EnforceCOEP` as it redirects).
        let embedder_refusal = self.check_child_navigation_corp(
            frame,
            &initial_url,
            &redirect.response.url,
            &redirect.response.headers,
        );
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        navigation.redirects.push(redirect);
        navigation.current_url_credentials =
            crate::render_process_host::EmbeddedCredentials::from_url_str(&redirect.new_url);
        if navigation.is_post && !redirect.new_method.eq_ignore_ascii_case("POST") {
            navigation.is_post = false;
            navigation.post_data = None;
            navigation.post_initiator = None;
        }
        if let Some(next_policy) = net::referrer::parse_header(&redirect.response.headers) {
            navigation.request_referrer_policy = next_policy;
        }
        // Any cross-origin redirect cancels same-origin Storage Access
        // inheritance permanently for this navigation.
        if let Some(expected_origin) = &navigation.storage_access_inherit_origin
            && url::Url::parse(&redirect.new_url)
                .ok()
                .is_none_or(|next_url| next_url.origin() != *expected_origin)
        {
            navigation.storage_access_inherit_origin = None;
        }
        // Each step of a top-level navigation's redirects is compared with
        // the one before (Chromium's `EnforceCOOP` as it redirects); a
        // sandboxed popup is refused a redirect with a policy as it is the
        // document (`SanitizeResponse` as it redirects).
        let mut refused = false;
        let mut coop_reports = Vec::new();
        if let Some(status) = navigation.opener_policy.as_mut() {
            let (full_policy, origin) = cross_origin_opener_policy::of_response_full(
                &redirect.response.url,
                &redirect.response.headers,
            );
            let policy = full_policy.value;
            let destination = Self::coop_response_destination(
                &redirect.response.url,
                &origin,
                &redirect.response.headers,
                &full_policy,
            );
            coop_reports = status.on_response(cross_origin_opener_policy::CoopStepInput {
                policy: full_policy,
                origin,
                url: crate::render_process_host::strip_url_for_reporting_str(
                    &redirect.response.url,
                ),
                referrer: redirect
                    .response
                    .effective_referrer
                    .clone()
                    .unwrap_or_default(),
                destination,
            });
            refused = cross_origin_opener_policy::refuses_sandboxed(
                navigation.commit_params.sandbox_flags(),
                policy,
            );
            if refused {
                status.force_swap();
            }
        }
        let error = match (refused, embedder_refusal) {
            (false, None) => {
                // Then its parent's `frame-src` and its form's
                // `form-action`, of where it goes now (Chromium's
                // `CheckContentSecurityPolicy` as it redirects).
                let checks = std::mem::take(&mut navigation.csp);
                let asked = navigation.url.clone();
                self.dispatch_coop_reports(coop_reports);
                let pre_upgrade_url = redirect
                    .insecure_scheme_was_upgraded
                    .then(|| {
                        url::Url::parse(&redirect.new_url)
                            .ok()
                            .and_then(|u| site::mixed_content::downgrade_https_url_to_http(&u))
                            .map(String::from)
                    })
                    .flatten();
                let outcome = self.check_navigation_csp(
                    hosts,
                    &checks,
                    &redirect.new_url,
                    &asked,
                    pre_upgrade_url.as_deref(),
                    true,
                );
                let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
                    return;
                };
                navigation.csp = checks;
                match outcome {
                    NavigationCspOutcome::Allowed => {
                        if let Some(external) =
                            external_protocol_handler::external_url(&redirect.new_url)
                        {
                            return self.hand_over_redirect(
                                hosts,
                                frame,
                                navigation_id,
                                redirect,
                                &external,
                            );
                        }
                        let mixed_form = navigation.mixed_form.clone();
                        if self.check_subframe_mixed_content(
                            hosts,
                            frame,
                            &redirect.new_url,
                            &asked,
                            true,
                        ) {
                            let error = NetError::new(
                                NetErrorCode::BlockedByMixedContent,
                                format!("{}: mixed content", redirect.new_url),
                            );
                            return self.fail_at_redirect(frame, navigation_id, redirect, error);
                        }
                        if let Some(mixed_form) = &mixed_form {
                            self.warn_if_mixed_form(hosts, mixed_form, &redirect.new_url);
                        }
                        if let Some(navigation) =
                            self.frame_tree.navigation_mut(frame, navigation_id)
                        {
                            navigation.current_url = redirect.new_url.clone();
                            navigation.load.follow_redirect();
                        }
                        return;
                    }
                    NavigationCspOutcome::FormRefused => {
                        return self.abort_navigation(frame, navigation_id);
                    }
                    NavigationCspOutcome::FrameRefused => {
                        let error = NetError::new(
                            NetErrorCode::BlockedByCsp,
                            format!(
                                "{}: its parent's Content Security Policy refuses it",
                                redirect.new_url
                            ),
                        );
                        return self.fail_at_redirect(frame, navigation_id, redirect, error);
                    }
                }
            }
            (true, _) => NetError::blocked_by_response(
                BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage,
                format!(
                    "{}: a sandboxed popup may not navigate through a redirect with a Cross-Origin-Opener-Policy",
                    redirect.response.url
                ),
            ),
            (false, Some(reason)) => NetError::blocked_by_response(
                reason,
                format!(
                    "{}: its parent's Cross-Origin-Embedder-Policy refuses it",
                    redirect.response.url
                ),
            ),
        };
        self.dispatch_coop_reports(coop_reports);
        // It stops at the redirect and fails: its error page commits as a
        // failed load's does, after its cancellation window.
        tracing::warn!(url = %redirect.response.url, %error.detail, "a redirect refused");
        let devtools_frame = self
            .frame_tree
            .devtools_token(frame)
            .unwrap_or_else(|| self.frame_tree.root_devtools_token());
        self.post(ContentsEvent::NavigationRefused {
            frame: devtools_frame,
            navigation_id,
            error: error.clone(),
        });
        self.fail_at_redirect(frame, navigation_id, redirect, error);
    }

    /// Navigation `navigation_id` of `frame` stops at `redirect`, to `url`,
    /// which another program opens, if the server that sent it may have it do
    /// so ([`Self::launch_url`]): how a sign-in in the browser goes back to
    /// the program that started it. The frame keeps the document it has.
    fn hand_over_redirect(
        &mut self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        redirect: &RedirectInfo,
        url: &url::Url,
    ) {
        let Some(navigation) = self.frame_tree.navigation(frame) else {
            return;
        };
        let has_user_activation = navigation.user_gesture;
        let initiator =
            ExternalProtocolInitiator::redirect(&redirect.response.url, navigation.reporter);
        if let Some(devtools_frame) = self.frame_tree.devtools_token(frame) {
            self.post(ContentsEvent::NavigationRefused {
                frame: devtools_frame,
                navigation_id,
                error: NetError::new(NetErrorCode::Aborted, url.scheme()),
            });
        }
        self.abort_navigation(frame, navigation_id);
        let sandbox = self.frame_tree.pending_sandbox(frame);
        self.launch_url(hosts, url, initiator, sandbox, has_user_activation);
    }

    /// Navigation `navigation_id` of `frame` stops at `redirect` and fails
    /// with `error`: its error page commits as a failed load's does, after
    /// its cancellation window.
    fn fail_at_redirect(
        &self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        redirect: &RedirectInfo,
        error: NetError,
    ) {
        tracing::warn!(url = %redirect.response.url, %error.detail, "a redirect refused");
        let devtools_frame = self
            .frame_tree
            .devtools_token(frame)
            .unwrap_or_else(|| self.frame_tree.root_devtools_token());
        self.post(ContentsEvent::NavigationCompleted {
            frame,
            devtools_frame,
            navigation_id,
            status: CompletionStatus {
                error: Some(error),
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: TimeTicks::now(),
            },
        });
    }

    /// Navigation `navigation_id` of `frame` has its response's head
    /// (`NavigationRequest::OnResponseStarted`, on the UI thread): it
    /// commits once it has the body's first bytes, or all of a shorter
    /// one, unless another navigation has replaced it (its load was
    /// cancelled then), or its frame went.
    pub fn on_navigation_response_started_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        head: ResponseHead,
        mut body: ipc::data_pipe::Consumer,
    ) {
        // HTML §7.4.2.2 / Chromium `NavigationRequest::OnResponseStarted`:
        // HTTP 204 (No Content) and 205 (Reset Content) abort navigation
        // without committing, preserving the current document and history.
        if matches!(head.status, 204 | 205) {
            drop(body);
            // Such a response has no body: it is over with its head.
            let status = CompletionStatus {
                error: None,
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: TimeTicks::now(),
            };
            let parent_timing = self
                .frame_tree
                .navigation(frame)
                .filter(|navigation| navigation.id == navigation_id && navigation.parent_asked)
                .and_then(|navigation| {
                    let begin = navigation.begin.as_ref()?;
                    self.parent_timing(frame, begin.id, &navigation.redirects, &head)
                });
            self.tell_parent(frame, parent_timing, &status);
            return self.abort_navigation(frame, navigation_id);
        }
        let post = self.poster();
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        body.watch(move || {
            post(ContentsEvent::NavigationBodyReadable {
                frame,
                navigation_id,
            });
        });
        navigation.response = Some(NavigationResponse {
            head,
            body,
            start: Vec::new(),
            start_length: 0,
            done: false,
        });
        self.read_body_start(hosts, peers, frame, navigation_id);
    }

    /// What the parent of `frame`, whose renderer asked as `begin_id` for the
    /// navigation that `redirects` led to `head`, may know of how it went.
    fn parent_timing(
        &self,
        frame: FrameTreeNodeId,
        begin_id: u64,
        redirects: &RedirectChain,
        head: &ResponseHead,
    ) -> Option<ParentTiming> {
        let origin = self.frame_tree.origin(self.frame_tree.parent(frame)?)?;
        let timing = redirects.timing_for_parent(head, origin)?;
        Some(ParentTiming::new(begin_id, timing))
    }

    /// The load of `frame`'s document ended as `status`: its parent's hears how
    /// it went, as far as `timing` says it may (Chromium's
    /// `RenderFrameHostImpl::ForwardResourceTimingToParent`).
    fn tell_parent(
        &self,
        frame: FrameTreeNodeId,
        timing: Option<ParentTiming>,
        status: &CompletionStatus,
    ) {
        if let Some(timing) = timing
            && let Some(parent) = self.frame_tree.parent(frame)
            && let Some(host) = self.frame_tree.host(parent)
            && let Some(message) = timing.ended(host.local_token, status)
        {
            host.handle.send(message);
        }
    }

    /// Navigation `navigation_id` of `frame` stops, no document committing
    /// and its frame keeping the one it has (Chromium's `ERR_ABORTED`): its
    /// load cancelled, if still on its way.
    fn abort_navigation(&mut self, frame: FrameTreeNodeId, navigation_id: u64) {
        let Some(navigation) = self.frame_tree.take_navigation(frame, navigation_id) else {
            return;
        };
        self.controller.did_stop(navigation_id);
        if let Some(begin) = navigation.begin {
            begin.dropped();
        }
        self.sync_remote_frame_loading();
        if let Some(devtools_frame) = self.frame_tree.devtools_token(frame) {
            self.post(ContentsEvent::NavigationAborted {
                frame,
                devtools_frame,
                navigation_id,
            });
        }
    }

    /// More of the body of navigation `navigation_id` of `frame` may be
    /// read: it commits if it has its start now.
    pub fn on_navigation_body_readable_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) {
        self.read_body_start(hosts, peers, frame, navigation_id);
    }

    /// Reads the start of the body of navigation `navigation_id` of
    /// `frame`, if it is still on its way, and commits it once it is in.
    fn read_body_start(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) {
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        let Some(response) = &mut navigation.response else {
            return;
        };
        while !response.done && response.start_length < BODY_START_LENGTH {
            match response
                .body
                .read(BODY_START_LENGTH.saturating_sub(response.start_length))
            {
                ipc::data_pipe::Read::Data(data) => {
                    response.start_length = response.start_length.saturating_add(data.len());
                    response.start.push(data);
                }
                ipc::data_pipe::Read::Empty => return,
                ipc::data_pipe::Read::Done => response.done = true,
            }
        }
        self.commit_response(hosts, peers, frame, navigation_id);
    }

    /// The load of navigation `navigation_id` of `frame` ended: without a
    /// response, it failed (`NavigationRequest::OnRequestFailed`), and its
    /// error page commits; with one before it committed, it commits with
    /// what came; after, the renderer hears how it ended. Unless another
    /// navigation has replaced it, another document has committed in the
    /// frame since, or its frame went.
    pub fn on_navigation_completed_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        status: CompletionStatus,
    ) {
        if let Some(mut load) = self.frame_tree.take_document_load(frame, navigation_id) {
            // First: its document's `load`, and so its iframe's, waits for the
            // other.
            self.tell_parent(frame, load.take_parent_timing(), &status);
            load.complete(status);
            return;
        }
        let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) else {
            return;
        };
        if navigation.response.is_some() {
            // The body is all in its pipe by now: read the rest of its
            // start.
            navigation.end = Some(status);
            self.read_body_start(hosts, peers, frame, navigation_id);
            return;
        }
        if self.holds_commit(frame, navigation_id) {
            if let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) {
                navigation.end = Some(status);
                navigation.held = Some(HeldCommit::Failed);
            }
            return;
        }
        let Some(mut navigation) = self.frame_tree.take_navigation(frame, navigation_id) else {
            return;
        };
        // Its error page is compared as a response, after its redirects.
        if let Some(status) = navigation.opener_policy.as_mut() {
            status.error_page();
            navigation
                .commit_params
                .set_opener_policy_swap(status.requires_swap());
        }
        let error = status.error.unwrap_or_else(|| {
            NetError::new(NetErrorCode::Failed, "the load ended without a response")
        });
        tracing::warn!(url = %navigation.current_url, code = error.code.name(), detail = %error.detail, "navigation failed");
        let document = CommittedDocument::error_page(navigation.current_url.clone(), error);
        let source = CommitSource {
            begin: navigation.begin.take(),
            initiator_renderer: navigation.initiator_renderer,
        };
        self.commit(
            hosts,
            peers,
            frame,
            navigation_id,
            navigation.commit_params,
            document,
            None,
            source,
        );
    }

    /// Evaluates `frame-ancestors` and `X-Frame-Options` for child frame
    /// `frame`'s final response `head` without emitting reports yet, so the
    /// caller can order `frame-ancestors` refusal ahead of COEP navigation
    /// adherence and COEP navigation adherence ahead of `X-Frame-Options`.
    fn evaluate_ancestors(
        &self,
        frame: FrameTreeNodeId,
        head: &ResponseHead,
        policies: &[site::csp::Policy],
    ) -> (
        Option<url::Url>,
        Vec<(FrameTreeNodeId, url::Origin)>,
        net::frame_ancestors::Checked,
    ) {
        if matches!(head.status, 204 | 205) {
            return (None, Vec::new(), net::frame_ancestors::Checked::default());
        }
        let Ok(url) = url::Url::parse(&head.url) else {
            return (None, Vec::new(), net::frame_ancestors::Checked::default());
        };
        let ancestors = self.frame_tree.ancestor_origins(frame);
        let origins: Vec<url::Origin> =
            ancestors.iter().map(|(_, origin)| origin.clone()).collect();
        let checked = net::frame_ancestors::check(&url, &head.headers, policies, &origins);
        (Some(url), ancestors, checked)
    }

    /// Emits console messages and Reporting API / `report-uri` reports for
    /// `frame-ancestors` violations found by [`evaluate_ancestors`], returning
    /// any reports to deliver to the committed document's `ReportingObserver`s
    /// when `will_commit` is true.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards response metadata, ancestors, and frame-ancestors violations to console and reporting dispatch"
    )]
    fn emit_ancestor_violations(
        &self,
        frame: FrameTreeNodeId,
        url: Option<&url::Url>,
        head: &ResponseHead,
        sandbox_flags: SandboxFlags,
        ancestors: &[(FrameTreeNodeId, url::Origin)],
        will_commit: bool,
        violations: Vec<net::frame_ancestors::FrameAncestorsViolation>,
    ) -> Vec<site::csp::CspViolationReportFields> {
        if violations.is_empty() {
            return Vec::new();
        }
        for violation in &violations {
            if let Some((ancestor, _)) = ancestors.get(violation.ancestor_index)
                && let Some(host) = self.frame_tree.host(*ancestor)
                && let Some(target) = self.frame_tree.devtools_token_of_local(host.local_root)
            {
                let line = violation.message.trim_end_matches('\n');
                eprintln!("[console] {line}");
                self.post(ContentsEvent::CspViolation {
                    target,
                    message: violation.message.clone(),
                });
            }
        }
        let Some(url) = url else {
            return Vec::new();
        };
        self.dispatch_frame_ancestors_reports(
            frame,
            url,
            head,
            sandbox_flags,
            will_commit,
            violations,
        )
    }

    /// Dispatches network CSP reports (`report-to` and `report-uri`) for
    /// `frame-ancestors` violations using the framed response's own origin,
    /// `StorageKey`, `TrustedParams`, and `Reporting-Endpoints` (never the
    /// parent embedder's), and returns structured reports to deliver to the
    /// committed document's `ReportingObserver`s when `will_commit` is true.
    fn dispatch_frame_ancestors_reports(
        &self,
        frame: FrameTreeNodeId,
        url: &url::Url,
        head: &ResponseHead,
        sandbox_flags: SandboxFlags,
        will_commit: bool,
        violations: Vec<net::frame_ancestors::FrameAncestorsViolation>,
    ) -> Vec<site::csp::CspViolationReportFields> {
        let framed_origin = if sandbox_flags.contains(SandboxFlags::ORIGIN) {
            url::Origin::new_opaque()
        } else {
            url.origin()
        };
        let loader_params = self.frame_tree.loader_params(frame, &framed_origin);
        let response_referrer_policy =
            net::referrer::parse_header(&head.headers).unwrap_or_default();
        let mut trusted = loader_params.trusted;
        trusted.referrer_policy = response_referrer_policy;
        trusted.referrer = framed_origin
            .is_tuple()
            .then(|| protocol::network::sanitize_referrer_url(&head.url))
            .flatten();

        let stripped_url = site::csp::strip_url_for_report(url);
        let referrer = head.effective_referrer.clone().unwrap_or_default();
        let network = self.partition.network();
        let mut seen: Vec<(site::csp::Disposition, String)> = Vec::new();
        let mut report_to_batch: Vec<(String, String)> = Vec::new();
        let mut observer_reports: Vec<site::csp::CspViolationReportFields> = Vec::new();

        for violation in violations {
            if seen.iter().any(|(disp, policy)| {
                *disp == violation.disposition && *policy == violation.original_policy
            }) {
                continue;
            }
            seen.push((violation.disposition, violation.original_policy.clone()));

            let fields = site::csp::CspViolationReportFields {
                document_url: stripped_url.clone(),
                referrer: referrer.clone(),
                blocked_url: stripped_url.clone(),
                effective_directive: "frame-ancestors".to_owned(),
                original_policy: violation.original_policy,
                source_file: None,
                sample: String::new(),
                disposition: violation.disposition,
                status_code: head.status,
                line_number: None,
                column_number: None,
            };

            if let Some(endpoint) = violation.report_to {
                report_to_batch.push((endpoint, fields.to_reporting_api_json()));
            } else if !violation.report_uris.is_empty() {
                let payload = fields.to_legacy_csp_report_json();
                for raw_uri in violation.report_uris {
                    let Ok(target_url) = url.join(&raw_uri) else {
                        continue;
                    };
                    if !matches!(target_url.scheme(), "http" | "https") {
                        continue;
                    }
                    let report_prohibits_mixed =
                        site::mixed_content::prohibits_mixed_security_contexts_for_url(url)
                            || self.frame_tree.parent(frame).is_some_and(|parent| {
                                self.frame_tree
                                    .policy_container(parent)
                                    .prohibits_mixed_security_contexts
                            });
                    network.send_csp_report_uri(net::CspReportUriRequest {
                        target_url,
                        origin: framed_origin.clone(),
                        trusted: trusted.clone(),
                        referrer_policy: response_referrer_policy,
                        prohibits_mixed_security_contexts: report_prohibits_mixed,
                        payload: payload.clone(),
                    });
                }
            }

            if will_commit {
                observer_reports.push(fields);
            }
        }

        if !report_to_batch.is_empty() {
            let values = head.headers.iter().filter_map(|(name, value)| {
                name.eq_ignore_ascii_case("reporting-endpoints")
                    .then_some(value.as_str())
            });
            let endpoints = site::reporting::parse_reporting_endpoints(url, values);
            if !endpoints.is_empty() {
                let source_id = network.allocate_reporting_source();
                network.register_reporting_source(net::ReportingSourceRegistration {
                    source_id,
                    storage_key: loader_params.storage_key,
                    origin: framed_origin,
                    url: url.clone(),
                    trusted,
                    endpoints,
                });
                for (endpoint, body_json) in report_to_batch {
                    network.queue_report(
                        source_id,
                        net::QueuedReport {
                            endpoint,
                            report_type: "csp-violation".to_owned(),
                            url: stripped_url.clone(),
                            body_json,
                        },
                    );
                }
                network.destroy_reporting_source(source_id);
            }
        }

        observer_reports
    }

    /// Delivers browser-originated CSP violation reports (such as report-only
    /// `frame-ancestors` violations) to `frame`'s committed renderer so
    /// `ReportingObserver`s receive them.
    fn deliver_csp_reports(
        &self,
        frame: FrameTreeNodeId,
        reports: Vec<site::csp::CspViolationReportFields>,
    ) {
        if reports.is_empty() {
            return;
        }
        let Some(host) = self
            .frame_tree
            .speculative_host(frame)
            .or_else(|| self.frame_tree.host(frame))
        else {
            return;
        };
        let Ok(report_type) = protocol::reporting::BoundedReportType::try_new("csp-violation")
        else {
            return;
        };
        for fields in reports {
            let url_str = protocol::bounded::truncate_utf8_bytes(
                &fields.document_url,
                protocol::reporting::MAX_REPORT_URL_BYTES,
            );
            let Ok(url) = protocol::reporting::BoundedReportUrl::try_new(url_str) else {
                continue;
            };
            let body = protocol::reporting::WireReportBody::CspViolation(Box::new(
                protocol::reporting::WireCspViolationBody::from_fields(&fields),
            ));
            host.handle.send(RendererMsg::DeliverReport {
                request_id: None,
                target: protocol::reporting::ReportTarget::Frame(host.local_token),
                report: protocol::reporting::WireDeliveredReport {
                    report_type: report_type.clone(),
                    url,
                    body,
                },
            });
        }
    }

    /// What navigation `asked`, of `frame`, is asked of as it starts and
    /// at each redirect, of the policies the documents it concerns have
    /// now, kept for its redirects (Chromium's
    /// `NavigationRequest::CheckCSPDirectives`, of the parent's policies
    /// `NavigationPolicyContainerBuilder` copies as it starts): a child
    /// frame's, of its parent's `frame-src`; a form's, of its initiator's
    /// `form-action`.
    fn navigation_csp(&self, frame: FrameTreeNodeId, asked: &Asked) -> Vec<NavigationCsp> {
        let mut checks = Vec::new();
        if let Some(parent) = self.frame_tree.parent(frame)
            && let Some(receiver) = self.frame_tree.origin(parent)
        {
            let policies = self
                .frame_tree
                .policy_container(parent)
                .content_security_policies;
            if !policies.is_empty() {
                checks.push(NavigationCsp {
                    check: site::csp::NavigationCheck::Frame,
                    policies,
                    receiver: receiver.clone(),
                    reporter: self.csp_reporter(parent),
                });
            }
        }
        if asked.form_submission {
            let initiator = match (asked.initiator, &asked.elsewhere) {
                (Some(initiator), _) => self.frame_tree.origin(initiator).cloned().map(|origin| {
                    (
                        origin,
                        self.frame_tree
                            .policy_container(initiator)
                            .content_security_policies,
                        self.csp_reporter(initiator),
                    )
                }),
                (None, Some(elsewhere)) => Some((
                    elsewhere.origin.origin.clone(),
                    elsewhere.policy_container.content_security_policies.clone(),
                    elsewhere.reporter,
                )),
                (None, None) => None,
            };
            if let Some((receiver, policies, reporter)) = initiator
                && !policies.is_empty()
            {
                checks.push(NavigationCsp {
                    check: site::csp::NavigationCheck::FormSubmission,
                    policies,
                    receiver,
                    reporter,
                });
            }
        }
        checks
    }

    /// Asks `checks` of a navigation now to `url`, first asked for as
    /// `asked`, `redirected` past it: each violation is told to its
    /// document, those of report-only policies first (Chromium asks them
    /// before the enforced). What becomes of the navigation: one a
    /// frame's check refuses fails, before one a form's refuses stops.
    fn check_navigation_csp(
        &self,
        hosts: &RenderProcessHosts,
        checks: &[NavigationCsp],
        url: &str,
        asked: &str,
        pre_upgrade_url: Option<&str>,
        redirected: bool,
    ) -> NavigationCspOutcome {
        if checks.is_empty() {
            return NavigationCspOutcome::Allowed;
        }
        let (Ok(url), Ok(asked)) = (url::Url::parse(url), url::Url::parse(asked)) else {
            return NavigationCspOutcome::Allowed;
        };
        let pre_upgrade = pre_upgrade_url.and_then(|raw| url::Url::parse(raw).ok());
        let mut found: Vec<(&NavigationCsp, site::csp::Violation)> = checks
            .iter()
            .flat_map(|check| {
                site::csp::violations_of_navigation_with_pre_upgrade(
                    &check.policies,
                    check.check,
                    &url,
                    &asked,
                    pre_upgrade.as_ref(),
                    redirected,
                    &check.receiver,
                )
                .into_iter()
                .map(move |violation| (check, violation))
            })
            .collect();
        found
            .sort_by_key(|(_, violation)| violation.disposition == site::csp::Disposition::Enforce);
        let refused = |which| {
            found
                .iter()
                .any(|(check, violation)| check.check == which && violation.blocks())
        };
        let outcome = if refused(site::csp::NavigationCheck::Frame) {
            NavigationCspOutcome::FrameRefused
        } else if refused(site::csp::NavigationCheck::FormSubmission) {
            NavigationCspOutcome::FormRefused
        } else {
            NavigationCspOutcome::Allowed
        };
        // In order, as many to a message as one carries.
        let mut told: Vec<(Option<CspReporter>, Vec<WireCspViolation>)> = Vec::new();
        for (check, violation) in &found {
            let Some(wire) = WireCspViolation::from_site(violation) else {
                continue;
            };
            match told.last_mut() {
                Some((reporter, batch))
                    if *reporter == check.reporter && batch.len() < site::csp::MAX_POLICIES =>
                {
                    batch.push(wire);
                }
                _ => told.push((check.reporter, vec![wire])),
            }
        }
        for (reporter, violations) in told {
            if let Some(reporter) = reporter {
                self.tell_csp_violations(hosts, reporter, violations);
            }
        }
        outcome
    }

    /// Tells `reporter`'s document `violations`, unless its frame shows
    /// another by now.
    fn tell_csp_violations(
        &self,
        hosts: &RenderProcessHosts,
        reporter: CspReporter,
        violations: Vec<WireCspViolation>,
    ) {
        if !self.is_shown(&reporter) {
            return;
        }
        let Some(host) = hosts.host_by_id(reporter.renderer) else {
            return;
        };
        host.handle_for(reporter.local_root).send(
            RendererMsg::FrameContentSecurityPolicyViolations {
                frame: reporter.frame,
                violations: crate::render_process_host::wire_violations(violations),
            },
        );
    }

    /// Snapshots initiator mixed-form context for a top-level or new-window
    /// form submission so initial requests and redirects to insecure endpoints
    /// emit a security console warning on the initiator.
    fn navigation_mixed_form(
        &self,
        initiator: Option<FrameTreeNodeId>,
        elsewhere: Option<&InitiatorState>,
    ) -> Option<MixedFormCheck> {
        match (initiator, elsewhere) {
            (Some(initiator), _) => {
                if !self
                    .frame_tree
                    .policy_container(initiator)
                    .prohibits_mixed_security_contexts
                {
                    return None;
                }
                let initiator_url = self
                    .frame_tree
                    .url(initiator)
                    .map(str::to_owned)
                    .or_else(|| {
                        self.frame_tree
                            .origin(initiator)
                            .map(url::Origin::ascii_serialization)
                    })
                    .unwrap_or_else(|| "about:blank".to_owned());
                Some(MixedFormCheck {
                    initiator_url,
                    reporter: self.csp_reporter(initiator),
                })
            }
            (None, Some(elsewhere)) => {
                if !elsewhere.policy_container.prohibits_mixed_security_contexts {
                    return None;
                }
                let initiator_url = elsewhere
                    .url
                    .clone()
                    .or_else(|| elsewhere.referrer.clone())
                    .unwrap_or_else(|| elsewhere.origin.origin.ascii_serialization());
                Some(MixedFormCheck {
                    initiator_url,
                    reporter: elsewhere.reporter,
                })
            }
            (None, None) => None,
        }
    }

    /// Mixed Content Level 2 §4.3 for subframe navigations: blocks insecure
    /// child-frame navigations when the parent prohibits mixed security
    /// contexts, logs a security console error on the parent frame, and
    /// dispatches `block-all-mixed-content` CSP violation reports (using
    /// `asked_url` when `redirected` per CSP3 §4.1.2).
    fn check_subframe_mixed_content(
        &self,
        hosts: &RenderProcessHosts,
        frame: FrameTreeNodeId,
        target_url: &str,
        asked_url: &str,
        redirected: bool,
    ) -> bool {
        let Some(parent) = self.frame_tree.parent(frame) else {
            return false;
        };
        let parent_policy = self.frame_tree.policy_container(parent);
        if !parent_policy.prohibits_mixed_security_contexts {
            return false;
        }
        let Ok(parsed_target) = url::Url::parse(target_url) else {
            return false;
        };
        if !site::mixed_content::is_blocked_mixed_content(true, &parsed_target) {
            return false;
        }
        let parent_url = self.frame_tree.url(parent).unwrap_or("about:blank");
        let text = site::mixed_content::blocked_message(
            parent_url,
            site::mixed_content::ResourceKind::Iframe,
            &parsed_target,
        );
        if let Some(reporter) = self.csp_reporter(parent) {
            self.tell_console_message(
                hosts,
                reporter,
                protocol::renderer::ConsoleMessageSource::Security,
                protocol::renderer::ConsoleMessageLevel::Error,
                text,
            );
            if !parent_policy.content_security_policies.is_empty() {
                let before_redirects =
                    url::Url::parse(asked_url).unwrap_or_else(|_| parsed_target.clone());
                let receiver = self.frame_tree.origin(parent);
                let violations = site::csp::violations_of_block_all_mixed_content(
                    &parent_policy.content_security_policies,
                    &parsed_target,
                    &before_redirects,
                    redirected,
                    true,
                    receiver,
                );
                let wire: Vec<WireCspViolation> = violations
                    .iter()
                    .take(site::csp::MAX_POLICIES)
                    .filter_map(WireCspViolation::from_site)
                    .collect();
                if !wire.is_empty() {
                    self.tell_csp_violations(hosts, reporter, wire);
                }
            }
        }
        true
    }

    /// Emits a security console warning on a top-level form's initiator when
    /// it targets an insecure endpoint (without blocking the navigation).
    fn warn_if_mixed_form(
        &self,
        hosts: &RenderProcessHosts,
        mixed_form: &MixedFormCheck,
        target_url: &str,
    ) {
        let Ok(parsed_target) = url::Url::parse(target_url) else {
            return;
        };
        if !site::mixed_content::is_blocked_mixed_content(true, &parsed_target) {
            return;
        }
        let Some(reporter) = mixed_form.reporter else {
            return;
        };
        let text = site::mixed_content::mixed_form_warning_message(
            &mixed_form.initiator_url,
            &parsed_target,
        );
        self.tell_console_message(
            hosts,
            reporter,
            protocol::renderer::ConsoleMessageSource::Security,
            protocol::renderer::ConsoleMessageLevel::Warning,
            text,
        );
    }

    /// Sends a browser-originated console message to `reporter`'s frame,
    /// unless that frame has already committed a different document.
    fn tell_console_message(
        &self,
        hosts: &RenderProcessHosts,
        reporter: CspReporter,
        source: protocol::renderer::ConsoleMessageSource,
        level: protocol::renderer::ConsoleMessageLevel,
        text: String,
    ) {
        if let Some((frame, document)) = reporter.document
            && self.frame_tree.document_sequence(frame) != Some(document)
        {
            return;
        }
        let Some(host) = hosts.host_by_id(reporter.renderer) else {
            return;
        };
        host.handle_for(reporter.local_root)
            .send(RendererMsg::AddMessageToConsole {
                frame: reporter.frame,
                source,
                level,
                text,
            });
    }

    /// The browser's `messages` for `frame`'s console, errors, after what
    /// it committed (Chromium's `SendDeferredConsoleMessages`).
    fn add_messages_to_console(&self, frame: FrameTreeNodeId, messages: Vec<String>) {
        let Some(host) = self
            .frame_tree
            .speculative_host(frame)
            .or_else(|| self.frame_tree.host(frame))
        else {
            return;
        };
        for text in messages {
            host.handle.send(RendererMsg::AddMessageToConsole {
                frame: host.local_token,
                source: protocol::renderer::ConsoleMessageSource::Other,
                level: protocol::renderer::ConsoleMessageLevel::Error,
                text,
            });
        }
    }

    /// Navigation `navigation_id` of `frame`, which has its response and
    /// the start of its body, commits: its load, if it hasn't ended, kept
    /// until it does.
    fn commit_response(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) {
        if self.holds_commit(frame, navigation_id) {
            if let Some(navigation) = self.frame_tree.navigation_mut(frame, navigation_id) {
                navigation.held = Some(HeldCommit::Response);
            }
            return;
        }
        let Some(navigation) = self.frame_tree.take_navigation(frame, navigation_id) else {
            return;
        };
        let NavigationRequest {
            begin,
            url: initial_url,
            mut commit_params,
            redirects,
            initiator_renderer,
            load,
            response,
            end,
            mut opener_policy,
            initiator_policy_container,
            blob_policy_container,
            request_referrer_policy,
            is_post,
            post_data,
            post_initiator,
            storage_access_inherit_origin,
            current_url_credentials,
            parent_asked,
            ..
        } = navigation;
        let source = CommitSource {
            begin,
            initiator_renderer,
        };
        let Some(response) = response else {
            return;
        };
        let NavigationResponse {
            head,
            body,
            start,
            done,
            ..
        } = response;
        // Step 1: Child navigation CORP check (both report-only and enforced)
        // runs first on the response before reading CSP or COEP headers.
        if let Some(reason) =
            self.check_child_navigation_corp(frame, &initial_url, &head.url, &head.headers)
        {
            let error = NetError::blocked_by_response(
                reason,
                format!(
                    "{}: its parent's Cross-Origin-Embedder-Policy refuses it",
                    head.url
                ),
            );
            tracing::warn!(url = %head.url, ?reason, "a frame's response refused");
            drop((body, load));
            self.commit_refused(
                hosts,
                peers,
                frame,
                navigation_id,
                commit_params,
                source,
                head.url,
                error,
            );
            return;
        }
        // Step 2: Parse the response's Content Security Policies once for the
        // ancestors' check and the document's policy container. More than a
        // document carries refuses the response: leaving an enforced policy
        // out would allow what it refuses.
        let self_source = url::Url::parse(&head.url).map_or_else(
            |_| site::csp::SelfSource::new("", "", None),
            |url| site::csp::SelfSource::of_url(&url),
        );
        let policies = site::csp::fit(
            site::csp::of_headers(&self_source, &head.headers),
            site::csp::MAX_POLICIES,
        );
        let site::csp::Fitted { policies, left_out } = match policies {
            Ok(fitted) => fitted,
            Err(over) => {
                let error = NetError::new(
                    NetErrorCode::BlockedByResponse,
                    format!(
                        "{}: its Content Security Policy is more than a document carries ({over:?})",
                        head.url
                    ),
                );
                tracing::warn!(url = %head.url, ?over, "a response's policies refused");
                drop((body, load));
                self.commit_refused(
                    hosts,
                    peers,
                    frame,
                    navigation_id,
                    commit_params,
                    source,
                    head.url,
                    error,
                );
                return;
            }
        };
        // Snapshot the frame's pre-response sandbox flags (popup creation /
        // iframe attribute / local-scheme initiator) before unioning CSP
        // `sandbox`: HTML's COOP sandboxing refusal checks only the browsing
        // context's popup sandboxing flags (`creation_sandbox`), whereas a
        // response carrying both COOP and its own `CSP: sandbox` commits with
        // an opaque origin (triggering COOP's origin mismatch swap) and then
        // propagates its active sandbox to any popups it opens.
        let creation_sandbox = commit_params.sandbox_flags();
        // Resolve local/blob inherited policy containers and union any CSP
        // `sandbox` directive into this commit's sandbox flags (never into the
        // frame's persistent `pending_sandbox`) before `frame-ancestors`
        // reporting and COOP evaluation.
        let blob = crate::render_process_host::is_blob_url(&head.url);
        let inherited_policy_container = if blob {
            Some(blob_policy_container.clone())
        } else {
            is_local_scheme(&head.url).then(|| initiator_policy_container.unwrap_or_default())
        };
        let csp_sandbox = inherited_policy_container.as_ref().map_or_else(
            || site::csp::sandbox_flags_of(&policies),
            |inherited| site::csp::sandbox_flags_of(&inherited.content_security_policies),
        );
        commit_params.union_sandbox_flags(csp_sandbox);
        // Step 3: Evaluate CSP `frame-ancestors` before COEP navigation
        // adherence so a `frame-ancestors` refusal does not emit a COEP
        // navigation report; COEP navigation adherence runs before
        // `X-Frame-Options` refusal.
        let (ancestor_url, ancestors, checked_ancestors) =
            self.evaluate_ancestors(frame, &head, &policies);
        if checked_ancestors.refused == Some(net::frame_ancestors::Refused::FrameAncestors) {
            let _ = self.emit_ancestor_violations(
                frame,
                ancestor_url.as_ref(),
                &head,
                commit_params.sandbox_flags(),
                &ancestors,
                false,
                checked_ancestors.violations,
            );
            let mut deferred = checked_ancestors.deferred;
            deferred.extend(left_out);
            let refused = net::frame_ancestors::Refused::FrameAncestors;
            let error = NetError::new(
                NetErrorCode::BlockedByResponse,
                format!("{}: refused to be framed ({refused:?})", head.url),
            );
            tracing::warn!(url = %head.url, ?refused, "a frame's response refused");
            drop((body, load));
            let devtools_frame = self
                .frame_tree
                .devtools_token(frame)
                .unwrap_or_else(|| self.frame_tree.root_devtools_token());
            self.post(ContentsEvent::NavigationRefused {
                frame: devtools_frame,
                navigation_id,
                error: error.clone(),
            });
            let document = CommittedDocument::error_page(head.url, error);
            if self
                .commit(
                    hosts,
                    peers,
                    frame,
                    navigation_id,
                    commit_params,
                    document,
                    None,
                    source,
                )
                .is_some()
            {
                self.add_messages_to_console(frame, deferred);
            }
            return;
        }
        // Step 4: Resolve the document's embedder policy (inherited for local
        // / `blob:` schemes, response headers in a secure context otherwise)
        // and check child COEP navigation adherence before `X-Frame-Options`.
        let document_embedder_policy = inherited_policy_container.as_ref().map_or_else(
            || self.embedder_policy_of_response(frame, &head.url, &head.headers),
            |inherited| net::cross_origin_embedder_policy::EmbedderPolicy {
                value: inherited.embedder_policy,
                reporting_endpoint: inherited.embedder_policy_reporting_endpoint.clone(),
                report_only_value: inherited.embedder_policy_report_only,
                report_only_reporting_endpoint: inherited
                    .embedder_policy_report_only_reporting_endpoint
                    .clone(),
            },
        );
        if let Some(reason) = self.check_child_navigation_coep_adherence(
            frame,
            &head.url,
            document_embedder_policy.value,
        ) {
            let _ = self.emit_ancestor_violations(
                frame,
                ancestor_url.as_ref(),
                &head,
                commit_params.sandbox_flags(),
                &ancestors,
                false,
                checked_ancestors.violations,
            );
            let error = NetError::blocked_by_response(
                reason,
                format!(
                    "{}: its parent's Cross-Origin-Embedder-Policy refuses it",
                    head.url
                ),
            );
            tracing::warn!(url = %head.url, ?reason, "a frame's response refused");
            drop((body, load));
            self.commit_refused(
                hosts,
                peers,
                frame,
                navigation_id,
                commit_params,
                source,
                head.url,
                error,
            );
            return;
        }
        // Step 5: Refuse on `X-Frame-Options` if disallowed; otherwise emit
        // any report-only `frame-ancestors` reports for the committing frame.
        let mut deferred = checked_ancestors.deferred;
        deferred.extend(left_out);
        let frame_ancestors_reports = self.emit_ancestor_violations(
            frame,
            ancestor_url.as_ref(),
            &head,
            commit_params.sandbox_flags(),
            &ancestors,
            checked_ancestors.refused.is_none(),
            checked_ancestors.violations,
        );
        if let Some(refused) = checked_ancestors.refused {
            let error = NetError::new(
                NetErrorCode::BlockedByResponse,
                format!("{}: refused to be framed ({refused:?})", head.url),
            );
            tracing::warn!(url = %head.url, ?refused, "a frame's response refused");
            drop((body, load));
            let devtools_frame = self
                .frame_tree
                .devtools_token(frame)
                .unwrap_or_else(|| self.frame_tree.root_devtools_token());
            self.post(ContentsEvent::NavigationRefused {
                frame: devtools_frame,
                navigation_id,
                error: error.clone(),
            });
            let document = CommittedDocument::error_page(head.url, error);
            if self
                .commit(
                    hosts,
                    peers,
                    frame,
                    navigation_id,
                    commit_params,
                    document,
                    None,
                    source,
                )
                .is_some()
            {
                self.add_messages_to_console(frame, deferred);
            }
            return;
        }
        // A top-level document's opener policy, its response compared with
        // the step before (Chromium's `EnforceCOOP`); a sandboxed document
        // (from popup creation or CSP `sandbox`) is refused a response with
        // any non-`unsafe-none` COOP and swaps all the same. A blob's document
        // has its maker's, but its response has none: not refused (Chromium's
        // `SanitizeResponse` reads the response's headers).
        let sandboxed_coop_origin = commit_params
            .sandbox_flags()
            .contains(protocol::sandbox::SandboxFlags::ORIGIN);
        let full_opener_policy = match opener_policy.as_mut() {
            Some(status) => {
                let (full_policy, origin, destination) = if blob {
                    let origin = if sandboxed_coop_origin {
                        url::Origin::new_opaque()
                    } else {
                        url::Url::parse(&head.url)
                            .map_or_else(|_| url::Origin::new_opaque(), |url| url.origin())
                    };
                    (
                        net::cross_origin_opener_policy::OpenerPolicy {
                            value: blob_policy_container.opener_policy,
                            reporting_endpoint: blob_policy_container
                                .opener_policy_reporting_endpoint
                                .clone(),
                            report_only_value: blob_policy_container.opener_policy_report_only,
                            report_only_reporting_endpoint: blob_policy_container
                                .opener_policy_report_only_reporting_endpoint
                                .clone(),
                        },
                        origin,
                        None,
                    )
                } else {
                    let (full_policy, parsed_origin) =
                        cross_origin_opener_policy::of_response_full(&head.url, &head.headers);
                    let origin = if sandboxed_coop_origin {
                        url::Origin::new_opaque()
                    } else {
                        parsed_origin
                    };
                    let destination = Self::coop_response_destination(
                        &head.url,
                        &origin,
                        &head.headers,
                        &full_policy,
                    );
                    (full_policy, origin, destination)
                };
                let coop_reports = status.on_response(cross_origin_opener_policy::CoopStepInput {
                    policy: full_policy.clone(),
                    origin,
                    url: crate::render_process_host::strip_url_for_reporting_str(&head.url),
                    referrer: head.effective_referrer.clone().unwrap_or_default(),
                    destination,
                });
                self.dispatch_coop_reports(coop_reports);
                full_policy
            }
            None => net::cross_origin_opener_policy::OpenerPolicy::default(),
        };
        let policy = full_opener_policy.value;
        if let Some(status) = opener_policy.as_mut()
            && !blob
            && cross_origin_opener_policy::refuses_sandboxed(creation_sandbox, policy)
        {
            status.force_swap();
            status.error_page();
            commit_params.set_opener_policy_swap(true);
            let error = NetError::blocked_by_response(
                BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage,
                format!(
                    "{}: a sandboxed popup may not navigate to a document with a Cross-Origin-Opener-Policy",
                    head.url
                ),
            );
            tracing::warn!(url = %head.url, ?policy, "a sandboxed popup's response refused");
            drop((body, load));
            let devtools_frame = self
                .frame_tree
                .devtools_token(frame)
                .unwrap_or_else(|| self.frame_tree.root_devtools_token());
            self.post(ContentsEvent::NavigationRefused {
                frame: devtools_frame,
                navigation_id,
                error: error.clone(),
            });
            let document = CommittedDocument::error_page(head.url, error);
            self.commit(
                hosts,
                peers,
                frame,
                navigation_id,
                commit_params,
                document,
                None,
                source,
            );
            return;
        }
        let header = |name: &str| {
            head.headers
                .iter()
                .find(|(header, _)| header == name)
                .map(|(_, value)| value.clone())
        };
        let content_language = header("content-language");
        let content_encoding = header("content-encoding");
        let server_timing = protocol::header_list::get(&head.headers, "server-timing")
            .and_then(|value| protocol::BoundedString::try_new(value).ok());
        let ended = end.is_some();
        // Told before the document commits: its iframe's `load` comes after.
        let parent_timing = source
            .begin
            .as_ref()
            .filter(|_| parent_asked)
            .and_then(|begin| self.parent_timing(frame, begin.id, &redirects, &head));
        let parent_timing = match &end {
            Some(status) => {
                self.tell_parent(frame, parent_timing, status);
                None
            }
            None => parent_timing,
        };
        let loaded = NavigationLoad {
            status: head.status,
            status_text: head.status_text.clone(),
            encoded_headers_length: head.encoded_headers_length,
            cache_state: head.cache_state,
            timing: head.timing,
            redirects: RedirectSummary::default(),
            protocol: head.protocol.clone(),
            content_encoding,
            server_timing,
            end,
        };
        let inherits = inherited_policy_container.is_some();
        let policy_container = match inherited_policy_container {
            // Its maker's opener policy is a top-level document's alone.
            Some(inherited) if blob => net::policy_container::PolicyContainer {
                opener_policy: full_opener_policy.value,
                opener_policy_report_only: full_opener_policy.report_only_value,
                opener_policy_reporting_endpoint: full_opener_policy.reporting_endpoint,
                opener_policy_report_only_reporting_endpoint: full_opener_policy
                    .report_only_reporting_endpoint,
                ..inherited
            },
            Some(inherited) => inherited,
            None => net::policy_container::PolicyContainer {
                opener_policy: full_opener_policy.value,
                opener_policy_report_only: full_opener_policy.report_only_value,
                opener_policy_reporting_endpoint: full_opener_policy.reporting_endpoint,
                opener_policy_report_only_reporting_endpoint: full_opener_policy
                    .report_only_reporting_endpoint,
                embedder_policy: document_embedder_policy.value,
                embedder_policy_report_only: document_embedder_policy.report_only_value,
                embedder_policy_reporting_endpoint: document_embedder_policy.reporting_endpoint,
                embedder_policy_report_only_reporting_endpoint: document_embedder_policy
                    .report_only_reporting_endpoint,
                referrer_policy: net::referrer::parse_header(&head.headers).unwrap_or_default(),
                // What parsing said of them is the renderer's to tell,
                // which parses them again.
                content_security_policies: policies
                    .into_iter()
                    .map(site::csp::Policy::without_errors)
                    .collect(),
                ..Default::default()
            },
        };
        let origin_agent_cluster_header = if inherits {
            net::origin_agent_cluster::OriginAgentClusterValue::Absent
        } else {
            net::origin_agent_cluster::parse(&head.headers)
        };
        let permissions_policy_header = if inherits {
            None
        } else {
            let values = head.headers.iter().filter_map(|(name, value)| {
                if name.eq_ignore_ascii_case("permissions-policy") {
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then_some(trimmed)
                } else {
                    None
                }
            });
            let combined = site::structured_headers::join_header_values(values);
            (!combined.is_empty()).then_some(combined)
        };
        let reporting_endpoints = if blob || is_local_scheme(&head.url) {
            Vec::new()
        } else {
            url::Url::parse(&head.url).map_or_else(
                |_| Vec::new(),
                |parsed_url| {
                    let values = head.headers.iter().filter_map(|(name, value)| {
                        name.eq_ignore_ascii_case("reporting-endpoints")
                            .then_some(value.as_str())
                    });
                    site::reporting::parse_reporting_endpoints(&parsed_url, values)
                },
            )
        };
        let document = CommittedDocument {
            url: head.url,
            mime_type: head.mime_type,
            charset: head.charset,
            content_language,
            body: net::concat(start),
            body_pipe: (!done).then_some(body),
            loaded: Some(loaded),
            redirects,
            error_page: None,
            policy_container,
            origin_agent_cluster_header,
            permissions_policy_header,
            referrer: head.effective_referrer.unwrap_or_default(),
            request_referrer_policy,
            is_post,
            post_data,
            post_initiator,
            activate_storage_access_load: head.activate_storage_access_load,
            storage_access_inherit_origin,
            embedded_credentials: current_url_credentials,
            reporting_endpoints,
        };
        commit_params.set_opener_policy_swap(
            opener_policy
                .as_ref()
                .is_some_and(CrossOriginOpenerPolicyStatus::requires_swap),
        );
        let completer = self.commit(
            hosts,
            peers,
            frame,
            navigation_id,
            commit_params,
            document,
            None,
            source,
        );
        if completer.is_some() {
            self.add_messages_to_console(frame, deferred);
            self.deliver_csp_reports(frame, frame_ancestors_reports);
        }
        if let Some(completer) = completer
            && !ended
        {
            self.frame_tree.set_document_load(
                frame,
                DocumentLoad::new(navigation_id, load, completer, parent_timing),
            );
        }
    }

    /// `RenderWidgetHostImpl::SynchronizeVisualProperties`. Allocates a new
    /// `LocalSurfaceId` whenever size or scale actually changes.
    ///
    /// Device scale factor changes cascade top-down from the main local root
    /// through each parent renderer's `ParentLocalSurfaceIdAllocator` into its
    /// promoted out-of-process children (avoiding browser/parent dual-writes
    /// of `parent_sequence_number`). Only unpromoted `speculative` child hosts,
    /// whose browser-minted `EmbedToken` is not yet handed to the parent, are
    /// updated directly here.
    ///
    /// Immediate path: clears any interactive resize backpressure and sends
    /// `UpdateVisualProperties` right away (used for initial sizing,
    /// automation `SetBounds`, tab/layout switches, and hidden/crashed tabs).
    pub fn resize(&mut self, viewport_size: Size, device_scale_factor: f32) {
        self.desired_resize = None;
        self.resize_ack_pending = None;
        self.apply_resize_now(viewport_size, device_scale_factor);
    }

    /// Interactive resize path with single-in-flight backpressure (Chromium's
    /// `RenderWidgetHostImpl::SynchronizeVisualProperties` +
    /// `visual_properties_ack_pending_`): if the previous interactive resize's
    /// `LocalSurfaceId` has not yet been activated by Viz, stashes the latest
    /// `(viewport_size, device_scale_factor)` without advancing
    /// `LocalSurfaceId` or queueing redundant IPCs.
    ///
    /// Returns `true` if a new `LocalSurfaceId` and `UpdateVisualProperties`
    /// were sent immediately.
    pub fn resize_interactive(&mut self, viewport_size: Size, device_scale_factor: f32) -> bool {
        if !self.visible || self.is_crashed() || self.visual_properties.viewport_size.is_empty() {
            self.desired_resize = None;
            self.resize_ack_pending = None;
            return self.apply_resize_now(viewport_size, device_scale_factor);
        }
        if self.resize_ack_pending.is_some() {
            if self.visual_properties.viewport_size == viewport_size
                && self.visual_properties.device_scale_factor == device_scale_factor
            {
                self.desired_resize = None;
            } else {
                self.desired_resize = Some((viewport_size, device_scale_factor));
            }
            return false;
        }
        self.desired_resize = None;
        if self.apply_resize_now(viewport_size, device_scale_factor) {
            if !viewport_size.is_empty() {
                self.resize_ack_pending = Some(PendingResizeAck {
                    local_surface_id: self.visual_properties.local_surface_id,
                    remaining_frames: MAX_RESIZE_BACKPRESSURE_FRAMES,
                });
            }
            true
        } else {
            false
        }
    }

    /// Advances the interactive resize backpressure safety timer by one UI
    /// `BeginFrame`, releasing backpressure after
    /// [`MAX_RESIZE_BACKPRESSURE_FRAMES`] ticks so a hung tab never stays
    /// wedged. Returns `true` if backpressure expired on this tick.
    pub fn tick_resize_backpressure(&mut self) -> bool {
        let Some(pending) = &mut self.resize_ack_pending else {
            return false;
        };
        pending.remaining_frames = pending.remaining_frames.saturating_sub(1);
        if pending.remaining_frames == 0 {
            self.resize_ack_pending = None;
            return true;
        }
        false
    }

    /// Sends any deferred interactive resize once backpressure has cleared.
    /// Returns `true` if a new `LocalSurfaceId` and `UpdateVisualProperties`
    /// were sent.
    pub fn flush_deferred_resize(&mut self) -> bool {
        if self.resize_ack_pending.is_some() {
            return false;
        }
        let Some((viewport_size, device_scale_factor)) = self.desired_resize.take() else {
            return false;
        };
        self.resize_interactive(viewport_size, device_scale_factor)
    }

    /// Whether an interactive resize's `LocalSurfaceId` is still awaiting Viz
    /// activation.
    pub fn is_resize_ack_pending(&self) -> bool {
        self.resize_ack_pending.is_some()
    }

    /// Whether Viz has a frame of the page at the size the tab was given last,
    /// however long after ([`Self::is_resize_ack_pending`] stops waiting).
    pub fn has_frame_of_latest_size(&self) -> bool {
        let latest = self.surface_id();
        self.desired_resize.is_none()
            && self.activated_surface.is_some_and(|activated| {
                let id = activated.local_surface_id;
                activated.frame_sink_id == latest.frame_sink_id
                    && id.is_same_or_newer_than(&latest.local_surface_id)
            })
    }

    /// Whether this tab still needs UI `BeginFrame` ticks to expire
    /// backpressure or flush a deferred interactive resize.
    pub fn has_pending_resize_work(&self) -> bool {
        self.resize_ack_pending.is_some() || self.desired_resize.is_some()
    }

    fn apply_resize_now(&mut self, viewport_size: Size, device_scale_factor: f32) -> bool {
        let props = &mut self.visual_properties;
        if props.viewport_size == viewport_size && props.device_scale_factor == device_scale_factor
        {
            return false;
        }
        let dsf_changed = props.device_scale_factor != device_scale_factor;
        props.viewport_size = viewport_size;
        props.device_scale_factor = device_scale_factor;
        props.local_surface_id = self.local_surface_id_allocator.generate_id();
        let props = *props;
        self.main_handle()
            .send(RendererMsg::UpdateVisualProperties(props));
        if dsf_changed {
            let root = self.frame_tree.root();
            for node in self.frame_tree.frames() {
                if node != root {
                    self.apply_speculative_child_visual_properties(node);
                }
            }
        }
        true
    }

    /// Processes `RendererHostMsg::SynchronizeChildVisualProperties` sent by
    /// the parent process of a cross-process child `<iframe>`.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors RendererHostMsg::SynchronizeChildVisualProperties fields plus sender renderer"
    )]
    fn synchronize_child_visual_properties(
        &mut self,
        renderer: RendererId,
        remote: RemoteFrameToken,
        size: SizeF,
        viewport_intersection: RectF,
        visible: bool,
        scrolling_disabled: bool,
        local_surface_id: Option<LocalSurfaceId>,
    ) {
        let Some(node) = self.frame_tree.node_of_remote(renderer, remote) else {
            return;
        };
        let Some(parent) = self.frame_tree.parent(node) else {
            return;
        };
        if self.frame_tree.host(parent).map(FrameHost::renderer_id) != Some(renderer) {
            return;
        }
        let geometry =
            sanitize_child_geometry(size, viewport_intersection, visible, scrolling_disabled);
        self.frame_tree
            .set_child_reported_geometry(node, Some(geometry));
        self.apply_child_visual_properties(node, local_surface_id);
    }

    /// Validates an incoming parent-allocated `LocalSurfaceId` (token match
    /// and monotonicity) and forwards `UpdateVisualProperties` directly to the
    /// live cross-process `current` local root without echoing
    /// `SetRemoteFrameSurface` back to the parent, while keeping any unpromoted
    /// `speculative` local root updated under its own browser-minted token.
    fn apply_child_visual_properties(
        &mut self,
        node: FrameTreeNodeId,
        parent_lsid: Option<LocalSurfaceId>,
    ) {
        let Some(geometry) = self.frame_tree.child_reported_geometry(node) else {
            return;
        };
        let dsf = self.visual_properties.device_scale_factor;
        let (physical_size, physical_intersection, throttled) =
            physical_subframe_geometry(geometry, dsf);

        let mut visual_state_changed = false;
        if let Some(current) = self.frame_tree.host_mut(node)
            && current.is_local_root()
            && !current.crashed
            && let Some(vp) = current.visual_properties.as_mut()
        {
            let current_lsid = vp.local_surface_id;
            let was_throttled = vp.throttled;
            let intersection_changed = vp.viewport_intersection != Some(physical_intersection)
                || vp.throttled != throttled;
            let scrolling_changed = vp.scrolling_disabled != geometry.scrolling_disabled;

            let mut send_update = false;
            let mut geometry_changed = false;
            match parent_lsid {
                Some(incoming) if incoming.embed_token != current_lsid.embed_token => {
                    // Stale in-flight message carrying the previous child's
                    // EmbedToken across a Remote -> Remote navigation swap:
                    // never kill the parent; wait for its next lifecycle frame
                    // after it processes `SetRemoteFrameSurface`.
                }
                Some(incoming) if incoming.is_older_than(&current_lsid) => {
                    // Out-of-order or regressed parent_sequence_number: ignore
                    // the regressed id (keeping monotonicity) and only forward
                    // non-geometry visibility/intersection/scrolling updates.
                    if intersection_changed || scrolling_changed {
                        vp.viewport_intersection = Some(physical_intersection);
                        vp.throttled = throttled;
                        vp.scrolling_disabled = geometry.scrolling_disabled;
                        send_update = true;
                    }
                }
                Some(incoming) => {
                    let mut allocator =
                        ParentLocalSurfaceIdAllocator::from_local_surface_id(current_lsid);
                    let sanitized_incoming = LocalSurfaceId {
                        parent_sequence_number: incoming.parent_sequence_number,
                        child_sequence_number: current_lsid.child_sequence_number,
                        embed_token: current_lsid.embed_token,
                    };
                    let next_lsid = allocator.update_from_parent(sanitized_incoming);
                    geometry_changed = vp.viewport_size != physical_size
                        || vp.device_scale_factor != dsf
                        || vp.local_surface_id != next_lsid;
                    if geometry_changed || intersection_changed || scrolling_changed {
                        vp.local_surface_id = next_lsid;
                        vp.viewport_size = physical_size;
                        vp.device_scale_factor = dsf;
                        vp.viewport_intersection = Some(physical_intersection);
                        vp.throttled = throttled;
                        vp.scrolling_disabled = geometry.scrolling_disabled;
                        send_update = true;
                    }
                }
                None => {
                    // Non-lifecycle intersection/throttling propagation (or
                    // geometry reported before the parent received
                    // `SetRemoteFrameSurface`): never mutate viewport_size/dsf
                    // without a matching parent-allocated LocalSurfaceId.
                    if intersection_changed || scrolling_changed {
                        vp.viewport_intersection = Some(physical_intersection);
                        vp.throttled = throttled;
                        vp.scrolling_disabled = geometry.scrolling_disabled;
                        send_update = true;
                    }
                }
            }

            if send_update {
                let updated = *vp;
                let child_local_root = current.local_root;
                current
                    .handle
                    .send(RendererMsg::UpdateVisualProperties(updated));
                if updated.throttled
                    || updated.viewport_size.width == 0
                    || updated.viewport_size.height == 0
                {
                    self.drop_visual_state_waits_for_local_root(child_local_root);
                    self.drop_idle_frame_waits_for_local_root(child_local_root);
                    visual_state_changed = true;
                } else if geometry_changed || was_throttled || scrolling_changed {
                    self.mark_visual_state_dirty(child_local_root);
                }
            }
        }
        self.apply_speculative_child_visual_properties(node);
        if visual_state_changed {
            self.advance_visual_states();
            self.advance_idle_frames();
        }
    }

    /// Updates an unpromoted `speculative` cross-process child local root using
    /// its own browser-minted `EmbedToken` and [`ParentLocalSurfaceIdAllocator`]
    /// until `finish_speculative_promotion` hands allocator ownership to the
    /// parent via `SetRemoteFrameSurface`.
    fn apply_speculative_child_visual_properties(&mut self, node: FrameTreeNodeId) {
        let Some(geometry) = self.frame_tree.child_reported_geometry(node) else {
            return;
        };
        let dsf = self.visual_properties.device_scale_factor;
        let (physical_size, physical_intersection, throttled) =
            physical_subframe_geometry(geometry, dsf);
        let Some(spec) = self.frame_tree.speculative_host_mut(node) else {
            return;
        };
        if !spec.is_local_root() || spec.crashed {
            return;
        }
        let Some(vp) = spec.visual_properties.as_mut() else {
            return;
        };
        let physical_non_empty = physical_size.width > 0 && physical_size.height > 0;
        let geometry_changed = vp.viewport_size != physical_size
            || vp.device_scale_factor != dsf
            || (vp.local_surface_id.parent_sequence_number == 0 && physical_non_empty);
        let intersection_changed =
            vp.viewport_intersection != Some(physical_intersection) || vp.throttled != throttled;
        let scrolling_changed = vp.scrolling_disabled != geometry.scrolling_disabled;
        if !geometry_changed && !intersection_changed && !scrolling_changed {
            return;
        }
        if geometry_changed {
            let mut allocator =
                ParentLocalSurfaceIdAllocator::from_local_surface_id(vp.local_surface_id);
            vp.local_surface_id = allocator.generate_id();
        }
        vp.viewport_size = physical_size;
        vp.device_scale_factor = dsf;
        vp.viewport_intersection = Some(physical_intersection);
        vp.throttled = throttled;
        vp.scrolling_disabled = geometry.scrolling_disabled;
        let updated = *vp;
        spec.handle
            .send(RendererMsg::UpdateVisualProperties(updated));
    }

    /// `RenderWidgetHostImpl::SendScreenRects`: tells every live local root
    /// where the web view (`view_screen_rect`) and browser window
    /// (`window_screen_rect`) are on the screen and how big (CSS px), along
    /// with hosting monitor metrics, if any changed.
    pub fn set_window_screen_rect(
        &mut self,
        view_screen_rect: RectF,
        window_screen_rect: RectF,
        screen_info: Option<protocol::renderer::ScreenInfo>,
    ) {
        let screen_info = screen_info.map(protocol::renderer::ScreenInfo::sanitized);
        if self.view_screen_rect == Some(view_screen_rect)
            && self.window_screen_rect == Some(window_screen_rect)
            && self.screen_info == screen_info
        {
            return;
        }
        self.view_screen_rect = Some(view_screen_rect);
        self.window_screen_rect = Some(window_screen_rect);
        self.screen_info = screen_info;
        for host in self.frame_tree.distinct_local_roots() {
            if !host.crashed {
                host.handle.send(RendererMsg::UpdateScreenRects {
                    view_screen_rect,
                    window_screen_rect,
                    screen_info,
                });
            }
        }
    }

    /// `WebContentsImpl::WasHidden`: another tab is shown instead.
    pub fn was_hidden(&mut self) {
        self.visible = false;
        self.refuse_clipboard_read();
        self.exit_fullscreen();
        if self.devtools_sessions.is_empty() && self.dialogs.tab_hidden() {
            self.post(ContentsEvent::JavaScriptDialogChanged);
        }
        // Hidden tabs stop producing compositor frames, so clear any in-flight
        // resize backpressure and deliver the latest desired size immediately.
        self.resize_ack_pending = None;
        if let Some((viewport_size, device_scale_factor)) = self.desired_resize.take() {
            self.apply_resize_now(viewport_size, device_scale_factor);
        }
        for host in self.frame_tree.distinct_local_roots() {
            if !host.crashed {
                host.handle.send(RendererMsg::WasHidden);
            }
        }
    }

    /// `WebContentsImpl::WasShown`.
    pub fn was_shown(&mut self) {
        self.visible = true;
        for host in self.frame_tree.distinct_local_roots() {
            if !host.crashed {
                host.handle.send(RendererMsg::WasShown);
            }
        }
        if self.dialogs.tab_shown() {
            self.dialog_shown();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Whether this tab currently has an active DOM fullscreen element
    /// (`WebContentsImpl::IsFullscreen`).
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.is_fullscreen()
    }

    /// Exits DOM fullscreen across the entire active frame chain
    /// (`WebContentsImpl::ExitFullscreen`). Called when the user presses
    /// `Escape`, switches tabs, or exits OS fullscreen.
    pub fn exit_fullscreen(&mut self) {
        let transition = self.fullscreen.exit_all();
        self.apply_fullscreen_transition(transition);
    }

    /// `RenderWidgetHostImpl::SetFocus`: the page takes or loses the
    /// system's focus; every live local root hears of changes only.
    pub fn set_focus(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            if !focused {
                self.refuse_clipboard_read();
            }
            for host in self.frame_tree.distinct_local_roots() {
                if !host.crashed {
                    host.handle.send(RendererMsg::SetFocus(focused));
                }
            }
        }
    }

    pub fn has_focus(&self) -> bool {
        self.focused
    }

    /// The browser-authoritative focused frame for this tab
    /// (`FrameTree::focused_frame_tree_node_id_`).
    pub fn focused_frame(&self) -> FrameTreeNodeId {
        self.frame_tree.focused_frame()
    }

    /// Updates the tab's authoritative focused frame to `target` and
    /// synchronizes every affected live local root via
    /// `RendererMsg::SetFocusedFrame` (skipping `skip_local_root` when that
    /// renderer already applied the transition locally).
    pub(crate) fn set_focused_frame(
        &mut self,
        target: FrameTreeNodeId,
        skip_local_root: Option<LocalFrameToken>,
        force_sync: bool,
    ) {
        if !self.frame_tree.contains(target) {
            return;
        }
        let live_roots = self.frame_tree.live_current_local_roots();
        let previous: Vec<(LocalFrameToken, FocusedFrameTarget)> = if force_sync {
            Vec::new()
        } else {
            live_roots
                .iter()
                .map(|host| {
                    (
                        host.local_root,
                        self.frame_tree
                            .focused_target_for_local_root(host.local_root),
                    )
                })
                .collect()
        };
        if !self.frame_tree.set_focused_frame(target) {
            return;
        }
        for host in live_roots {
            if Some(host.local_root) == skip_local_root {
                continue;
            }
            let next = self
                .frame_tree
                .focused_target_for_local_root(host.local_root);
            let changed = force_sync
                || previous
                    .iter()
                    .find(|&&(root, _)| root == host.local_root)
                    .is_none_or(|&(_, old)| old != next);
            if changed {
                host.handle
                    .send(RendererMsg::SetFocusedFrame { target: next });
            }
        }
    }

    /// The dropdown the renderer asked for closed (Chromium's
    /// `PopupMenuHelper` answering the `PopupMenuClient`).
    pub fn popup_menu_closed(&mut self, result: protocol::renderer::PopupMenuResult) {
        if let Some(open) = self.popup_root.take() {
            self.answer_popup(open, result);
        }
    }

    /// Tells the local root `root` its dropdown closed with `result`: one
    /// that went since asked nothing any more.
    fn answer_popup(
        &self,
        (root, answer): (LocalFrameToken, Responder<RendererSender>),
        result: protocol::renderer::PopupMenuResult,
    ) {
        if self.frame_tree.live_local_root_host(root).is_some() {
            answer.respond(|id| RendererMsg::PopupMenuClosed { id, result });
        } else {
            answer.forget();
        }
    }

    /// `WebContentsImpl::FocusThroughTabTraversal`: Tab from the toolbar
    /// moved into the page: its first (last, `reverse`) focusable element
    /// takes the focus, traversing across out-of-process subframes if needed.
    pub fn set_initial_focus(&mut self, reverse: bool) {
        if self.is_crashed() {
            return;
        }
        let main_root = self.frame_tree.root_local_token();
        self.start_or_continue_focus_advance(main_root, AdvanceFocusFrom::Parent, reverse, 0, true);
    }

    fn start_or_continue_focus_advance(
        &mut self,
        target_root: LocalFrameToken,
        from: AdvanceFocusFrom,
        reverse: bool,
        hops: u8,
        from_initial: bool,
    ) {
        if hops >= MAX_FOCUS_ADVANCE_HOPS {
            self.finish_focus_advance();
            return;
        }
        let Some(host) = self.frame_tree.live_local_root_host(target_root) else {
            self.finish_focus_advance();
            return;
        };
        let request_id = host.handle.next_request_id();
        self.pending_focus_advance = Some(PendingFocusAdvance {
            request_id,
            renderer: host.renderer_id(),
            target_root,
            hops,
            from_initial,
            reverse,
        });
        let sent = host.handle.try_send(RendererMsg::AdvanceFocus {
            request_id,
            from,
            reverse,
        });
        if sent.is_err() {
            self.focus_advance_target_gone(target_root);
        }
    }

    fn finish_focus_advance(&mut self) {
        self.pending_focus_advance = None;
    }

    /// A cross-process sequential focus traversal is going on: handed to
    /// another frame's renderer, and not yet landed or left the page.
    /// Input isn't held for it, so a test (or automation) that types after
    /// a Tab waits for this too.
    pub fn focus_advance_pending(&self) -> bool {
        self.pending_focus_advance.is_some()
    }

    /// The traversal handed to `target_root` can't go on there (it is gone,
    /// or its renderer failed the request): it goes on past that local
    /// root in its parent's, as if it had found nothing (Chromium's
    /// `RenderFrameProxyHost::AdvanceFocus`, for a target whose renderer is
    /// gone), or ends at the page's top.
    fn focus_advance_target_gone(&mut self, target_root: LocalFrameToken) {
        let Some(pending) = self
            .pending_focus_advance
            .filter(|pending| pending.target_root == target_root)
        else {
            return;
        };
        if target_root != self.frame_tree.root_local_token()
            && self
                .frame_tree
                .parent_local_root_and_proxy(target_root)
                .is_some()
            && pending.hops < MAX_FOCUS_ADVANCE_HOPS
        {
            self.advance_focus_up_from(
                target_root,
                pending.reverse,
                pending.hops,
                pending.from_initial,
            );
        } else {
            self.finish_focus_advance();
        }
    }

    /// `renderer` failed the browser's request `id`: if it is the
    /// traversal's `AdvanceFocus`, the traversal goes on without it.
    fn focus_advance_failed(&mut self, renderer: RendererId, id: u64) {
        if let Some(pending) = self
            .pending_focus_advance
            .filter(|pending| pending.request_id == id && pending.renderer == renderer)
        {
            self.focus_advance_target_gone(pending.target_root);
        }
    }

    fn advance_focus_up_from(
        &mut self,
        child_root: LocalFrameToken,
        reverse: bool,
        hops: u8,
        from_initial: bool,
    ) {
        if child_root == self.frame_tree.root_local_token() {
            self.finish_focus_advance();
            if !from_initial {
                self.post(ContentsEvent::TakeFocus { reverse });
            }
            return;
        }
        if hops < MAX_FOCUS_ADVANCE_HOPS
            && let Some((parent_root, proxy)) =
                self.frame_tree.parent_local_root_and_proxy(child_root)
        {
            self.start_or_continue_focus_advance(
                parent_root,
                AdvanceFocusFrom::Child(proxy),
                reverse,
                hops.saturating_add(1),
                from_initial,
            );
        } else {
            self.finish_focus_advance();
        }
    }

    /// The size the renderer was last told, physical px.
    pub fn viewport_size(&self) -> Size {
        self.visual_properties.viewport_size
    }

    /// The site that WebGL counts for in the page whose local root `local_root` is: the top
    /// page's, as it is that page that the user sees and can close.
    pub fn webgl_site(&self, local_root: LocalFrameToken) -> String {
        let url = self.frame_tree.page_url_at(local_root);
        webgl_blocks::site_of(url.unwrap_or_default())
    }

    /// Updates the latest Viz aggregated hit-test snapshot used by the
    /// browser's cross-process input router.
    pub fn set_hit_test_regions(&mut self, regions: Arc<[AggregatedHitTestRegion]>) {
        self.input_router.set_hit_test_regions(regions);
    }

    /// Configures whether macOS clipboard shortcuts (`Cmd`) are used when
    /// minting single-use clipboard tokens in `InputRouter`.
    pub fn set_mac(&mut self, mac: bool) {
        self.input_router.set_mac(mac);
    }

    /// Delivers the embedder's plain-text clipboard contents in response to
    /// [`ContentsEvent::ReadClipboard`].
    pub fn deliver_clipboard_paste(&mut self, token: ClipboardToken, text: Option<String>) {
        let now = Instant::now();
        let Some(target_root) = self.input_router.take_paste_delivery_target(token, now) else {
            return;
        };
        if let Some(host) = self.frame_tree.live_local_root_host(target_root) {
            let payload = text.as_deref().map(ClipboardPayload::from_utf8_capped);
            if host
                .handle
                .try_send(RendererMsg::DeliverClipboardPaste { token, payload })
                .is_ok()
            {
                return;
            }
        }
        // Not sent (its local root, or its renderer, has gone): done, as
        // one the renderer lets go is.
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        self.input_router
            .on_clipboard_paste_ack(&mut host, target_root, token, now);
    }

    /// `renderer` won't answer its request `id`, if that is the input
    /// router's: a hit test's events go to the local root asked, as when
    /// it is late; a paste delivered counts as done, and the input held
    /// behind it goes on. One answered since is nothing.
    fn input_request_failed(&mut self, renderer: RendererId, id: u64) {
        let renderer_of = |root| {
            self.frame_tree
                .live_local_root_host(root)
                .map(FrameHost::renderer_id)
        };
        let hit_test = self
            .input_router
            .pending_hit_test()
            .filter(|&(root, request)| request == id && renderer_of(root) == Some(renderer));
        let paste = self
            .input_router
            .delivered_paste()
            .filter(|&(root, token)| token.0 == id && renderer_of(root) == Some(renderer));
        if hit_test.is_none() && paste.is_none() {
            return;
        }
        let now = Instant::now();
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        if hit_test.is_some() {
            self.input_router.on_hit_test_unanswered(&mut host, now);
        }
        if let Some((root, token)) = paste {
            self.input_router
                .on_clipboard_paste_ack(&mut host, root, token, now);
        }
    }

    /// Configures the `ASK` hit-test round-trip timeout (`None` disables the
    /// timeout, as used in headless and automation modes).
    pub fn set_ask_timeout(&mut self, timeout: Option<Duration>) {
        self.input_router.set_ask_timeout(timeout);
    }

    /// Enables the default interactive `ASK` hit-test timeout (200 ms) so a
    /// hung renderer cannot stall interactive window input indefinitely.
    pub fn enable_interactive_ask_timeout(&mut self) {
        self.input_router
            .set_ask_timeout(Some(INTERACTIVE_ASK_TIMEOUT));
    }

    /// Expires any overdue `ASK` hit-test round-trip (interactive window mode).
    pub fn tick_input_router(&mut self) {
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        self.input_router.tick_timeout(&mut host, Instant::now());
    }

    /// Deadline of the active `ASK` hit-test round-trip when a timeout is
    /// configured, so interactive event loops can wake up when it expires.
    pub fn next_ask_deadline(&self) -> Option<Instant> {
        self.input_router.next_ask_deadline()
    }

    /// What the tab waits for of its renderers: by renderer, what, and
    /// since when (Chromium's hang monitor's timers).
    fn hang_waits(&self) -> impl Iterator<Item = (RendererId, Overdue, Instant)> + '_ {
        let input = self.input_router.ack_waits().filter_map(|(root, since)| {
            let host = self.frame_tree.live_local_root_host(root)?;
            Some((host.handle.id(), Overdue::Input, since))
        });
        let commits = self
            .frame_tree
            .commit_waits()
            .map(|(renderer, since)| (renderer, Overdue::Commit, since));
        input.chain(commits)
    }

    /// Works out, at `now`, what of the tab's its renderers have left
    /// unanswered past the deadline: each that has something doesn't
    /// respond till that answer comes (or its script pauses). Whether that
    /// changed why one isn't responding.
    pub fn check_responsiveness(&self, hosts: &mut RenderProcessHosts, now: Instant) -> bool {
        let mut overdue: Vec<(RendererId, Overdue)> = Vec::new();
        for (renderer, kind, since) in self.hang_waits() {
            let Some(from) = hosts.counted_from(renderer, since) else {
                continue;
            };
            if now.saturating_duration_since(from) >= hosts.hang_timeouts().of(kind)
                && !overdue.contains(&(renderer, kind))
            {
                overdue.push((renderer, kind));
            }
        }
        hosts.set_overdue_of(self.tab, &overdue)
    }

    /// When the next of the tab's waits not yet overdue will be, for the
    /// event loop to wake then and [`check_responsiveness`].
    ///
    /// [`check_responsiveness`]: Self::check_responsiveness
    pub fn next_hang_deadline(&self, hosts: &RenderProcessHosts) -> Option<Instant> {
        self.hang_waits()
            .filter(|&(renderer, kind, _)| !hosts.is_overdue(renderer, self.tab, kind))
            .filter_map(|(renderer, kind, since)| {
                hosts
                    .counted_from(renderer, since)?
                    .checked_add(hosts.hang_timeouts().of(kind))
            })
            .min()
    }

    /// Notifies this tab that the pointer left its web view (into browser
    /// chrome, a popup, another tab, or outside the OS window), synthesizing
    /// `InputEvent::MouseLeave` for whichever local root was hovered.
    pub fn pointer_left(&mut self) {
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        self.input_router.pointer_left(&mut host);
    }

    /// Returns the CSS viewport size of `root`, if it is a live local root with
    /// non-empty visual properties.
    fn local_root_viewport_css(&self, root: LocalFrameToken) -> Option<SizeF> {
        let vp = if root == self.frame_tree.root_local_token() {
            self.visual_properties
        } else {
            self.frame_tree
                .live_local_root_host(root)?
                .visual_properties?
        };
        visual_properties_viewport_css(vp)
    }

    /// Whether `navigation_id` is the latest committed navigation of this tab's
    /// main frame, sent by its owning renderer and (when routed) main local
    /// root. Used by embedders to gate `DidFinishLoad` and `ReftestWaitEnded`.
    pub fn is_verified_main_navigation(
        &self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        navigation_id: u64,
    ) -> bool {
        self.frame_tree
            .is_committed_main_navigation(renderer, local_root, navigation_id)
    }

    /// Verifies that a main-frame-only message (`UpdateTitle`, `RequestClose`,
    /// `RequestFocus`) came from this tab's main local root. Terminates a renderer whose live non-main local root spoofs
    /// a main-frame-only message while silently ignoring retired/racing roots.
    fn verify_main_local_root(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
    ) -> bool {
        if let Some(routed) = local_root {
            if renderer == self.main_handle().id() && routed == self.frame_tree.root_local_token() {
                return true;
            }
            if self.frame_tree.live_local_root_host(routed).is_some() {
                self.received_bad_message_from(hosts, renderer, BadMessageReason::UnknownLocalRoot);
            }
            return false;
        }
        renderer == self.main_handle().id()
    }

    /// The cursor currently active for this tab, managed per local root
    /// (`content::CursorManager`).
    pub fn cursor(&self) -> CursorType {
        if self.is_crashed() {
            return CursorType::Pointer;
        }
        self.input_router.cursor(self.frame_tree.root_local_token())
    }

    /// Current focused local root's text input and IME state, with `caret_rect`
    /// mapped into this tab's CSS coordinates (for OOPIFs as well as the main
    /// frame). Returns default (not editable, IME disabled) when crashed.
    pub fn text_input_state(&self) -> TextInputState {
        if self.is_crashed() {
            return TextInputState::default();
        }
        let focused = self.frame_tree.focused_local_root();
        let state = self
            .text_input_states
            .get(&focused)
            .copied()
            .unwrap_or_default()
            .sanitized();
        let tab_viewport = visual_properties_viewport_css(self.visual_properties);
        let caret_rect = state.caret_rect.and_then(|rect| {
            let host = WebContentsInputHost {
                tab: self.tab,
                frame_sink_client_id: self.frame_sink_client_id,
                frame_tree: &self.frame_tree,
                main_visual_properties: self.visual_properties,
                on_event: &self.launch.on_event,
            };
            let mapped = self
                .input_router
                .local_root_rect_in_tab(&host, focused, rect)?;
            crate::renderer_claim::clamp_rect_to_viewport(mapped, tab_viewport)
        });
        TextInputState {
            editable: state.editable,
            ime_enabled: state.ime_enabled,
            caret_rect,
        }
    }

    /// `RenderWidgetHostInputEventRouter` / `RenderWidgetHostImpl`: routes an
    /// input event from tab CSS coordinates to the target local root (via
    /// Viz's hit-test snapshot or an async `HitTestAt` round-trip when `ASK`
    /// is set). In flight until acknowledged (`input_in_flight`).
    pub fn forward_input_event(&mut self, event: InputEvent) {
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        // The page doesn't hear what the user does to a dialog in front of
        // it (Chromium's `ShouldIgnoreInputEvents`); with none there, its
        // script hears it once it goes on.
        if self.dialogs.embedder_shows().is_some() || self.external_protocols.dialog().is_some() {
            return self.input_router.ignore_input_event(&mut host, &event);
        }
        // Not what the renderer says the user did: one taken over would say
        // it as often as it likes. Nor scrolling, or the pointer's moves
        // (Chromium's `ExternalProtocolObserver`).
        if matches!(
            &event,
            InputEvent::MouseDown { .. } | InputEvent::Key(KeyboardEvent { down: true, .. })
        ) {
            self.external_protocols.handler.permit_launch();
        }
        self.input_router
            .forward_input_event(&mut host, event, Instant::now());
    }

    /// How many input events across all local roots (including events queued
    /// behind an unresolved `ASK` query) have yet to be acknowledged.
    pub fn input_in_flight(&self) -> u32 {
        self.input_router.input_in_flight()
    }

    fn on_local_root_gone(&mut self, dead: LocalFrameToken) {
        self.devtools_sessions_after(dead);
        self.text_input_states.remove(&dead);
        if self.selection_owner == Some(dead) {
            self.selection_owner = None;
        }
        // What WebDriver asked it goes unanswered: the embedder decides
        // what goes again.
        let webdriver_dropped = &mut self.webdriver_dropped;
        self.webdriver_asked.retain(|_, (asked, asking)| {
            if asked.root != dead {
                return true;
            }
            webdriver_dropped.push(asking.command());
            false
        });
        // Its select's dropdown goes with it.
        if let Some((_, answer)) = self.popup_root.take_if(|(root, _)| *root == dead) {
            answer.forget();
            self.popup_menu = None;
            self.popup_menu_hidden = true;
        }
        {
            let mut host = WebContentsInputHost {
                tab: self.tab,
                frame_sink_client_id: self.frame_sink_client_id,
                frame_tree: &self.frame_tree,
                main_visual_properties: self.visual_properties,
                on_event: &self.launch.on_event,
            };
            self.input_router
                .on_local_root_gone(&mut host, dead, Instant::now());
        }
        self.focus_advance_target_gone(dead);
    }

    fn reset_input_router(&mut self) {
        self.pending_focus_advance = None;
        self.text_input_states.clear();
        self.selection_owner = None;
        let mut host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        self.input_router.on_all_local_roots_gone(&mut host);
    }

    /// Whether `frame` (the main frame if `None`) currently lives in a
    /// non-main local root (an out-of-process subframe whose viewport size and
    /// Viz hit-test regions are synchronized asynchronously from its embedder).
    pub fn is_subframe_local_root_for_webdriver(&self, frame: Option<&str>) -> bool {
        webdriver_router::target(&self.frame_tree, frame)
            .is_ok_and(|target| target.root != self.frame_tree.root_local_token())
    }

    /// Hands WebDriver's `command` to the renderer the document of the
    /// frame `frame` is in (the frame's id, as `take_webdriver_replies`
    /// gives one; the main frame if none); only with
    /// `RendererFlags::automation`. Its answer comes by
    /// [`Self::take_webdriver_replies`] with the same `request_id`, or the
    /// id by [`Self::take_webdriver_dropped`] or
    /// [`Self::take_webdriver_failed`]. An error for a frame that has
    /// gone: nothing was sent. A crashed tab's command waits for its next
    /// renderer, which gets it as one dropped.
    pub fn webdriver(
        &mut self,
        request_id: u64,
        frame: Option<&str>,
        command: WebDriverCommand,
    ) -> Result<(), WebDriverError> {
        let target = webdriver_router::target(&self.frame_tree, frame)?;
        let placed = webdriver_router::placed(&command);
        let command = webdriver_router::command_in(&self.frame_tree, &target, command)?;
        let handle = if target.root == self.frame_tree.root_local_token() {
            self.main_handle()
        } else {
            &self
                .frame_tree
                .live_local_root_host(target.root)
                .ok_or_else(|| WebDriverError::new(ErrorKind::NoSuchWindow, "the frame has gone"))?
                .handle
        };
        let id = handle.next_request_id();
        let sent = if self.is_crashed() {
            Ok(())
        } else {
            handle.try_send(RendererMsg::WebDriver {
                request_id: id,
                frame: target.frame,
                command,
            })
        };
        match sent {
            Ok(()) => {
                self.webdriver_asked.insert(
                    (target.renderer, id),
                    (
                        AskedOf {
                            renderer: target.renderer,
                            root: target.root,
                            placed,
                        },
                        Asking::Command(request_id),
                    ),
                );
            }
            Err(error) => self.webdriver_failed.push((request_id, error.into())),
        }
        Ok(())
    }

    /// Generates a W3C Reporting API §6 WebDriver test report in `frame` (the
    /// top-level frame if `None`): queues the report to the frame's
    /// `Reporting-Endpoints` group (default `"default"`), delivers it to the
    /// frame's renderer for `ReportingObserver`s, and posts
    /// [`ContentsEvent::TestReportDelivered`] once buffered.
    pub fn generate_test_report(
        &mut self,
        hosts: &RenderProcessHosts,
        caller_request_id: u64,
        frame: Option<&str>,
        message: String,
        group: Option<String>,
    ) -> Result<(), WebDriverError> {
        let node = webdriver_router::target_node(&self.frame_tree, frame)?;
        let (renderer, local_token, local_root) = {
            let host = self.frame_tree.host(node).ok_or_else(|| {
                WebDriverError::new(ErrorKind::NoSuchWindow, "the frame has gone")
            })?;
            (host.renderer_id(), host.local_token, host.local_root)
        };
        let raw_url = self.frame_tree.url(node).unwrap_or("about:blank");
        let stripped_url = url::Url::parse(raw_url)
            .map(|parsed| site::reporting::strip_url_for_reporting(&parsed))
            .unwrap_or_default();

        if let Some((loader_renderer, loader_id)) = self.frame_tree.current_loader(node)
            && let Some(source_id) = hosts
                .host_by_id(loader_renderer)
                .and_then(|host| host.loader_params(loader_id))
                .and_then(|params| params.reporting_source)
        {
            let endpoint = group.unwrap_or_else(|| "default".to_owned());
            self.partition.network().queue_report(
                source_id,
                net::QueuedReport {
                    endpoint,
                    report_type: "test".to_owned(),
                    url: stripped_url.clone(),
                    body_json: net::encode_test_report_body(&message),
                },
            );
        }

        let report_type = protocol::reporting::BoundedReportType::try_new("test")
            .map_err(|_| WebDriverError::new(ErrorKind::InvalidArgument, "report type too long"))?;
        let url = protocol::reporting::BoundedReportUrl::try_new(stripped_url)
            .map_err(|_| WebDriverError::new(ErrorKind::InvalidArgument, "report URL too long"))?;
        let bounded_message = protocol::reporting::BoundedReportBodyJson::try_new(message)
            .map_err(|_| {
                WebDriverError::new(ErrorKind::InvalidArgument, "test report message too long")
            })?;
        let report = protocol::reporting::WireDeliveredReport {
            report_type,
            url,
            body: protocol::reporting::WireReportBody::Test {
                message: bounded_message,
            },
        };

        let handle = if local_root == self.frame_tree.root_local_token() {
            if self.is_crashed() {
                return Err(WebDriverError::new(
                    ErrorKind::NoSuchWindow,
                    "the tab has crashed",
                ));
            }
            self.main_handle()
        } else {
            &self
                .frame_tree
                .live_local_root_host(local_root)
                .ok_or_else(|| WebDriverError::new(ErrorKind::NoSuchWindow, "the frame has gone"))?
                .handle
        };
        let id = handle.next_request_id();
        handle
            .try_send(RendererMsg::DeliverReport {
                request_id: Some(id),
                target: protocol::reporting::ReportTarget::Frame(local_token),
                report,
            })
            .map_err(|_| {
                WebDriverError::new(ErrorKind::NoSuchWindow, "the frame's renderer has gone")
            })?;
        self.report_deliveries
            .insert((renderer, id), caller_request_id);
        Ok(())
    }

    fn report_delivery_failed(&mut self, renderer: RendererId, id: u64) {
        if let Some(caller_id) = self.report_deliveries.remove(&(renderer, id)) {
            self.post(ContentsEvent::TestReportDelivered {
                request_id: caller_id,
                ok: false,
            });
        }
    }

    /// The document of `loader` is gone: what is kept for it goes too.
    fn forget_loader(hosts: &RenderProcessHosts, renderer: RendererId, loader: u64) {
        if let Some(host) = hosts.host_by_id(renderer) {
            host.destroy_loader_reporting_source(loader);
            host.forget_media_urls(loader);
        }
    }

    /// The answers to [`Self::webdriver`]'s commands since last asked,
    /// each with its request's id.
    pub fn take_webdriver_replies(&mut self) -> Vec<(u64, Result<WebDriverValue, WebDriverError>)> {
        std::mem::take(&mut self.webdriver_replies)
    }

    /// The commands whose frame's documents left the renderer asked (the
    /// frame went to another, the tab's renderer was replaced, or the
    /// frame's renderer ended) before it answered, since last asked: it
    /// answers nothing more.
    pub fn take_webdriver_dropped(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.webdriver_dropped)
    }

    /// The commands that failed since last asked, and why: the renderer
    /// let one go unanswered (its local root went as it was asked), or
    /// refused its answer (longer than a message may be), or had gone
    /// (the main frame's crashed), or the command wasn't sent (the channel
    /// refused it); or the place of its answer was asked as the tab's
    /// renderer was replaced ([`RequestFailure::Dropped`]).
    pub fn take_webdriver_failed(&mut self) -> Vec<(u64, RequestFailure)> {
        std::mem::take(&mut self.webdriver_failed)
    }

    /// Where WebDriver's command `request_id` (or the place of its answer)
    /// is on its way: the renderer asked, and its number of the request,
    /// for a test standing in for that renderer.
    pub fn webdriver_request(&self, request_id: u64) -> Option<(RendererId, u64)> {
        self.webdriver_asked
            .iter()
            .find(|(_, (_, asking))| asking.command() == request_id)
            .map(|(&key, _)| key)
    }

    /// `renderer` won't answer its WebDriver request `id`, for `reason`:
    /// the command it is for fails. One answered, or dropped, since is
    /// nothing.
    fn webdriver_request_failed(&mut self, renderer: RendererId, id: u64, reason: RequestFailure) {
        if let Some((_, asking)) = self.webdriver_asked.remove(&(renderer, id)) {
            self.webdriver_failed.push((asking.command(), reason));
        }
    }

    /// A renderer's answer to a WebDriver command: taken from the one
    /// asked alone (one replaced since may still answer; another has no
    /// business to), its frames named as the driver does and its place put
    /// in the tab's viewport ([`Self::webdriver_place`]).
    fn on_webdriver_reply(
        &mut self,
        renderer: RendererId,
        sender_root: LocalFrameToken,
        request_id: u64,
        result: &Result<WebDriverValue, WebDriverError>,
    ) {
        let key = (renderer, request_id);
        if self
            .webdriver_asked
            .get(&key)
            .is_none_or(|(asked, _)| asked.root != sender_root)
        {
            return;
        }
        let Some((asked, asking)) = self.webdriver_asked.remove(&key) else {
            return;
        };
        let request_id = match asking {
            Asking::Command(request_id) => request_id,
            // Where a frame is in the one asked: the place goes on from there.
            Asking::Place(placing) => {
                self.webdriver_placed(placing, &asked, result);
                return;
            }
        };
        let result = result
            .clone()
            .and_then(|value| webdriver_router::value_out(&self.frame_tree, &asked, value));
        // The main frame's places are the tab's already.
        let place = result
            .as_ref()
            .ok()
            .filter(|_| {
                asked.placed != Placed::Nothing && asked.root != self.frame_tree.root_local_token()
            })
            .and_then(|value| webdriver_router::place_of(value, asked.placed));
        match (place, result) {
            (Some(place), Ok(value)) => {
                self.webdriver_place(request_id, value, asked.placed, place, asked.root);
            }
            (_, result) => self.webdriver_replies.push((request_id, result)),
        }
    }

    /// The answer to where the frame `placing`'s place is in is, in the
    /// frame `asked` embedding it: the place goes on from there.
    fn webdriver_placed(
        &mut self,
        placing: Placing,
        asked: &AskedOf,
        result: &Result<WebDriverValue, WebDriverError>,
    ) {
        let frame = result.clone().and_then(|value| {
            webdriver_router::place_of(&value, Placed::Rect).ok_or_else(|| {
                WebDriverError::new(ErrorKind::ElementNotInteractable, "the frame has no box")
            })
        });
        match frame {
            Ok(frame) => self.webdriver_place(
                placing.request_id,
                placing.value,
                placing.placed,
                placing.place.offset(frame.x, frame.y),
                asked.root,
            ),
            Err(e) => self.webdriver_replies.push((placing.request_id, Err(e))),
        }
    }

    /// `value` is `request_id`'s answer once its place `place`, in local
    /// root `root`'s viewport, is in the tab's: there for the main frame's;
    /// else the renderer of the frame embedding `root`'s is asked where
    /// that frame is, and the place goes on from its answer.
    fn webdriver_place(
        &mut self,
        request_id: u64,
        value: WebDriverValue,
        placed: Placed,
        place: RectF,
        root: LocalFrameToken,
    ) {
        if root == self.frame_tree.root_local_token() {
            self.webdriver_replies
                .push((request_id, Ok(webdriver_router::placed_at(value, place))));
            return;
        }
        let Some((parent_root, proxy, host)) = self
            .frame_tree
            .parent_local_root_and_proxy(root)
            .and_then(|(parent_root, proxy)| {
                let host = self.frame_tree.live_local_root_host(parent_root)?;
                Some((parent_root, proxy, host))
            })
        else {
            self.webdriver_replies.push((
                request_id,
                Err(WebDriverError::new(
                    ErrorKind::NoSuchWindow,
                    "the frame has gone",
                )),
            ));
            return;
        };
        let renderer = host.renderer_id();
        let id = host.handle.next_request_id();
        let sent = host.handle.try_send(RendererMsg::WebDriver {
            request_id: id,
            frame: None,
            command: WebDriverCommand::RemoteFrameViewport {
                remote: proxy.to_string(),
            },
        });
        match sent {
            Ok(()) => {
                self.webdriver_asked.insert(
                    (renderer, id),
                    (
                        AskedOf {
                            renderer,
                            root: parent_root,
                            placed: Placed::Nothing,
                        },
                        Asking::Place(Placing {
                            request_id,
                            value,
                            placed,
                            place,
                        }),
                    ),
                );
            }
            Err(error) => self.webdriver_failed.push((request_id, error.into())),
        }
    }

    /// Attaches a DevTools session of the browser's to the page
    /// (`RendererMsg::DevToolsAttach`): the commands it can't answer go
    /// there, in this renderer and each one after, which goes on where the
    /// one before was.
    pub fn devtools_attach(&mut self, session: &str) {
        self.devtools_sessions.retain(|known| known.id != session);
        let attachment = self.main_handle().attach_devtools_session();
        self.devtools_sessions.push(DevToolsSession {
            id: session.to_owned(),
            frame: None,
            state: None,
            attachment: Some(attachment),
            url_breakpoints: BrowserUrlBreakpoints::default(),
        });
        self.main_handle().send(RendererMsg::DevToolsAttach {
            session: session.to_owned(),
            state: None,
        });
    }

    /// The frames of the tab that are DevTools targets of their own: each
    /// whose document is in another renderer than its parent's (a local
    /// root that isn't the main frame's), parents before their children.
    pub fn frame_targets(&self) -> Vec<FrameTarget> {
        let tree = &self.frame_tree;
        let is_target = |node: FrameTreeNodeId| {
            node != tree.root()
                && tree
                    .host(node)
                    .is_some_and(|host| host.is_local_root() && !host.crashed)
        };
        let id_of = |node| tree.devtools_token(node).map(|token| token.to_string());
        let mut targets = Vec::new();
        let mut below = vec![tree.root()];
        while let Some(node) = below.pop() {
            below.extend(tree.children(node).iter().rev().copied());
            if !is_target(node) {
                continue;
            }
            let parent = std::iter::successors(tree.parent(node), |&at| tree.parent(at))
                .find(|&above| is_target(above))
                .and_then(id_of);
            if let Some(id) = id_of(node) {
                targets.push(FrameTarget {
                    id,
                    parent,
                    parent_frame: tree.parent(node).and_then(id_of),
                    url: tree.url(node).unwrap_or("about:blank").to_owned(),
                });
            }
        }
        targets
    }

    /// Attaches a DevTools session to the frame `frame` (a
    /// [`FrameTarget`]'s id), in the renderer its document is in: `false`
    /// if it is no such frame now. It goes on in the frame's next renderer
    /// while the frame is a target, and ends when it isn't
    /// ([`Self::take_devtools_ended`]).
    pub fn devtools_attach_frame(&mut self, session: &str, frame: &str) -> bool {
        let Some((node, root)) = DevToolsFrameToken::parse(frame)
            .and_then(|token| self.frame_tree.node_of_devtools(token))
            .filter(|&node| node != self.frame_tree.root())
            .and_then(|node| {
                let host = self.frame_tree.host(node)?;
                (host.is_local_root() && !host.crashed).then_some((node, host.local_root))
            })
        else {
            return false;
        };
        self.devtools_sessions.retain(|known| known.id != session);
        let attachment = self.frame_tree.live_local_root_host(root).map(|host| {
            host.handle.send(RendererMsg::DevToolsAttach {
                session: session.to_owned(),
                state: None,
            });
            host.handle.attach_devtools_session()
        });
        self.devtools_sessions.push(DevToolsSession {
            id: session.to_owned(),
            frame: Some((node, root)),
            state: None,
            attachment,
            url_breakpoints: BrowserUrlBreakpoints::default(),
        });
        true
    }

    /// Where `session`'s renderer is: the main frame's, or its frame's
    /// local root's.
    fn devtools_handle(&self, session: &str) -> Option<&RendererHandle> {
        let known = self.devtools_sessions.iter().find(|s| s.id == session)?;
        match known.frame {
            None => Some(self.main_handle()),
            Some((_, root)) => self
                .frame_tree
                .live_local_root_host(root)
                .map(|host| &host.handle),
        }
    }

    /// The session has gone.
    pub fn devtools_detach(&mut self, session: &str) {
        if let Some(handle) = self.devtools_handle(session) {
            handle.send(RendererMsg::DevToolsDetach {
                session: session.to_owned(),
            });
        }
        self.devtools_sessions.retain(|known| known.id != session);
    }

    /// A DevTools command (JSON) for `session`, which its renderer answers
    /// with `RendererHostMsg::DevToolsMessage`; with `interrupt`, while its
    /// script runs. Why it wasn't sent, if it wasn't: the session or its
    /// frame's renderer has gone ([`SendError::Gone`]), or the channel
    /// refused it ([`SendError::Refused`]); no answer comes then.
    pub fn devtools_message(
        &mut self,
        session: &str,
        message: String,
        interrupt: bool,
    ) -> Result<(), SendError> {
        let parsed = BrowserUrlBreakpoints::parse_client_command(&message);
        let handle = self.devtools_handle(session).ok_or(SendError::Gone)?;
        handle.try_send(RendererMsg::DevToolsMessage {
            session: session.to_owned(),
            message,
            interrupt,
        })?;
        if let Some(parsed) = parsed
            && let Some(kept) = self
                .devtools_sessions
                .iter_mut()
                .find(|known| known.id == session)
        {
            kept.url_breakpoints.apply_client_command(parsed);
        }
        Ok(())
    }

    /// Whether the last `RendererHostMsg::DevToolsMessage` processed for this
    /// tab was a reply to a browser-initiated URL breakpoint replay and must
    /// not be forwarded to external DevTools clients.
    pub fn take_last_devtools_message_swallowed(&mut self) -> bool {
        std::mem::take(&mut self.last_devtools_message_swallowed)
    }

    /// Whether `renderer`'s local root `local_root` is where `session` is
    /// attached: what such a renderer says of the session is the session's
    /// (another's isn't passed on).
    pub fn devtools_session_is_at(
        &self,
        session: &str,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
    ) -> bool {
        let Some(sender) = self
            .frame_tree
            .resolve_sender_local_root(renderer, local_root)
        else {
            return false;
        };
        self.devtools_sessions
            .iter()
            .find(|known| known.id == session)
            .is_some_and(|known| match known.frame {
                None => sender == self.frame_tree.root_local_token(),
                Some((_, root)) => sender == root,
            })
    }

    /// The renderer `session` is attached in: its commands on their way
    /// there are that renderer's to answer.
    pub fn devtools_session_renderer(&self, session: &str) -> Option<RendererId> {
        self.devtools_handle(session).map(RendererHandle::id)
    }

    /// The frames' sessions that ended since last asked: their frame is no
    /// target any more (it went, or its document is in its parent's
    /// renderer now).
    pub fn take_devtools_ended(&mut self) -> Vec<String> {
        std::mem::take(&mut self.devtools_ended)
    }

    /// A local root has gone: a session of its frame goes on at the local
    /// root the frame has now, if it is still a frame of a renderer of its
    /// own (Chromium's agent host stays with the frame tree node as its
    /// frame host changes), and ends if not.
    fn devtools_sessions_after(&mut self, dead: LocalFrameToken) {
        let mut ended = Vec::new();
        for session in &mut self.devtools_sessions {
            let Some((node, root)) = session.frame else {
                continue;
            };
            if root != dead {
                continue;
            }
            let next = self
                .frame_tree
                .host(node)
                .filter(|host| host.is_local_root() && !host.crashed && host.local_root != dead);
            match next {
                Some(host) => {
                    session.frame = Some((node, host.local_root));
                    session.attachment = Some(host.handle.attach_devtools_session());
                    host.handle.send(RendererMsg::DevToolsAttach {
                        session: session.id.clone(),
                        state: session.state.clone(),
                    });
                    session.url_breakpoints.replay_to(&session.id, &host.handle);
                }
                None => ended.push(session.id.clone()),
            }
        }
        self.devtools_sessions
            .retain(|session| !ended.contains(&session.id));
        self.devtools_ended.extend(ended);
    }

    /// `UpdateUserActivationState` of `frame`, passed on to the rest of the
    /// frame tree, which its renderer can't reach (Chromium's
    /// `FrameTreeNode::UpdateUserActivationState`; each renderer keeps when
    /// its own windows were activated, and the browser which frames ever
    /// were). `Notify`: each other frame it reaches, in the renderer it is
    /// in, is activated (`FrameTree::reached_by_user_activation`).
    /// `Consume`: every other local root of the tab loses its transient
    /// activation.
    fn update_user_activation(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        frame: LocalFrameToken,
        update: protocol::renderer::UserActivationUpdate,
    ) {
        use protocol::renderer::UserActivationUpdate;
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::UserActivationOfUnknownFrame,
        ) else {
            return;
        };
        let Some(sender_root) = self.frame_tree.host(node).map(|host| host.local_root) else {
            return;
        };
        match update {
            UserActivationUpdate::Notify => {
                for reached in self.frame_tree.reached_by_user_activation(node) {
                    if self.frame_tree.set_user_activated(reached) {
                        self.broadcast_replication_state(hosts, reached);
                    }
                    let Some(host) = self.frame_tree.host(reached) else {
                        continue;
                    };
                    if host.crashed || host.local_root == sender_root {
                        continue;
                    }
                    let frame = host.local_token;
                    if let Some(root) = self.frame_tree.live_local_root_host(host.local_root) {
                        root.handle.send(RendererMsg::UpdateUserActivationState {
                            frame: Some(frame),
                            update,
                        });
                    }
                }
            }
            UserActivationUpdate::Consume => {
                for host in self.frame_tree.live_current_local_roots() {
                    if host.local_root != sender_root {
                        host.handle.send(RendererMsg::UpdateUserActivationState {
                            frame: None,
                            update,
                        });
                    }
                }
            }
        }
    }

    /// Validates that a message from `(renderer, local_root)` names a live
    /// committed frame belonging to that exact local root. Retired tokens
    /// (racing with swap/detach) are ignored; speculative or forged tokens
    /// terminate the offending renderer with `reason`.
    fn resolve_sender_frame(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        frame: LocalFrameToken,
        reason: BadMessageReason,
    ) -> Option<FrameTreeNodeId> {
        match self.frame_tree.lookup_local(renderer, frame) {
            Some(LocalLookup::Current(node)) => {
                let host = self.frame_tree.host(node)?;
                if local_root.is_some_and(|routed| routed != host.local_root) {
                    self.received_bad_message_from(hosts, renderer, reason);
                    return None;
                }
                (!host.crashed).then_some(node)
            }
            Some(LocalLookup::Retired) => None,
            Some(LocalLookup::Speculative(_)) | None => {
                self.received_bad_message_from(hosts, renderer, reason);
                None
            }
        }
    }

    /// Authorizes or rejects `RendererHostMsg::RequestFullscreen`
    /// (`WebContentsImpl::EnterFullscreenModeForTab`).
    fn handle_request_fullscreen(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidFullscreenRequest,
        ) else {
            return;
        };

        let policy_allowed = self.frame_tree.permissions_policy(node).is_some_and(|p| {
            p.is_feature_enabled(site::permissions_policy::PermissionsPolicyFeature::Fullscreen)
        });
        let mut chain = self.frame_tree.ancestors_top_down(node);
        chain.push(node);

        let chain_live = chain.iter().all(|&id| {
            self.frame_tree
                .host(id)
                .is_some_and(|host| !host.crashed)
        }) && chain.windows(2).all(|pair| {
            matches!(*pair, [parent, child] if self.fullscreen_child_token(parent, child).is_some())
        });

        // Nothing of the page's covers the browser's own user interface while
        // its dialog shows (Chromium's `ForSecurityDropFullscreen`).
        let dialog_shown = self.dialogs.shown().is_some();
        if !self.visible || dialog_shown || !policy_allowed || !chain_live {
            if let Some(host) = self.frame_tree.host(node)
                && !host.crashed
            {
                host.handle
                    .send(RendererMsg::FullscreenRejected { request_id, frame });
            }
            return;
        }

        let transition = self.fullscreen.enter(chain, request_id);
        self.apply_fullscreen_transition(transition);
    }

    /// Coordinates `RendererHostMsg::ExitFullscreen` across the active frame
    /// chain (`WebContentsImpl::ExitFullscreenMode`).
    fn handle_exit_fullscreen(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        exits_document: bool,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidFullscreenRequest,
        ) else {
            return;
        };
        let transition = self
            .fullscreen
            .exit_from_renderer(node, request_id, exits_document);
        self.apply_fullscreen_transition(transition);
    }

    /// Coordinates `RendererHostMsg::DidExitFullscreenLocal` when a frame's
    /// fullscreen stack became empty locally (disconnect, adopt, failed async
    /// recheck, or ancestor pop).
    fn handle_did_exit_fullscreen_local(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        frame: LocalFrameToken,
        generation: u64,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidFullscreenRequest,
        ) else {
            return;
        };
        let transition = self.fullscreen.did_exit_local(node, generation);
        self.apply_fullscreen_transition(transition);
    }

    /// Unwinds fullscreen when one or more frames detached, committed a
    /// cross-document navigation, or crashed.
    fn on_fullscreen_frames_gone(&mut self, gone: &[FrameTreeNodeId]) {
        let transition = self.fullscreen.frames_gone(gone);
        self.apply_fullscreen_transition(transition);
        self.dismiss_storage_access_prompt_for_frames(gone);
        if self
            .clipboard_read
            .as_ref()
            .is_some_and(|read| gone.contains(&read.node))
        {
            self.refuse_clipboard_read();
        }
        // The main frame's document goes with every frame of the page.
        if gone.contains(&self.frame_tree.root()) || self.dialogs.is_of_any(gone) {
            self.cancel_javascript_dialog();
        }
    }

    /// Enables or disables interactive [`ContentsEvent::StorageAccessPrompt`]
    /// bubbles on this tab. Disabled by default so headless and automation
    /// callers fail closed immediately instead of stalling on an unanswered
    /// prompt.
    pub fn set_storage_access_prompt_enabled(&mut self, enabled: bool) {
        self.storage_access_prompt_enabled = enabled;
    }

    /// The embedder shows the dialogs script opens
    /// ([`javascript_dialog`](Self::javascript_dialog)), and answers them.
    /// Else, as by default, each is canceled at once, unless DevTools
    /// answers them
    /// ([`set_devtools_handles_dialogs`](Self::set_devtools_handles_dialogs)):
    /// script would wait for an answer that never comes.
    pub fn set_javascript_dialogs_enabled(&mut self, enabled: bool) {
        self.dialogs.enabled = enabled;
    }

    pub fn javascript_dialogs_enabled(&self) -> bool {
        self.dialogs.enabled
    }

    /// Whether a DevTools client has the `Page` domain on at the page
    /// (Chromium's `HasEnabledPageHandlers`): it hears of the dialogs
    /// ([`take_javascript_dialog_events`](Self::take_javascript_dialog_events))
    /// and may answer them. The one open when the last such client goes is
    /// canceled, where the embedder shows none.
    pub fn set_devtools_handles_dialogs(&mut self, handles: bool) {
        if self.dialogs.set_devtools(handles) {
            self.post(ContentsEvent::JavaScriptDialogChanged);
        }
    }

    /// What became of the tab's dialogs since last taken, in order, for the
    /// DevTools clients that hear of them; more comes with each
    /// [`ContentsEvent::JavaScriptDialogChanged`].
    pub fn take_javascript_dialog_events(&mut self) -> Vec<JavaScriptDialogEvent> {
        self.dialogs.take_events()
    }

    /// The dialog to show on the tab, if script has one open
    /// ([`ContentsEvent::JavaScriptDialogChanged`] as that changes).
    pub fn javascript_dialog(&self) -> Option<&JavaScriptDialog> {
        self.dialogs.embedder_shows()
    }

    /// The user, or a DevTools client, closed dialog `id` with `reply`
    /// (Chromium's `HandleJavaScriptDialog`): script goes on with it.
    /// Nothing, if another has taken its place, or it has gone.
    pub fn respond_javascript_dialog(&mut self, id: u64, reply: JavaScriptDialogReply) {
        if self.dialogs.shown().is_some_and(|dialog| dialog.id == id) && self.dialogs.close(reply) {
            self.post(ContentsEvent::JavaScriptDialogChanged);
        }
    }

    /// The dialog script has open, if it has one, is canceled.
    fn cancel_javascript_dialog(&mut self) {
        if self.dialogs.close(JavaScriptDialogReply::Canceled) {
            self.post(ContentsEvent::JavaScriptDialogChanged);
        }
    }

    /// The dialog is on the tab from now on.
    fn dialog_shown(&mut self) {
        self.page_covered();
        self.post(ContentsEvent::JavaScriptDialogChanged);
    }

    /// A dialog is over the page from now on, or the page waits in one.
    fn page_covered(&mut self) {
        // The page's dropdown gives way (Blink's
        // `NotifyPopupOpeningObservers`).
        if let Some(open) = self.popup_root.take() {
            let canceled = protocol::renderer::PopupMenuResult::Canceled { by_press: false };
            self.answer_popup(open, canceled);
            self.popup_menu = None;
            self.popup_menu_hidden = true;
        }
        // Nothing is over the page where only DevTools is asked.
        if self.dialogs.embedder_shows().is_some() || self.external_protocols.dialog().is_some() {
            let mut host = WebContentsInputHost {
                tab: self.tab,
                frame_sink_client_id: self.frame_sink_client_id,
                frame_tree: &self.frame_tree,
                main_visual_properties: self.visual_properties,
                on_event: &self.launch.on_event,
            };
            self.input_router.dialog_shown(&mut host);
        }
    }

    /// Whether a commit in `frame`, which nothing else holds, waits for
    /// script to go on after its dialog (Chromium's
    /// `JavaScriptDialogCommitDeferringCondition`): the page under the dialog
    /// stays what the user is asked about. Not one of the main frame's the
    /// browser or the user asked for, begun before the dialog: that closes
    /// the dialog, whose script would keep the renderer from the commit.
    fn dialog_defers_commit(
        &mut self,
        frame: FrameTreeNodeId,
        renderer_initiated: bool,
        user_gesture: bool,
    ) -> bool {
        if self.dialogs.waiting_renderer().is_none() {
            return false;
        }
        if frame == self.frame_tree.root() && (!renderer_initiated || user_gesture) {
            self.cancel_javascript_dialog();
            return false;
        }
        self.dialogs.held_commit = true;
        true
    }

    /// The hang monitor knows whose script waits in a dialog now, and what
    /// waited for one goes on, unless another is open.
    fn sync_javascript_dialog(&mut self, hosts: &mut RenderProcessHosts, peers: &mut Peers<'_>) {
        let waiting = self.dialogs.waiting_renderer();
        if self.dialogs.told_waiting != waiting {
            self.dialogs.told_waiting = waiting;
            hosts.set_dialog_of(self.tab, waiting);
        }
        if std::mem::take(&mut self.dialogs.held_commit) {
            for (frame, navigation_id) in self.frame_tree.held_navigations() {
                self.commit_held(hosts, peers, frame, navigation_id);
            }
        }
    }

    /// `WebContentsImpl::RunJavaScriptDialog`: script of `renderer`'s
    /// `frame` waits for the user to close `dialog`.
    fn run_modal_dialog(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        dialog: &protocol::renderer::JavaScriptDialog,
    ) {
        let Some(host) = hosts.host_by_id(renderer) else {
            return;
        };
        let route = RequestRoute {
            local_root,
            worker: None,
        };
        let answer = Responder::new(host.sender(), request_id, route);
        let bad = |contents: &mut Self, hosts: &mut RenderProcessHosts, answer, reason| {
            Responder::forget(answer);
            contents.received_bad_message_from(hosts, renderer, reason);
        };
        let node = match self.frame_tree.lookup_local(renderer, frame) {
            Some(LocalLookup::Current(node)) => node,
            // The frame's document is on its way out, or not yet in.
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => {
                return crate::javascript_dialog::canceled(answer);
            }
            None => return bad(self, hosts, answer, BadMessageReason::DialogOfUnknownFrame),
        };
        let frame_root = self.frame_tree.host_local_root_of(node, frame);
        if local_root.is_some() && frame_root != local_root {
            return bad(self, hosts, answer, BadMessageReason::DialogOfUnknownFrame);
        }
        if self.frame_tree.sandbox(node).contains(SandboxFlags::MODALS) {
            return bad(
                self,
                hosts,
                answer,
                BadMessageReason::DialogOfSandboxedFrame,
            );
        }
        // The renderer draws nothing while script waits: the page before
        // isn't to show under its dialog
        // (`ForceFirstFrameAfterNavigationTimeout`).
        if frame_root == Some(self.frame_tree.root_local_token()) {
            self.forget_fallback();
        }
        self.exit_fullscreen();
        let root = self.frame_tree.root();
        let (Some(origin), Some(main_origin)) =
            (self.frame_tree.origin(node), self.frame_tree.origin(root))
        else {
            return crate::javascript_dialog::canceled(answer);
        };
        let origin = origin.clone();
        let same_origin_as_main_frame = origin == *main_origin;
        let devtools_frame = self.frame_tree.devtools_token(node);
        let (true, Some(devtools_frame)) = (self.dialogs.has_handler(), devtools_frame) else {
            return crate::javascript_dialog::canceled(answer);
        };
        self.cancel_javascript_dialog();
        let dialog = JavaScriptDialog {
            id: self.dialogs.next_id(),
            kind: dialog.kind.clone(),
            message: crate::javascript_dialog::normalize_line_breaks(dialog.message.as_str()),
            origin,
            same_origin_as_main_frame,
        };
        let suppressed = match &dialog.kind {
            JavaScriptDialogType::Prompt { .. } => PROMPT_SUPPRESSED,
            JavaScriptDialogType::Alert | JavaScriptDialogType::Confirm => CONFIRM_SUPPRESSED,
        };
        let opener = Opener {
            frame: node,
            devtools_frame,
            renderer,
            url: self.frame_tree.url(node).unwrap_or_default().to_owned(),
        };
        let in_front = self.visible || !self.devtools_sessions.is_empty();
        match self.dialogs.open(dialog, opener, answer, in_front) {
            Opened::Shown => self.dialog_shown(),
            Opened::Waits => {}
            Opened::Suppressed => self.warn_of_dialog(node, suppressed.to_owned()),
        }
    }

    /// `frame`'s console says why a dialog wasn't shown.
    fn warn_of_dialog(&self, frame: FrameTreeNodeId, text: String) {
        if let Some(host) = self.frame_tree.host(frame) {
            host.handle.send(RendererMsg::AddMessageToConsole {
                frame: host.local_token,
                source: protocol::renderer::ConsoleMessageSource::Other,
                level: protocol::renderer::ConsoleMessageLevel::Warning,
                text,
            });
        }
    }

    /// Returns this tab's profile [`ContentSettings`].
    pub fn content_settings(&self) -> &ContentSettings {
        self.partition.content_settings()
    }

    /// Returns the non-opaque schemeful site of the top-level document, if any.
    pub fn top_level_site(&self) -> Option<Site> {
        let origin = self.frame_tree.origin(self.frame_tree.root())?;
        let site = Site::of(origin);
        (!site.is_opaque()).then_some(site)
    }

    /// Lists active (`Allow` / `Deny`) Storage Access entries recorded for the
    /// active top-level document's site, sorted by `embedded_site`.
    pub fn storage_access_entries_for_top_site(&self) -> Vec<StorageAccessEntry> {
        let Some(top_site) = self.top_level_site() else {
            return Vec::new();
        };
        self.partition
            .content_settings()
            .storage_access_entries_for_top_site(&top_site)
    }

    /// Resolves the origin of the WebDriver browsing context named by `frame`
    /// (`None` for the top-level frame, or a child frame's DevTools token).
    pub fn frame_origin_for_webdriver(
        &self,
        frame: Option<&str>,
    ) -> Result<Option<url::Origin>, WebDriverError> {
        let node = match frame {
            None => self.frame_tree.root(),
            Some(id) => protocol::DevToolsFrameToken::parse(id)
                .and_then(|token| self.frame_tree.node_of_devtools(token))
                .ok_or_else(|| {
                    WebDriverError::new(
                        protocol::webdriver::ErrorKind::NoSuchWindow,
                        format!("no frame {id:?}"),
                    )
                })?,
        };
        Ok(self.frame_tree.origin(node).cloned())
    }

    /// Returns `(embedded_site, top_level_site)` if this tab currently has an
    /// unanswered Storage Access prompt.
    pub fn pending_storage_access_prompt(&self) -> Option<(String, String)> {
        self.pending_storage_access_prompt
            .as_ref()
            .map(|p| (p.embedded_site.serialize(), p.top_level_site.serialize()))
    }

    /// Answers the tab's pending [`ContentsEvent::StorageAccessPrompt`], if
    /// any: persists `Allow` (30 days) or `Deny` (permanent) into
    /// [`ContentSettings`], updates live frame/loader state on `Allow`, and
    /// replies to every coalesced waiting renderer. What changed, if
    /// anything did, for every tab of the profile to hear of.
    #[must_use = "every tab of the profile hears of the change"]
    pub fn respond_storage_access_prompt(
        &mut self,
        hosts: &RenderProcessHosts,
        response: StorageAccessPromptResponse,
    ) -> Option<PermissionChange> {
        let pending = self.pending_storage_access_prompt.take()?;
        let granted = match response {
            StorageAccessPromptResponse::Allow => {
                let _ = self.partition.content_settings().set_storage_access(
                    &pending.embedded_site,
                    &pending.top_level_site,
                    StorageAccessDecision::Allow,
                );
                true
            }
            StorageAccessPromptResponse::Deny => {
                let _ = self.partition.content_settings().set_storage_access(
                    &pending.embedded_site,
                    &pending.top_level_site,
                    StorageAccessDecision::Deny,
                );
                false
            }
            StorageAccessPromptResponse::Dismiss => false,
        };
        let top_still_matches = self
            .frame_tree
            .origin(self.frame_tree.root())
            .is_some_and(|origin| Site::of(origin) == pending.top_level_site);
        for waiter in pending.waiters {
            let still_eligible = granted
                && top_still_matches
                && self.frame_tree.host(waiter.node).is_some_and(|host| {
                    !host.crashed
                        && host.renderer_id() == waiter.renderer
                        && host.local_token == waiter.frame
                })
                && self
                    .frame_tree
                    .origin(waiter.node)
                    .is_some_and(|origin| Site::of(origin) == pending.embedded_site)
                && !self
                    .frame_tree
                    .sandbox(waiter.node)
                    .contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION);
            if still_eligible {
                self.activate_frame_storage_access(hosts, waiter.node);
            }
            if let Some(host) = self.frame_tree.host(waiter.node)
                && !host.crashed
                && host.renderer_id() == waiter.renderer
                && host.local_token == waiter.frame
            {
                host.handle.send(RendererMsg::StorageAccessResult {
                    request_id: waiter.request_id,
                    frame: waiter.frame,
                    granted: still_eligible,
                    consume_activation: true,
                });
            }
        }
        self.post(ContentsEvent::StorageAccessPromptDismissed);
        // What was asked was in `Prompt`, which `Deny` looks like to script.
        granted.then_some(PermissionChange::StorageAccess {
            embedded_site: pending.embedded_site,
            top_level_site: pending.top_level_site,
        })
    }

    /// Rejects what waits for the tab's prompt, if one is shown, without an
    /// answer to keep.
    pub fn dismiss_storage_access_prompt(&mut self, hosts: &RenderProcessHosts) {
        // Nothing the user decided: nothing changed.
        let change =
            self.respond_storage_access_prompt(hosts, StorageAccessPromptResponse::Dismiss);
        debug_assert_eq!(change, None);
    }

    /// What `node`'s document is told its permission `name` is.
    fn permission_state(&self, node: FrameTreeNodeId, name: PermissionName) -> PermissionState {
        match name {
            PermissionName::StorageAccess => {
                if node == self.frame_tree.root() {
                    return PermissionState::Granted;
                }
                let (Some(origin), Some(top_site)) =
                    (self.frame_tree.origin(node), self.top_level_site())
                else {
                    return PermissionState::Prompt;
                };
                match self
                    .partition
                    .content_settings()
                    .storage_access_decision(&Site::of(origin), &top_site)
                {
                    StorageAccessDecision::Allow => PermissionState::Granted,
                    // The user's refusal isn't the site's to know (W3C
                    // Storage Access API's permission query algorithm).
                    StorageAccessDecision::Deny | StorageAccessDecision::Prompt => {
                        PermissionState::Prompt
                    }
                }
            }
            PermissionName::ScreenWakeLock | PermissionName::ClipboardWrite => self
                .permission_override(node, name)
                .unwrap_or(PermissionState::Granted),
            PermissionName::ClipboardRead => self
                .permission_override(node, name)
                .unwrap_or(PermissionState::Prompt),
        }
    }

    /// What automation says `node`'s document's permission `name` is, if it
    /// does.
    fn permission_override(
        &self,
        node: FrameTreeNodeId,
        name: PermissionName,
    ) -> Option<PermissionState> {
        self.partition
            .content_settings()
            .permission_override(name, self.frame_tree.origin(node)?)
    }

    /// Answers `RendererHostMsg::QueryPermission`.
    fn handle_query_permission(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        name: PermissionName,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidPermissionQuery,
        ) else {
            return;
        };
        let state = self.permission_state(node, name);
        if let Some(host) = self.frame_tree.host(node)
            && !host.crashed
        {
            host.handle.send(RendererMsg::PermissionStatus {
                request_id,
                frame,
                state,
            });
        }
    }

    /// Whether `node`'s script may use the clipboard, as far as the browser
    /// itself can tell; the renderer has looked at the same first, and knows
    /// better which of the page's documents `has_user_activation`.
    fn clipboard_access(
        &self,
        node: FrameTreeNodeId,
        name: PermissionName,
        feature: PermissionsPolicyFeature,
        has_user_activation: bool,
    ) -> ClipboardAccess {
        let focused = self.frame_tree.focused_frame();
        let at_it = self.visible
            && self.focused
            && (focused == node || self.frame_tree.ancestors_top_down(focused).contains(&node));
        let allowed = self
            .frame_tree
            .permissions_policy(node)
            .is_some_and(|policy| policy.is_feature_enabled(feature));
        let secure = self.frame_tree.policy_container(node).is_web_secure_context;
        if !(at_it && allowed && secure) {
            return ClipboardAccess::Denied;
        }
        match self.permission_override(node, name) {
            Some(PermissionState::Granted) => return ClipboardAccess::Granted,
            Some(PermissionState::Denied) => return ClipboardAccess::Denied,
            Some(PermissionState::Prompt) | None => {}
        }
        match self.input_router.recent_activation(Instant::now()) {
            Some(source) if has_user_activation => ClipboardAccess::Activated(source),
            _ => ClipboardAccess::Denied,
        }
    }

    /// Handles `RendererHostMsg::WriteClipboardText`
    /// (`ClipboardHostImpl::WriteText`).
    #[expect(
        clippy::too_many_arguments,
        reason = "the message's fields and where it came from"
    )]
    fn handle_write_clipboard_text(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
        payload: &ClipboardPayload,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidClipboardRequest,
        ) else {
            return;
        };
        let Ok(text) = payload.clone().into_utf8() else {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::InvalidClipboardRequest,
            );
        };
        let request = ClipboardWriteRequest {
            node,
            frame,
            request_id,
        };
        let access = self.clipboard_access(
            node,
            PermissionName::ClipboardWrite,
            PermissionsPolicyFeature::ClipboardWrite,
            has_user_activation,
        );
        match (access, self.frame_tree.origin(node)) {
            (ClipboardAccess::Granted | ClipboardAccess::Activated(_), Some(origin)) => {
                self.post(ContentsEvent::WriteClipboardText {
                    request,
                    origin: origin.clone(),
                    text,
                });
            }
            (ClipboardAccess::Denied, _) | (_, None) => {
                self.clipboard_text_written(request, false);
            }
        }
    }

    /// Whether the text of a [`ContentsEvent::WriteClipboardText`] is on the
    /// clipboard.
    pub fn clipboard_text_written(&self, request: ClipboardWriteRequest, written: bool) {
        self.answer_frame(
            request.node,
            request.frame,
            RendererMsg::ClipboardTextWritten {
                request_id: request.request_id,
                frame: request.frame,
                written,
            },
        );
    }

    /// Sends `answer` to the document of `node` that asked, if it is still
    /// there.
    fn answer_frame(&self, node: FrameTreeNodeId, frame: LocalFrameToken, answer: RendererMsg) {
        if let Some(host) = self.frame_tree.host(node)
            && !host.crashed
            && host.local_token == frame
        {
            host.handle.send(answer);
        }
    }

    /// Handles `RendererHostMsg::ReadClipboardText`
    /// (`ClipboardHostImpl::ReadText`).
    #[expect(
        clippy::too_many_arguments,
        reason = "the message's fields and where it came from"
    )]
    fn handle_read_clipboard_text(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
        focused: Option<Unverified<RectF>>,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidClipboardRequest,
        ) else {
            return;
        };
        let access = self.clipboard_access(
            node,
            PermissionName::ClipboardRead,
            PermissionsPolicyFeature::ClipboardRead,
            has_user_activation,
        );
        // One question at a time: the reads of the document that asked wait
        // for the same answer, and another document's are refused, as in
        // Firefox and WebKit.
        let waits = match &mut self.clipboard_read {
            _ if access == ClipboardAccess::Denied => false,
            None => true,
            Some(read)
                if read.node == node
                    && read.frame == frame
                    && read.request_ids.len() < MAX_WAITING_CLIPBOARD_READS =>
            {
                read.request_ids.push(request_id);
                return;
            }
            Some(_) => false,
        };
        let (true, Some(origin)) = (waits, self.frame_tree.origin(node).cloned()) else {
            return self.answer_frame(
                node,
                frame,
                RendererMsg::ClipboardText {
                    request_id,
                    frame,
                    result: ClipboardReadResult::Denied,
                },
            );
        };
        let anchor = focused
            .filter(|_| access == ClipboardAccess::Activated(InputSource::Keyboard))
            .and_then(|focused| self.clipboard_anchor(node, focused));
        let id = ClipboardReadId(self.clipboard_read_ids.get_next());
        self.clipboard_read = Some(PendingClipboardRead {
            id,
            node,
            frame,
            request_ids: vec![request_id],
        });
        self.post(ContentsEvent::ReadClipboardText(ClipboardRead {
            id,
            origin,
            granted: access == ClipboardAccess::Granted,
            anchor,
        }));
    }

    /// Where in the tab `focused` is, which `node`'s renderer says what has
    /// the focus takes up in its local root.
    fn clipboard_anchor(&self, node: FrameTreeNodeId, focused: Unverified<RectF>) -> Option<RectF> {
        let local_root = self.frame_tree.host(node)?.local_root;
        let host = WebContentsInputHost {
            tab: self.tab,
            frame_sink_client_id: self.frame_sink_client_id,
            frame_tree: &self.frame_tree,
            main_visual_properties: self.visual_properties,
            on_event: &self.launch.on_event,
        };
        crate::renderer_claim::verify_clipboard_anchor(
            focused,
            self.local_root_viewport_css(local_root),
            |bounds| {
                self.input_router
                    .local_root_rect_in_tab(&host, local_root, bounds)
            },
            visual_properties_viewport_css(self.visual_properties),
        )
    }

    /// Answers the [`ContentsEvent::ReadClipboardText`] numbered `id`, unless
    /// nobody waits for it any more.
    pub fn answer_clipboard_read(&mut self, id: ClipboardReadId, answer: ClipboardReadAnswer) {
        let Some(read) = self.clipboard_read.take_if(|read| read.id == id) else {
            return;
        };
        let result = match answer {
            ClipboardReadAnswer::Text(text) => {
                ClipboardReadResult::Text(ClipboardPayload::from_utf8_capped(&text))
            }
            ClipboardReadAnswer::Denied => ClipboardReadResult::Denied,
            ClipboardReadAnswer::DeniedBySystem => ClipboardReadResult::DeniedBySystem,
        };
        for request_id in read.request_ids {
            self.answer_frame(
                read.node,
                read.frame,
                RendererMsg::ClipboardText {
                    request_id,
                    frame: read.frame,
                    result: result.clone(),
                },
            );
        }
    }

    /// Refuses the clipboard read that waits for the user, if one does: they
    /// turned elsewhere, or its document is going.
    fn refuse_clipboard_read(&mut self) {
        if let Some(id) = self.clipboard_read.as_ref().map(|read| read.id) {
            self.answer_clipboard_read(id, ClipboardReadAnswer::Denied);
            self.post(ContentsEvent::ClipboardReadDismissed);
        }
    }

    /// Which of the profile's origins wrote what is on the clipboard.
    pub fn clipboard_source(&self) -> &ClipboardSource {
        self.partition.clipboard_source()
    }

    /// Tells every frame of this tab `change` is of what its permission is
    /// now. (Firefox's `PermissionDelegateHandler` tells them so too; Chromium
    /// keeps a list of who asked.) A document that came meanwhile has asked
    /// nothing yet, or asks after this.
    pub fn permission_changed(&self, change: &PermissionChange) {
        let names: &[PermissionName] = match change {
            PermissionChange::StorageAccess { .. } => &[PermissionName::StorageAccess],
            PermissionChange::Origin(name, _) => std::slice::from_ref(name),
            PermissionChange::All => PermissionName::ALL,
        };
        if let PermissionChange::StorageAccess { top_level_site, .. } = change
            && self.top_level_site().as_ref() != Some(top_level_site)
        {
            return;
        }
        for node in self.frame_tree.frames() {
            let of_node = match change {
                PermissionChange::StorageAccess { embedded_site, .. } => self
                    .frame_tree
                    .origin(node)
                    .is_some_and(|origin| Site::of(origin) == *embedded_site),
                PermissionChange::Origin(_, changed) => {
                    self.frame_tree.origin(node) == Some(changed)
                }
                PermissionChange::All => true,
            };
            let Some(host) = self.frame_tree.host(node) else {
                continue;
            };
            if !of_node || host.crashed {
                continue;
            }
            for &name in names {
                host.handle.send(RendererMsg::PermissionChanged {
                    frame: host.local_token,
                    name,
                    state: self.permission_state(node, name),
                });
            }
        }
    }

    /// Revokes active per-document Storage Access on every child frame in this
    /// tab matching `(embedded_site, top_level_site)` and updates their
    /// `LoaderParams` immediately.
    pub fn revoke_storage_access_for_site(
        &mut self,
        hosts: &RenderProcessHosts,
        embedded_site: &Site,
        top_level_site: &Site,
    ) {
        for (renderer, loader) in self
            .frame_tree
            .clear_storage_access_for_site(embedded_site, top_level_site)
        {
            if let Some(host) = hosts.host_by_id(renderer) {
                host.set_loader_storage_access(loader, false);
            }
        }
        if self
            .pending_storage_access_prompt
            .as_ref()
            .is_some_and(|p| {
                p.embedded_site == *embedded_site && p.top_level_site == *top_level_site
            })
        {
            self.dismiss_storage_access_prompt(hosts);
        }
    }

    /// Clears active per-document Storage Access across every child frame in
    /// this tab (used when resetting all Storage Access grants).
    pub fn clear_all_storage_access_in_tab(&mut self, hosts: &RenderProcessHosts) {
        for (renderer, loader) in self.frame_tree.clear_all_storage_access() {
            if let Some(host) = hosts.host_by_id(renderer) {
                host.set_loader_storage_access(loader, false);
            }
        }
        if self.pending_storage_access_prompt.is_some() {
            self.dismiss_storage_access_prompt(hosts);
        }
    }

    fn activate_frame_storage_access(&mut self, hosts: &RenderProcessHosts, node: FrameTreeNodeId) {
        self.frame_tree.set_has_storage_access(node, true);
        if let Some((renderer, loader)) = self.frame_tree.current_loader(node)
            && let Some(host) = hosts.host_by_id(renderer)
        {
            host.set_loader_storage_access(loader, true);
        }
    }

    fn dismiss_storage_access_prompt_without_ipc(&mut self) {
        if self.pending_storage_access_prompt.take().is_some() {
            self.post(ContentsEvent::StorageAccessPromptDismissed);
        }
    }

    fn dismiss_storage_access_prompt_for_frames(&mut self, gone: &[FrameTreeNodeId]) {
        if gone.is_empty() || self.pending_storage_access_prompt.is_none() {
            return;
        }
        let root_gone = gone.contains(&self.frame_tree.root());
        if root_gone {
            if let Some(pending) = self.pending_storage_access_prompt.take() {
                for waiter in pending.waiters {
                    if !gone.contains(&waiter.node)
                        && let Some(host) = self.frame_tree.host(waiter.node)
                        && !host.crashed
                        && host.renderer_id() == waiter.renderer
                        && host.local_token == waiter.frame
                    {
                        host.handle.send(RendererMsg::StorageAccessResult {
                            request_id: waiter.request_id,
                            frame: waiter.frame,
                            granted: false,
                            consume_activation: false,
                        });
                    }
                }
                self.post(ContentsEvent::StorageAccessPromptDismissed);
            }
            return;
        }
        let emptied = if let Some(pending) = self.pending_storage_access_prompt.as_mut() {
            pending.waiters.retain(|w| !gone.contains(&w.node));
            pending.waiters.is_empty()
        } else {
            false
        };
        if emptied {
            self.pending_storage_access_prompt = None;
            self.post(ContentsEvent::StorageAccessPromptDismissed);
        }
    }

    /// Answers `RendererHostMsg::HasStorageAccess` from the authoritative
    /// `FrameTree` and `ContentSettings` state.
    fn handle_has_storage_access(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidStorageAccessRequest,
        ) else {
            return;
        };
        let secure = self.frame_tree.policy_container(node).is_web_secure_context;
        let origin = self.frame_tree.origin(node).cloned();
        let top_origin = self.frame_tree.origin(self.frame_tree.root()).cloned();
        let granted = match (secure, origin, top_origin) {
            (true, Some(origin), Some(top_origin)) if origin.is_tuple() => {
                if self.frame_tree.is_first_party_for_cookies(node) {
                    true
                } else {
                    let frame_site = Site::of(&origin);
                    let top_site = Site::of(&top_origin);
                    !top_site.is_opaque()
                        && self.frame_tree.has_storage_access(node)
                        && (frame_site == top_site
                            || self
                                .partition
                                .content_settings()
                                .is_storage_access_allowed(&frame_site, &top_site))
                }
            }
            _ => false,
        };
        if let Some(host) = self.frame_tree.host(node)
            && !host.crashed
        {
            host.handle.send(RendererMsg::StorageAccessResult {
                request_id,
                frame,
                granted,
                consume_activation: false,
            });
        }
    }

    /// Authorizes, prompts, or rejects `RendererHostMsg::RequestStorageAccess`.
    fn handle_request_storage_access(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        request_id: u64,
        frame: LocalFrameToken,
        has_user_activation: bool,
    ) {
        let Some(node) = self.resolve_sender_frame(
            hosts,
            renderer,
            local_root,
            frame,
            BadMessageReason::InvalidStorageAccessRequest,
        ) else {
            return;
        };
        let send_reply = |tree: &FrameTree, granted: bool, consume_activation: bool| {
            if let Some(host) = tree.host(node)
                && !host.crashed
            {
                host.handle.send(RendererMsg::StorageAccessResult {
                    request_id,
                    frame,
                    granted,
                    consume_activation,
                });
            }
        };

        let secure = self.frame_tree.policy_container(node).is_web_secure_context;
        let Some(origin) = self.frame_tree.origin(node).cloned() else {
            send_reply(&self.frame_tree, false, false);
            return;
        };
        if !secure || !origin.is_tuple() {
            send_reply(&self.frame_tree, false, false);
            return;
        }
        if node == self.frame_tree.root() {
            send_reply(&self.frame_tree, true, false);
            return;
        }
        if self
            .frame_tree
            .sandbox(node)
            .contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)
        {
            send_reply(&self.frame_tree, false, false);
            return;
        }
        if self.frame_tree.is_first_party_for_cookies(node) {
            send_reply(&self.frame_tree, true, false);
            return;
        }
        let Some(top_origin) = self.frame_tree.origin(self.frame_tree.root()).cloned() else {
            send_reply(&self.frame_tree, false, false);
            return;
        };
        let frame_site = Site::of(&origin);
        let top_site = Site::of(&top_origin);
        if top_site.is_opaque() {
            send_reply(&self.frame_tree, false, false);
            return;
        }
        // Same-site in a cross-site ancestor chain (A -> B -> A): per W3C
        // Storage Access API §4.2, resolves without user gesture or prompt.
        if frame_site == top_site {
            self.activate_frame_storage_access(hosts, node);
            send_reply(&self.frame_tree, true, false);
            return;
        }

        match self
            .partition
            .content_settings()
            .storage_access_decision(&frame_site, &top_site)
        {
            StorageAccessDecision::Allow => {
                self.activate_frame_storage_access(hosts, node);
                send_reply(&self.frame_tree, true, false);
            }
            StorageAccessDecision::Deny => {
                send_reply(&self.frame_tree, false, false);
            }
            StorageAccessDecision::Prompt => {
                if !has_user_activation || !self.storage_access_prompt_enabled {
                    send_reply(&self.frame_tree, false, false);
                    return;
                }
                let waiter = PendingStorageAccessWaiter {
                    node,
                    renderer,
                    frame,
                    request_id,
                };
                match self.pending_storage_access_prompt.as_mut() {
                    Some(existing)
                        if existing.embedded_site == frame_site
                            && existing.top_level_site == top_site =>
                    {
                        if existing.waiters.len() >= MAX_PENDING_STORAGE_ACCESS_PROMPTS {
                            send_reply(&self.frame_tree, false, false);
                        } else {
                            existing.waiters.push(waiter);
                        }
                    }
                    Some(_) => {
                        send_reply(&self.frame_tree, false, false);
                    }
                    None => {
                        let embedded = frame_site.serialize();
                        let top = top_site.serialize();
                        self.pending_storage_access_prompt = Some(PendingStorageAccessPrompt {
                            embedded_site: frame_site,
                            top_level_site: top_site,
                            waiters: vec![waiter],
                        });
                        self.post(ContentsEvent::StorageAccessPrompt {
                            embedded_site: embedded,
                            top_level_site: top,
                        });
                    }
                }
            }
        }
    }

    /// Resolves the token by which `parent` names its direct child `child`
    /// (`FrameToken::Local` within the same local root, `FrameToken::Remote`
    /// across processes or distinct local roots).
    fn fullscreen_child_token(
        &self,
        parent: FrameTreeNodeId,
        child: FrameTreeNodeId,
    ) -> Option<FrameToken> {
        let parent_host = self.frame_tree.host(parent)?;
        let child_host = self.frame_tree.host(child)?;
        if parent_host.renderer_id() == child_host.renderer_id()
            && parent_host.local_root == child_host.local_root
        {
            Some(FrameToken::Local(child_host.local_token))
        } else {
            let proxy = self.frame_tree.proxy(child, parent_host.renderer_id())?;
            Some(FrameToken::Remote(proxy.token))
        }
    }

    /// Dispatches IPC instructions and optional tab-level notification emitted
    /// by [`FullscreenCoordinator`].
    fn apply_fullscreen_transition(&mut self, transition: FullscreenTransition) {
        for action in transition.actions {
            match action {
                FullscreenAction::EnterTarget {
                    node,
                    request_id,
                    generation,
                } => {
                    if let Some(host) = self.frame_tree.host(node)
                        && !host.crashed
                    {
                        host.handle.send(RendererMsg::EnterFullscreen {
                            generation,
                            frame: host.local_token,
                            target: FullscreenEnterTarget::PendingRequest { request_id },
                        });
                    }
                }
                FullscreenAction::EnterAncestor {
                    node,
                    child,
                    generation,
                } => {
                    if let Some(child_token) = self.fullscreen_child_token(node, child)
                        && let Some(host) = self.frame_tree.host(node)
                        && !host.crashed
                    {
                        host.handle.send(RendererMsg::EnterFullscreen {
                            generation,
                            frame: host.local_token,
                            target: FullscreenEnterTarget::ChildFrame(child_token),
                        });
                    }
                }
                FullscreenAction::Exit {
                    node,
                    request_id,
                    generation,
                    clear_all,
                } => {
                    if let Some(host) = self.frame_tree.host(node)
                        && !host.crashed
                    {
                        host.handle.send(RendererMsg::ExitFullscreen {
                            request_id,
                            generation,
                            frame: host.local_token,
                            clear_all,
                        });
                    }
                }
            }
        }
        if let Some(active) = transition.tab_fullscreen_changed {
            self.post(ContentsEvent::FullscreenChanged(active));
        }
    }

    /// Asks every live unthrottled local root in this tab to commit a frame
    /// showing its current document state and waits until Viz confirms
    /// receiving each participating frame (`ContentsEvent::FrameTokenChanged`),
    /// then posts `ContentsEvent::VisualStateReady` with `request_id` and the
    /// main frame's `frame_token` (`InsertVisualStateCallback` +
    /// `FrameTokenMessageQueue`), for whoever asks, with no flag.
    ///
    /// Runs in converging waves so initial cross-process subframe promotions,
    /// parent-allocated resizes, and nested `A -> B -> C` cascades settle every
    /// participating local root's frame before the callback fires.
    ///
    /// Each local root's request is numbered by its renderer's
    /// [`RendererHandle::next_request_id`]; one that fails is
    /// [`Self::visual_state_failed`].
    pub fn request_visual_state(&mut self, request_id: u64) {
        if self.is_crashed() {
            self.post(ContentsEvent::VisualStateReady {
                request_id,
                frame_token: None,
            });
            return;
        }
        let main_root = self.frame_tree.root_local_token();
        let main_renderer = self.main_handle().id();
        let main_sink = self.main_frame_sink_id();
        let internal_id = self.main_handle().next_request_id();
        let sent = self
            .main_handle()
            .try_send(RendererMsg::RequestVisualState {
                request_id: internal_id,
            });
        let waves_left = self.frame_tree.max_depth().max(2).saturating_add(2);
        self.visual_states.push(PendingVisualState {
            caller_id: request_id,
            waiting: vec![VisualStateWait {
                internal_id,
                local_root: main_root,
                renderer: main_renderer,
                sink: main_sink,
                is_main: true,
                reply: None,
            }],
            synced_roots: HashSet::new(),
            dirty_roots: HashSet::new(),
            main_frame_token: None,
            waves_left,
        });
        if sent.is_err() {
            self.visual_state_failed(main_renderer, internal_id);
        }
    }

    /// `renderer` won't answer its visual-state request `id` (it let the
    /// request go, or it wasn't sent). The main local root's fails its
    /// caller's request ([`ContentsEvent::VisualStateFailed`]): nothing
    /// says what is on the screen. Another local root's is settled as one
    /// that drew no frame, and the waves go on without it, as when its
    /// frame goes (Chromium runs each frame's callback with `false` as its
    /// pipe closes, and the caller sees the main frame's). One answered,
    /// or whose local root went, since is nothing.
    fn visual_state_failed(&mut self, renderer: RendererId, id: u64) {
        let failed = self
            .visual_states
            .iter_mut()
            .enumerate()
            .find_map(|(idx, pending)| {
                let wait = pending.waiting.iter_mut().find(|wait| {
                    wait.internal_id == id && wait.renderer == renderer && wait.reply.is_none()
                })?;
                if !wait.is_main {
                    wait.reply = Some(None);
                }
                Some((idx, wait.is_main, pending.caller_id))
            });
        match failed {
            Some((idx, true, request_id)) => {
                self.visual_states.remove(idx);
                self.post(ContentsEvent::VisualStateFailed { request_id });
            }
            Some((_, false, _)) => self.advance_visual_states(),
            None => {}
        }
    }

    /// Whether any live non-root frame still has a pending navigation, an
    /// uncommitted/speculative commit, or a committed out-of-process document
    /// awaiting its `DidFinishLoad`.
    pub fn has_pending_subframe_loads(&self) -> bool {
        self.frame_tree.has_pending_subframe_loads()
    }

    /// Viz has activated a frame carrying `token` at `local_surface_id` from
    /// `sink` (`HostFrameSinkClient::OnFrameTokenChanged`).
    fn on_frame_token_changed(
        &mut self,
        sink: FrameSinkId,
        token: u64,
        local_surface_id: LocalSurfaceId,
    ) {
        self.viz_frame_tokens
            .entry(sink)
            .and_modify(|seen| *seen = (*seen).max(token))
            .or_insert(token);
        if sink == self.main_frame_sink_id() {
            self.activated_surface = Some(SurfaceId {
                frame_sink_id: sink,
                local_surface_id,
            });
            self.resize_ack_pending.take_if(|pending| {
                local_surface_id.is_same_or_newer_than(&pending.local_surface_id)
            });
        }
        self.advance_visual_states();
    }

    /// Records a renderer's `VisualStateReady` reply for an internal wave id
    /// and advances any visual-state waits whose frames have reached Viz.
    fn on_renderer_visual_state_ready(
        &mut self,
        renderer: RendererId,
        internal_id: u64,
        frame_token: Option<u64>,
    ) {
        let mut matched = false;
        for pending in &mut self.visual_states {
            for wait in &mut pending.waiting {
                if wait.internal_id == internal_id
                    && wait.renderer == renderer
                    && wait.reply.is_none()
                {
                    wait.reply = Some(frame_token);
                    if wait.is_main {
                        pending.main_frame_token = frame_token.or(pending.main_frame_token);
                    }
                    matched = true;
                    break;
                }
            }
            if matched {
                break;
            }
        }
        if matched {
            self.advance_visual_states();
        }
    }

    /// Marks `local_root` as needing another wave in every in-flight
    /// `request_visual_state` (for example after sending updated
    /// `UpdateVisualProperties`, `SetRemoteFrameSurface`, or
    /// `ChildFrameCrashed`).
    fn mark_visual_state_dirty(&mut self, local_root: LocalFrameToken) {
        for pending in &mut self.visual_states {
            pending.dirty_roots.insert(local_root);
        }
    }

    /// Drops any in-flight wave waits and dirty flags for `local_root` because
    /// it crashed, detached, was swapped out, or became throttled / zero-sized.
    fn drop_visual_state_waits_for_local_root(&mut self, local_root: LocalFrameToken) {
        for pending in &mut self.visual_states {
            pending.waiting.retain(|wait| wait.local_root != local_root);
            pending.dirty_roots.remove(&local_root);
        }
    }

    /// Retires wave participants whose renderer replied and whose `frame_token`
    /// Viz has confirmed, launches the next converging wave when needed, and
    /// emits `ContentsEvent::VisualStateReady` for completed requests.
    fn advance_visual_states(&mut self) {
        if self.visual_states.is_empty() {
            return;
        }
        let main_root = self.frame_tree.root_local_token();
        let main_crashed = self.is_crashed();
        let mut completed = Vec::new();
        let mut unsent = Vec::new();
        let mut idx = 0usize;
        while idx < self.visual_states.len() {
            let Some(pending) = self.visual_states.get_mut(idx) else {
                break;
            };
            if main_crashed {
                completed.push((pending.caller_id, None));
                self.visual_states.remove(idx);
                continue;
            }
            let viz_tokens = &self.viz_frame_tokens;
            let mut still_waiting = Vec::with_capacity(pending.waiting.len());
            for wait in pending.waiting.drain(..) {
                let settled = match wait.reply {
                    None => false,
                    Some(None) => true,
                    Some(Some(token)) => viz_tokens
                        .get(&wait.sink)
                        .is_some_and(|&seen| seen >= token),
                };
                if settled {
                    pending.synced_roots.insert(wait.local_root);
                } else {
                    still_waiting.push(wait);
                }
            }
            pending.waiting = still_waiting;
            if !pending.waiting.is_empty() {
                idx = idx.saturating_add(1);
                continue;
            }
            let next_targets: Vec<(
                LocalFrameToken,
                RendererId,
                FrameSinkId,
                RendererHandle,
                bool,
            )> = if pending.waves_left > 0 {
                self.frame_tree
                    .distinct_local_roots()
                    .into_iter()
                    .filter_map(|host| {
                        if host.crashed {
                            return None;
                        }
                        let sink = host.frame_sink_id?;
                        let is_main = host.local_root == main_root;
                        if !is_main {
                            let vp = host.visual_properties?;
                            if vp.throttled
                                || vp.viewport_size.width == 0
                                || vp.viewport_size.height == 0
                            {
                                return None;
                            }
                        }
                        let needs_sync = !pending.synced_roots.contains(&host.local_root)
                            || pending.dirty_roots.contains(&host.local_root);
                        needs_sync.then(|| {
                            (
                                host.local_root,
                                host.renderer_id(),
                                sink,
                                host.handle.clone(),
                                is_main,
                            )
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            if next_targets.is_empty() {
                completed.push((pending.caller_id, pending.main_frame_token));
                self.visual_states.remove(idx);
            } else {
                pending.waves_left = pending.waves_left.saturating_sub(1);
                for (local_root, renderer, sink, handle, is_main) in next_targets {
                    pending.dirty_roots.remove(&local_root);
                    let internal_id = handle.next_request_id();
                    if handle
                        .try_send(RendererMsg::RequestVisualState {
                            request_id: internal_id,
                        })
                        .is_err()
                    {
                        unsent.push((renderer, internal_id));
                    }
                    pending.waiting.push(VisualStateWait {
                        internal_id,
                        local_root,
                        renderer,
                        sink,
                        is_main,
                        reply: None,
                    });
                }
                idx = idx.saturating_add(1);
            }
        }
        for (request_id, frame_token) in completed {
            self.post(ContentsEvent::VisualStateReady {
                request_id,
                frame_token,
            });
        }
        for (renderer, id) in unsent {
            self.visual_state_failed(renderer, id);
        }
    }

    /// Asks every live unthrottled local root in this tab (with
    /// `RendererFlags::web_tests`) for a frame once it has no task and wants
    /// no frame; posts [`ContentsEvent::IdleFrameReady`] once every
    /// participating local root has settled (the test harness's, after input).
    pub fn request_idle_frame(&mut self) {
        if self.is_crashed() {
            self.post(ContentsEvent::IdleFrameReady { frame_token: None });
            return;
        }
        let main_root = self.frame_tree.root_local_token();
        let mut waiting = Vec::new();
        let mut unsent = Vec::new();
        for host in self.frame_tree.live_current_local_roots() {
            let is_main = host.local_root == main_root;
            if !is_main {
                let Some(vp) = host.visual_properties else {
                    continue;
                };
                if vp.throttled || vp.viewport_size.width == 0 || vp.viewport_size.height == 0 {
                    continue;
                }
            }
            let renderer = host.renderer_id();
            let request_id = host.handle.next_request_id();
            if host
                .handle
                .try_send(RendererMsg::RequestIdleFrame { request_id })
                .is_err()
            {
                unsent.push((renderer, request_id));
            }
            waiting.push(IdleFrameWait {
                local_root: host.local_root,
                renderer,
                request_id,
                is_main,
            });
        }
        if waiting.is_empty() {
            self.post(ContentsEvent::IdleFrameReady { frame_token: None });
            return;
        }
        self.idle_frames.push(PendingIdleFrame {
            waiting,
            main_frame_token: None,
        });
        for (renderer, id) in unsent {
            self.idle_frame_failed(renderer, id);
        }
    }

    /// `renderer` won't answer its idle frame request `id` (it let the
    /// request go, or it wasn't sent): the main local root's fails the
    /// call ([`ContentsEvent::IdleFrameFailed`]); another local root's is
    /// settled, as when that local root goes. One answered since is
    /// nothing.
    fn idle_frame_failed(&mut self, renderer: RendererId, id: u64) {
        let failed = self
            .idle_frames
            .iter_mut()
            .enumerate()
            .find_map(|(idx, pending)| {
                let pos = pending
                    .waiting
                    .iter()
                    .position(|wait| wait.request_id == id && wait.renderer == renderer)?;
                let wait = pending.waiting.remove(pos);
                Some((idx, wait.is_main))
            });
        match failed {
            Some((idx, true)) => {
                self.idle_frames.remove(idx);
                self.post(ContentsEvent::IdleFrameFailed);
            }
            Some((_, false)) => self.advance_idle_frames(),
            None => {}
        }
    }

    fn on_renderer_idle_frame_ready(
        &mut self,
        renderer: RendererId,
        request_id: u64,
        frame_token: Option<u64>,
    ) {
        let mut matched = false;
        for pending in &mut self.idle_frames {
            if let Some(pos) = pending
                .waiting
                .iter()
                .position(|wait| wait.request_id == request_id && wait.renderer == renderer)
            {
                let wait = pending.waiting.remove(pos);
                if wait.is_main {
                    pending.main_frame_token = frame_token;
                }
                matched = true;
                break;
            }
        }
        if matched {
            self.advance_idle_frames();
        }
    }

    fn drop_idle_frame_waits_for_local_root(&mut self, local_root: LocalFrameToken) {
        for pending in &mut self.idle_frames {
            pending.waiting.retain(|wait| wait.local_root != local_root);
        }
    }

    fn advance_idle_frames(&mut self) {
        if self.idle_frames.is_empty() {
            return;
        }
        let main_crashed = self.is_crashed();
        let mut completed = Vec::new();
        let mut idx = 0usize;
        while idx < self.idle_frames.len() {
            let done = self
                .idle_frames
                .get(idx)
                .is_some_and(|pending| main_crashed || pending.waiting.is_empty());
            if done {
                let pending = self.idle_frames.remove(idx);
                let token = if main_crashed {
                    None
                } else {
                    pending.main_frame_token
                };
                completed.push(token);
            } else {
                idx = idx.saturating_add(1);
            }
        }
        for frame_token in completed {
            self.post(ContentsEvent::IdleFrameReady { frame_token });
        }
    }

    fn cancel_idle_frames(&mut self) {
        let drained = std::mem::take(&mut self.idle_frames);
        for _ in drained {
            self.post(ContentsEvent::IdleFrameReady { frame_token: None });
        }
    }

    /// Tells every live local root in this tab where the current entry is and
    /// how many there are (`SetHistoryOffsetAndLength`), as of the new entries
    /// of its own it has heard of.
    fn send_history_offset_and_length(&self) {
        let (index, length) = self.controller.offset_and_length();
        for host in self.frame_tree.distinct_local_roots() {
            if !host.crashed {
                let entries_heard = self
                    .entries_heard
                    .get(&host.renderer_id())
                    .copied()
                    .unwrap_or(0);
                host.handle.send(RendererMsg::SetHistoryOffsetAndLength {
                    index,
                    length,
                    entries_heard,
                });
            }
        }
    }

    /// Broadcasts `frame`'s current `FrameReplicationState` to every remote
    /// proxy held in other renderers.
    fn broadcast_replication_state(&self, hosts: &RenderProcessHosts, frame: FrameTreeNodeId) {
        let Some(replication) = self.frame_tree.replication_state(frame) else {
            return;
        };
        for (_, proxy) in self.frame_tree.proxies(frame) {
            if let Some(host) = hosts.host(&proxy.site_instance) {
                host.send_process(RendererMsg::DidUpdateReplicationState {
                    remote: proxy.token,
                    replication: replication.clone(),
                });
            }
        }
    }

    /// The renderer's frame `frame` opens its document's `localStorage` or
    /// `sessionStorage` (`kind`; `RenderFrameHostImpl::BindDomStorage` with
    /// the frame's storage key, which the renderer doesn't say, and this
    /// tab's namespace): the area goes to the requesting renderer as the
    /// answer `request_id` it waits for. A frame that has gone (its iframe
    /// removed or recently swapped as the message came), or has no storage
    /// key, gets none: its request is failed as its responder goes
    /// unanswered (HTML's `SecurityError`, as for no area), as is a bad
    /// one, so the renderer never deadlocks.
    fn open_storage_area(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        frame: LocalFrameToken,
        kind: StorageKind,
        request_id: u64,
    ) {
        let node = match self.frame_tree.lookup_local(renderer, frame) {
            Some(LocalLookup::Current(node)) => Some(node),
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => None,
            None => {
                // Spoofing another renderer's live frame token is a bad
                // message; an unknown token from a detached same-renderer
                // child is given no area.
                if self.frame_tree.node_of_local(frame).is_some() {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::ProcessLockMismatch,
                    );
                }
                None
            }
        };
        let sender = hosts
            .host_by_id(renderer)
            .map_or_else(|| self.main_handle().sender(), RenderProcessHost::sender);
        // Dropped unanswered (a frame with no host, or a bad message), it
        // tells the renderer its call failed.
        let responder = Responder::new(sender, request_id, RequestRoute::default());
        let Some(node) = node else {
            return responder.respond(|request_id| RendererMsg::StorageAreaOpened {
                request_id,
                area: None,
            });
        };
        let Some((site_instance, handle)) = self
            .frame_tree
            .host(node)
            .map(|host| (Rc::clone(&host.site_instance), host.handle.clone()))
        else {
            return;
        };
        let sender = handle.sender();
        let to_renderer: crate::ToRenderer = Arc::new(move |msg| {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = sender.send(None, msg);
        });
        let Some(key) = self.frame_tree.storage_key(node).cloned() else {
            return responder.respond(|request_id| RendererMsg::StorageAreaOpened {
                request_id,
                area: None,
            });
        };
        let lock = hosts
            .host(&site_instance)
            .and_then(RenderProcessHost::site_info);
        let (allowed, requested_label) = (
            site_info::allows_origin(lock, key.origin()),
            crate::frame_tree::serialize_origin(key.origin()),
        );
        if !allowed {
            let lock = lock.cloned();
            return self.lock_mismatch(hosts, renderer, &lock, &requested_label, "a storage area");
        }
        let answer = move |area| {
            responder.try_respond(|request_id| RendererMsg::StorageAreaOpened { request_id, area })
        };
        self.partition.dom_storage().open(
            handle.renderer_id(),
            to_renderer,
            kind,
            self.tab,
            key,
            Box::new(answer),
        );
    }

    /// Applies a message from this tab's main renderer to browser-side state.
    pub fn on_renderer_message(&mut self, hosts: &mut RenderProcessHosts, msg: &RendererHostMsg) {
        let peers = &mut Peers::none();
        let renderer = self.renderer_id();
        let main_root = self.frame_tree.root_local_token();
        self.on_renderer_message_for_root_with(hosts, peers, renderer, Some(main_root), msg);
    }

    /// Applies a message from `renderer` to browser-side state, validating
    /// that every referenced local or remote frame token belongs to `renderer`.
    pub fn on_renderer_message_from(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        msg: &RendererHostMsg,
    ) {
        let peers = &mut Peers::none();
        self.on_renderer_message_for_root_with(hosts, peers, renderer, None, msg);
    }

    /// Applies a message from `renderer` scoped to `local_root` (when known
    /// from [`RenderProcessHosts::route`]) to browser-side state.
    pub fn on_renderer_message_for_root_with(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) {
        self.handle_renderer_message_for_root(hosts, peers, renderer, local_root, msg);
        self.sync_javascript_dialog(hosts, peers);
        self.sync_remote_frame_loading();
        self.sync_remote_main_frame_state(hosts);
    }

    /// `renderer` posts `message` to the window of the frame it knows as
    /// `target`, from its frame `source` of `source_origin`, for
    /// `target_origin` (`RenderFrameProxyHost::RouteMessageEvent`): sent on
    /// to the frame's renderer, unless
    ///
    /// - `source_origin` isn't one `renderer` may speak for (its process
    ///   lock's site, or opaque): a bad message. The origin is the poster's
    ///   as it posted, which only its renderer knows (its document may have
    ///   gone since); the lock is what the browser holds it to;
    /// - `renderer` has no such proxy, or the frame's renderer is gone:
    ///   dropped;
    /// - the frame's document isn't of `target_origin` now: dropped, not to
    ///   show another origin's renderer what wasn't for it (the frame's
    ///   renderer compares again: it may have navigated since).
    ///
    /// The poster is told to the frame's renderer as its proxy there (every
    /// renderer of a tree has one of each frame); none for a poster whose
    /// frame is no more (`LocalLookup::Retired`, or unknown: its message
    /// was on its way as it went).
    #[expect(
        clippy::too_many_arguments,
        reason = "the message's fields, with the renderer it came from"
    )]
    fn route_message_event(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        source: Option<LocalFrameToken>,
        source_origin: &protocol::Unverified<protocol::BoundedUrl>,
        target: RemoteFrameToken,
        target_origin: Option<&protocol::BoundedUrl>,
        message: &protocol::renderer::TransferableMessage,
    ) {
        let resolved_blobs = match message.resolved_blobs_token {
            Some(token) => match self.partition.resolved_blobs().take(token) {
                Some(blobs) => Some(blobs),
                None => {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidBlobRequest,
                    );
                }
            },
            None => None,
        };
        let mut checked_message = message.clone();
        checked_message.resolved_blobs_token = None;
        let source_origin = match crate::renderer_claim::verify_post_message_source_origin(
            source_origin,
            hosts.host_by_id(renderer).and_then(|host| host.site_info()),
        ) {
            Ok(origin) => origin,
            Err(reason) => return self.received_bad_message_from(hosts, renderer, reason),
        };
        if !checked_message.check() {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::InvalidPortMessage,
            );
        }
        // The ports it ships are the poster's to ship (each just exported,
        // given back, or retired in transit), or the renderer isn't to be
        // believed. A stale UI-queued event from a renderer whose IO thread
        // already ran `renderer_gone` is silently ignored.
        let ports = self.partition.ports().clone();
        match ports.claim_checked(renderer, &message.ports) {
            crate::port_router::ClaimResult::Claimed => {}
            crate::port_router::ClaimResult::RendererGone => return,
            crate::port_router::ClaimResult::Bad => {
                return self.received_bad_message_from(
                    hosts,
                    renderer,
                    BadMessageReason::InvalidPortMessage,
                );
            }
        }
        // Where it is delivered: none if it is dropped.
        let delivered = 'deliver: {
            // The frame it is for: one of this tab's, or of another tab of its
            // browsing instance (what opened it, what it opened), whose proxy
            // the poster's renderer has.
            let here = self.frame_tree.node_of_remote(renderer, target);
            let Some((tree, node)) = here.map(|node| (&self.frame_tree, node)).or_else(|| {
                peers.tabs.iter().find_map(|contents| {
                    let node = contents.frame_tree.node_of_remote(renderer, target)?;
                    Some((&contents.frame_tree, node))
                })
            }) else {
                break 'deliver None;
            };
            let Some(host) = tree.host(node).filter(|host| !host.crashed).cloned() else {
                break 'deliver None;
            };
            if target_origin.is_some_and(|target_origin| {
                tree.origin(node).is_none_or(|origin| {
                    !origin.is_tuple()
                        || crate::frame_tree::serialize_origin(origin) != target_origin.as_str()
                })
            }) {
                break 'deliver None;
            }
            let source =
                source.and_then(
                    |source| match self.frame_tree.lookup_local(renderer, source) {
                        Some(LocalLookup::Current(source)) => Some(source),
                        _ => None,
                    },
                );
            // The receiver's renderer is to have the poster's frame, for
            // `event.source` and its answer. Frames of one tree all have each
            // other; a frame of another tab may never have heard of this one
            // (a popup posting to a frame inside the page that opened it, or to
            // that page once it went to another site), so its renderer mirrors
            // this tab now, and what opened it (`RouteMessageEvent` creates the
            // source's proxy and its opener chain on demand).
            if here.is_none()
                && let Some(source) = source
                && self.token_in(source, host.renderer_id()).is_none()
            {
                self.create_opener_proxies(hosts, peers, &host.site_instance);
                let root_opener = self.opener_token_in(peers, host.renderer_id());
                let root_permitted =
                    self.permitted_sandboxed_navigator_token_in(peers, host.renderer_id());
                self.create_proxies_for_site_instance(
                    hosts,
                    &host.site_instance,
                    root_opener,
                    root_permitted,
                );
            }
            let source =
                source.and_then(|source| match self.token_in(source, host.renderer_id()) {
                    Some(FrameToken::Remote(proxy)) => Some(proxy),
                    _ => None,
                });
            Some((host, source))
        };
        match delivered {
            Some((host, source)) => {
                // Not sent (the channel refused it, or the renderer went),
                // its grants are taken back, and its ports closed.
                let send = || {
                    self.partition.send_with_blobs(
                        host.renderer_id().0,
                        resolved_blobs.as_ref(),
                        |wire| {
                            let mut out = checked_message.clone();
                            out.message.blobs = wire;
                            let sent = host.handle.try_send(RendererMsg::PostMessageEvent {
                                target: host.local_token,
                                source,
                                source_origin: source_origin.clone(),
                                target_origin: target_origin.cloned(),
                                message: out,
                            });
                            if let Err(error) = sent {
                                tracing::warn!(?error, "a window's message was not sent");
                            }
                            sent.is_ok()
                        },
                    )
                };
                if message.ports.is_empty() {
                    let _sent = send();
                } else {
                    // The ports are the receiver's from here on, each getting
                    // what was posted to it meanwhile, after the message that
                    // brings it; delivering under the router's lock keeps the
                    // receiver from posting through a port before `arrived_at`
                    // moves it there.
                    ports.deliver_and_arrive(host.renderer_id(), &message.ports, send);
                }
            }
            None => {
                // One whose message went nowhere is closed.
                if !message.ports.is_empty() {
                    ports.route(|router| router.dropped(&message.ports));
                }
            }
        }
    }

    /// `RenderFrameProxyHost::RouteCloseEvent`, `FocusPage`: `act` on the
    /// tab whose main frame `renderer` knows by proxy `target`, this one or
    /// another of its browsing instance (only those are looked in:
    /// "different BrowsingInstances should not be able to close each
    /// other's windows"). The renderer checked it is a main frame: one
    /// that asks of another frame is ended. A proxy it no longer has is
    /// nothing (the tab went as the request was on its way).
    fn route_to_main_frame(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        target: RemoteFrameToken,
        act: impl FnOnce(&mut WebContents),
    ) {
        let found = if let Some(node) = self.frame_tree.node_of_remote(renderer, target) {
            Some((&mut *self, node))
        } else {
            peers.tabs.iter_mut().find_map(|contents| {
                let node = contents.frame_tree.node_of_remote(renderer, target)?;
                Some((&mut **contents, node))
            })
        };
        let Some((contents, node)) = found else {
            return;
        };
        if node != contents.frame_tree.root() {
            return self.received_bad_message_from(
                hosts,
                renderer,
                BadMessageReason::RemoteMainFrameRequestOfSubframe,
            );
        }
        act(contents);
    }

    /// Each child frame's loading, told to its parent's renderer where that
    /// isn't its own and what it was last told is no longer so
    /// (`FrameTreeNode::DidStartLoading`, `DidStopLoading` to the proxies):
    /// the parent's document waits for it to fire `load`, as it does for a
    /// frame of its own process. After whatever may have changed it (a
    /// renderer's message, a navigation's step): what ends a frame's
    /// loading is all the browser's to know (loaded, failed to an error
    /// page, cancelled, its renderer gone, the frame removed), so the
    /// parent never waits on a timer.
    fn sync_remote_frame_loading(&mut self) {
        for (parent, remote, loading) in self.frame_tree.take_untold_loading() {
            if !parent.crashed {
                parent
                    .handle
                    .send(RendererMsg::RemoteFrameLoading { remote, loading });
            }
        }
    }

    fn handle_renderer_message_for_root(
        &mut self,
        hosts: &mut RenderProcessHosts,
        peers: &mut Peers<'_>,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) {
        match msg {
            // To the renderer of the frame that embeds the sender's, which
            // knows the sender's frame by its proxy there.
            RendererHostMsg::ScrollRectToVisibleInParent { rect, params } => {
                if let Some(sender) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                    && let Some((parent_root, proxy)) =
                        self.frame_tree.parent_local_root_and_proxy(sender)
                    && let Some(clamped_rect) = crate::renderer_claim::clamp_local_rect(
                        *rect,
                        self.local_root_viewport_css(sender),
                    )
                    && let Some(host) = self.frame_tree.live_local_root_host(parent_root)
                {
                    host.handle.send(RendererMsg::ScrollRectToVisible {
                        remote: proxy,
                        rect: clamped_rect,
                        params: *params,
                    });
                }
            }
            RendererHostMsg::UpdateUserActivationState { frame, update } => {
                self.update_user_activation(hosts, renderer, local_root, *frame, *update);
            }
            RendererHostMsg::RequestFullscreen { request_id, frame } => {
                self.handle_request_fullscreen(hosts, renderer, local_root, *request_id, *frame);
            }
            RendererHostMsg::ExitFullscreen {
                request_id,
                frame,
                exits_document,
            } => {
                self.handle_exit_fullscreen(
                    hosts,
                    renderer,
                    local_root,
                    *request_id,
                    *frame,
                    *exits_document,
                );
            }
            RendererHostMsg::DidExitFullscreenLocal { frame, generation } => {
                self.handle_did_exit_fullscreen_local(
                    hosts,
                    renderer,
                    local_root,
                    *frame,
                    *generation,
                );
            }
            RendererHostMsg::HasStorageAccess { request_id, frame } => {
                self.handle_has_storage_access(hosts, renderer, local_root, *request_id, *frame);
            }
            RendererHostMsg::RequestStorageAccess {
                request_id,
                frame,
                has_user_activation,
            } => {
                self.handle_request_storage_access(
                    hosts,
                    renderer,
                    local_root,
                    *request_id,
                    *frame,
                    *has_user_activation,
                );
            }
            RendererHostMsg::QueryPermission {
                request_id,
                frame,
                name,
            } => {
                self.handle_query_permission(
                    hosts,
                    renderer,
                    local_root,
                    *request_id,
                    *frame,
                    *name,
                );
            }
            RendererHostMsg::UpdateTitle(title) => {
                if !protocol::utf16_len_within(title.as_str(), protocol::MAX_TITLE_UTF16_UNITS) {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidTitle,
                    );
                }
                if self.verify_main_local_root(hosts, renderer, local_root) {
                    let title = title.as_str().to_owned();
                    self.title = title.clone();
                    self.controller.set_title(title);
                }
            }
            RendererHostMsg::DidCommitNavigation {
                frame,
                navigation_id,
                url,
            } => {
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node) | LocalLookup::Speculative(node)) => node,
                    Some(LocalLookup::Retired) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::CommitOfUnknownFrame,
                        );
                    }
                };
                if let Some(routed) = local_root
                    && self.frame_tree.host_local_root_of(node, *frame) != Some(routed)
                {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::UnknownLocalRoot,
                    );
                }
                let previous_loader = self.frame_tree.current_loader(node);
                let replaced =
                    match self
                        .frame_tree
                        .did_commit_on(node, *frame, *navigation_id, url)
                    {
                        Ok(replaced) => replaced,
                        Err(reason) => {
                            return self.received_bad_message_from(hosts, renderer, reason);
                        }
                    };
                if let Some((old_renderer, old_loader)) = previous_loader
                    && self.frame_tree.current_loader(node) != Some((old_renderer, old_loader))
                {
                    Self::forget_loader(hosts, old_renderer, old_loader);
                    hosts.shared_worker_document_gone(old_renderer, old_loader);
                }
                if let Some(old_host) = replaced {
                    self.finish_speculative_promotion(hosts, node, old_host);
                }
                self.on_fullscreen_frames_gone(&[node]);
                if node == self.frame_tree.root() {
                    // A page that asks to have a program opened often goes on
                    // to one that says so: the question stays for a page of
                    // the same site (Chromium's
                    // `WebContentsModalDialogManager::DidFinishNavigation`).
                    let before = self.committed_url.as_deref().unwrap_or_default();
                    if !same_domain_or_host(before, url.as_str()) {
                        self.close_external_protocol_dialog();
                    }
                    self.committed_url = Some(url.as_str().to_owned());
                    self.clear_blocked_popups();
                    self.external_protocols.launched_for.clear();
                }
                self.broadcast_replication_state(hosts, node);
                self.controller.did_commit(
                    &self.frame_tree,
                    node,
                    *navigation_id,
                    url.as_str().to_owned(),
                );
                let place = self.controller.current_place(&self.frame_tree, node);
                self.frame_tree.set_history_place(node, place);
                // The entries may have changed since the commit was sent
                // (`pushState` as the renderer was busy with script when
                // it came): the renderer counts on from here those of its
                // own it made after the commit.
                self.send_history_offset_and_length();
            }
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url,
                replace,
                state,
                blobs: _,
                resolved_blobs_token,
                navigation_id,
            } => {
                let state_blobs = match resolved_blobs_token {
                    Some(token) => match self.partition.resolved_blobs().take(*token) {
                        Some(blobs) => Some(blobs),
                        None => {
                            return self.received_bad_message_from(
                                hosts,
                                renderer,
                                BadMessageReason::InvalidBlobRequest,
                            );
                        }
                    },
                    None => None,
                };
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => node,
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::SameDocumentOfUnknownFrame,
                        );
                    }
                };
                if let Some(routed) = local_root
                    && self.frame_tree.host_local_root_of(node, *frame) != Some(routed)
                {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::UnknownLocalRoot,
                    );
                }
                // A traversal's answer, of one sent to this renderer, local
                // root, and frame alone (another's is silently ignored without
                // consuming the real frame's traversal).
                if let Some(id) = navigation_id
                    && !self.take_traversal_for_frame(renderer, local_root, node, *frame, *id)
                {
                    return;
                }
                if !replace && navigation_id.is_none() {
                    let count = self.entries_heard.entry(renderer).or_insert(0);
                    *count = count.saturating_add(1);
                }
                let current_is_about_blank = self
                    .frame_tree
                    .url(node)
                    .is_none_or(|cur| crate::loader::about_path(cur) == Some("blank"));
                let effective_url =
                    if url.as_str() == protocol::BLOCKED_URL && !current_is_about_blank {
                        // Oversized same-document URL (> MAX_URL_BYTES): keep the
                        // frame's existing URL without ending the renderer
                        // (Chromium's `kBlockedURL` handling).
                        self.frame_tree
                            .url(node)
                            .unwrap_or("about:blank")
                            .to_owned()
                    } else {
                        if let Err(reason) = self.frame_tree.did_commit_same_document(node, url) {
                            return self.received_bad_message_from(hosts, renderer, reason);
                        }
                        if node == self.frame_tree.root() {
                            self.committed_url = Some(url.as_str().to_owned());
                        }
                        url.as_str().to_owned()
                    };
                match navigation_id {
                    Some(id) => {
                        self.controller.did_commit_history_same_document(
                            &self.frame_tree,
                            node,
                            *id,
                            effective_url,
                        );
                        // The renderer took the place as the traversal
                        // started; the new entries of its own heard of
                        // since came before it.
                        self.send_history_offset_and_length();
                    }
                    None => {
                        let evicted = self.controller.did_commit_same_document_with_blobs(
                            &self.frame_tree,
                            node,
                            effective_url,
                            *replace,
                            state.clone(),
                            state_blobs,
                        );
                        if evicted > 0 {
                            self.send_history_offset_and_length();
                        }
                    }
                }
                let place = self.controller.current_place(&self.frame_tree, node);
                self.frame_tree.set_history_place(node, place);
            }
            RendererHostMsg::DidOpenDocumentInputStream { frame, url } => {
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => node,
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::DocumentOpenedInUnknownFrame,
                        );
                    }
                };
                self.is_as_a_page_opened_it = false;
                if let Some(url) = url {
                    if let Err(reason) =
                        self.frame_tree
                            .did_open_document_with_peer_check(node, url, |origin| {
                                peers.tabs.iter().any(|tab| {
                                    tab.frame_tree.has_document_with_origin_and_url(origin, url)
                                })
                            })
                    {
                        return self.received_bad_message_from(hosts, renderer, reason);
                    }
                    if node == self.frame_tree.root() {
                        self.committed_url = Some(url.as_str().to_owned());
                    }
                    self.controller.did_open_document(
                        &self.frame_tree,
                        node,
                        url.as_str().to_owned(),
                    );
                }
                // What a page asked the frame to load stops, as the user's
                // stop does (`Document::open`'s `StopAllLoaders`); one the
                // user asked for goes on, or a page that opens itself over
                // and over would keep them where they are.
                if let Some(navigation) = self.frame_tree.take_renderer_navigation(node) {
                    self.controller.did_stop(navigation.id);
                    self.replaced(navigation);
                }
            }
            // Of a traversal sent to this renderer and local root alone.
            RendererHostMsg::SameDocumentNavigationFailed { navigation_id } => {
                if self.take_traversal_for_root(renderer, local_root, *navigation_id) {
                    self.same_document_navigation_failed(hosts, peers, *navigation_id);
                }
            }
            RendererHostMsg::GoToEntryAtOffset {
                frame,
                offset,
                has_user_activation,
            } => {
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => node,
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::NavigationByUnknownFrame,
                        );
                    }
                };
                // A frame sandboxed without `allow-top-navigation`
                // traverses only where it and the frames below it change
                // (Chromium's `DoesSandboxNavigationStayWithinSubtree`, of
                // the top navigation flag).
                let sandboxed = self
                    .frame_tree
                    .sandbox(node)
                    .contains(protocol::sandbox::SandboxFlags::TOP_NAVIGATION);
                self.traverse(
                    hosts,
                    peers,
                    *offset as isize,
                    true,
                    *has_user_activation,
                    sandboxed.then_some(node),
                );
            }
            RendererHostMsg::AckFrameLifecycleEpoch(epoch) => {
                match hosts.validate_frame_lifecycle_ack(renderer, *epoch) {
                    Some(Err(reason)) => {
                        self.received_bad_message_from(hosts, renderer, reason);
                    }
                    Some(Ok(())) => {
                        hosts.ack_frame_lifecycle_epoch(renderer, *epoch);
                        let _ = self.frame_tree.ack_frame_lifecycle_epoch(renderer, *epoch);
                    }
                    None => {
                        if self
                            .frame_tree
                            .ack_frame_lifecycle_epoch_strict(renderer, *epoch)
                            .is_err()
                        {
                            self.received_bad_message_from(
                                hosts,
                                renderer,
                                BadMessageReason::UnknownLocalRoot,
                            );
                        }
                    }
                }
            }
            RendererHostMsg::AckPortEpoch(epoch) => {
                if !self
                    .partition
                    .ports()
                    .route(|router| router.ack(renderer, *epoch))
                {
                    self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidPortMessage,
                    );
                }
            }
            RendererHostMsg::NavigationCancellationWindowEnded { ids } => {
                self.cancellation_windows_ended(hosts, peers, renderer, ids);
            }
            RendererHostMsg::DidChangeName { frame, name } => {
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node) | LocalLookup::Speculative(node)) => node,
                    Some(LocalLookup::Retired) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::StateOfUnknownFrame,
                        );
                    }
                };
                let name = hosts
                    .take_newer_name(renderer, *frame)
                    .unwrap_or_else(|| name.clone());
                if !self.frame_tree.set_name(node, name) {
                    self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::StateOfUnknownFrame,
                    );
                } else {
                    self.broadcast_replication_state(hosts, node);
                }
            }
            RendererHostMsg::UpdateState {
                frame,
                manual_scroll_restoration,
                scroll_offset,
            } => {
                let node = match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => node,
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return,
                    None => {
                        return self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::StateOfUnknownFrame,
                        );
                    }
                };
                let scroll_offset =
                    scroll_offset.and_then(crate::renderer_claim::verify_history_scroll_offset);
                self.controller.update_state(
                    &self.frame_tree,
                    node,
                    *manual_scroll_restoration,
                    scroll_offset,
                );
            }
            RendererHostMsg::StopLoading { frame } => {
                if let Some(LocalLookup::Current(node)) =
                    self.frame_tree.lookup_local(renderer, *frame)
                {
                    self.stop_loading_subtree(node, false, true);
                }
            }
            RendererHostMsg::BeginNavigation {
                frame,
                initiator,
                id,
                kind,
                devtools_initiator,
                history_in_new_child_frame,
                load_flags,
                has_user_activation,
                referrer_policy,
            } => {
                // To the local root that asked, where the renderer booked
                // it: dropped unanswered, it tells that the navigation
                // failed.
                let Some(host) = hosts.host_by_id(renderer) else {
                    return;
                };
                let answer = Responder::new(
                    host.sender(),
                    *id,
                    RequestRoute {
                        local_root,
                        worker: None,
                    },
                );
                self.begin_renderer_navigation(
                    hosts,
                    peers,
                    renderer,
                    *frame,
                    *initiator,
                    answer,
                    kind,
                    devtools_initiator.as_deref(),
                    *history_in_new_child_frame,
                    *load_flags,
                    *has_user_activation,
                    *referrer_policy,
                );
            }
            RendererHostMsg::OpenUrl {
                initiator,
                url,
                disposition,
                new_window,
                has_user_activation,
                referrer_policy,
                noreferrer,
            } => self.open_url(
                hosts,
                renderer,
                *initiator,
                url,
                *disposition,
                *new_window,
                *has_user_activation,
                *referrer_policy,
                *noreferrer,
            ),
            RendererHostMsg::CreateNewWindow {
                request_id,
                opener,
                url,
                name,
                user_gesture,
                noopener,
                noreferrer,
                referrer_policy,
                post_data,
                form_submission,
            } => self.create_new_window(
                hosts,
                renderer,
                NewWindowAsked {
                    request_id: *request_id,
                    opener: *opener,
                    url,
                    name,
                    user_gesture: *user_gesture,
                    noopener: *noopener,
                    noreferrer: *noreferrer,
                    referrer_policy: *referrer_policy,
                    post_data: post_data.as_ref(),
                    form_submission: *form_submission,
                },
            ),
            RendererHostMsg::RunModalDialog {
                request_id,
                frame,
                dialog,
            } => self.run_modal_dialog(hosts, renderer, local_root, *request_id, *frame, dialog),
            RendererHostMsg::RequestClose => {
                if self.verify_main_local_root(hosts, renderer, local_root) {
                    self.close_requested = true;
                }
            }
            // The port router's: stopped on the IO side of the renderer's
            // host (`IoThreadHost::on_message`).
            RendererHostMsg::ExportPort { .. }
            | RendererHostMsg::PostPortMessage { .. }
            | RendererHostMsg::ReleasePort { .. }
            | RendererHostMsg::PortReleaseMessage { .. }
            | RendererHostMsg::PortReleaseDone { .. }
            | RendererHostMsg::PortLaneLeft { .. }
            | RendererHostMsg::ClosePort { .. } => {}
            RendererHostMsg::RequestFocus => {
                if self.verify_main_local_root(hosts, renderer, local_root) {
                    self.focus_requested = true;
                }
            }
            // `FrameTreeNode::SetOpener(nullptr)`, and `UpdateOpener` to
            // the renderers that have the main frame's proxy: its window's
            // `opener` reads null there too.
            RendererHostMsg::DidChangeOpener { frame } => {
                let root = self.frame_tree.root();
                if self.frame_tree.lookup_local(renderer, *frame)
                    == Some(LocalLookup::Current(root))
                {
                    self.opener = None;
                    for (proxy_renderer, proxy) in self.frame_tree.proxies(root) {
                        if let Some(host) = hosts.host_by_id(proxy_renderer) {
                            host.send_process(RendererMsg::UpdateOpener {
                                frame: FrameToken::Remote(proxy.token),
                                opener: None,
                            });
                        }
                    }
                }
            }
            RendererHostMsg::RouteCloseEvent { target } => {
                self.route_to_main_frame(hosts, peers, renderer, *target, |contents| {
                    contents.close_requested = true;
                });
            }
            RendererHostMsg::FocusPage { target } => {
                self.route_to_main_frame(hosts, peers, renderer, *target, |contents| {
                    contents.focus_requested = true;
                });
            }
            // A proxy the sender has of a frame of this tree (one of
            // another tab's, a window it opened, isn't known here, nor is
            // one retired meanwhile). A crashed frame takes no focus.
            RendererHostMsg::DidFocusRemoteFrame { target } => {
                if let Some(node) = self.frame_tree.node_of_remote(renderer, *target)
                    && !self.frame_tree.is_crashed(node)
                {
                    self.set_focused_frame(node, None, false);
                }
            }
            RendererHostMsg::SetCursor(cursor) => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    self.input_router.on_set_cursor(sender_root, *cursor);
                }
            }
            // The embedder shows the dropdown, over the page: the select's
            // box is in its own local root's viewport, which the tab's
            // isn't when its frame is in another renderer.
            RendererHostMsg::ShowPopupMenu { id, menu } => {
                let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                else {
                    return;
                };
                let Some(host) = hosts.host_by_id(renderer) else {
                    return;
                };
                let answer = Responder::new(
                    host.sender(),
                    *id,
                    RequestRoute {
                        local_root: Some(sender_root),
                        worker: None,
                    },
                );
                match self.popup_root.take() {
                    // The root closed the one it had as it asked.
                    Some((open, earlier)) if open == sender_root => earlier.forget(),
                    // One dropdown a tab: another root's gives way.
                    Some(other) => {
                        let canceled =
                            protocol::renderer::PopupMenuResult::Canceled { by_press: false };
                        self.answer_popup(other, canceled);
                        self.popup_menu_hidden = true;
                    }
                    None => {}
                }
                self.popup_root = Some((sender_root, answer));
                let local_vp = self.local_root_viewport_css(sender_root);
                let tab_vp = visual_properties_viewport_css(self.visual_properties);
                let verified = {
                    let host = WebContentsInputHost {
                        tab: self.tab,
                        frame_sink_client_id: self.frame_sink_client_id,
                        frame_tree: &self.frame_tree,
                        main_visual_properties: self.visual_properties,
                        on_event: &self.launch.on_event,
                    };
                    crate::renderer_claim::verify_popup_menu(
                        menu.clone(),
                        local_vp,
                        |local_bounds| {
                            self.input_router.local_root_rect_in_tab(
                                &host,
                                sender_root,
                                local_bounds,
                            )
                        },
                        tab_vp,
                    )
                };
                match verified {
                    Some(menu) => {
                        self.popup_menu = Some(menu);
                    }
                    // Invalid bounds or nowhere to put it: the select hears it was dismissed.
                    None => self.popup_menu_closed(protocol::renderer::PopupMenuResult::Canceled {
                        by_press: false,
                    }),
                }
            }
            RendererHostMsg::HidePopupMenu => {
                let sender_root = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root);
                // The renderer closed it itself: it waits for no result.
                if let Some(sender_root) = sender_root
                    && let Some((_, answer)) =
                        self.popup_root.take_if(|(root, _)| *root == sender_root)
                {
                    answer.forget();
                    self.popup_menu = None;
                    self.popup_menu_hidden = true;
                }
            }
            RendererHostMsg::TakeFocus { reverse } => {
                let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                else {
                    return;
                };
                if self.frame_tree.live_local_root_host(sender_root).is_none() {
                    return;
                }
                if sender_root != self.frame_tree.focused_local_root()
                    && !self
                        .pending_focus_advance
                        .is_some_and(|pending| pending.target_root == sender_root)
                {
                    return;
                }
                // A traversal of its own: it replaces any going on (a Tab
                // pressed again before the last one's landed).
                if sender_root == self.frame_tree.root_local_token() {
                    self.finish_focus_advance();
                    self.post(ContentsEvent::TakeFocus { reverse: *reverse });
                } else {
                    self.advance_focus_up_from(sender_root, *reverse, 0, false);
                }
            }
            RendererHostMsg::InputEventAck {
                frame_token,
                wheel_outcome,
                key_scroll,
            } => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    let mut host = WebContentsInputHost {
                        tab: self.tab,
                        frame_sink_client_id: self.frame_sink_client_id,
                        frame_tree: &self.frame_tree,
                        main_visual_properties: self.visual_properties,
                        on_event: &self.launch.on_event,
                    };
                    self.input_router.on_input_event_ack(
                        &mut host,
                        sender_root,
                        *frame_token,
                        *wheel_outcome,
                        *key_scroll,
                    );
                }
            }
            RendererHostMsg::HitTestResult { request_id, result } => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    let mut host = WebContentsInputHost {
                        tab: self.tab,
                        frame_sink_client_id: self.frame_sink_client_id,
                        frame_tree: &self.frame_tree,
                        main_visual_properties: self.visual_properties,
                        on_event: &self.launch.on_event,
                    };
                    self.input_router.on_hit_test_result(
                        &mut host,
                        sender_root,
                        *request_id,
                        *result,
                        Instant::now(),
                    );
                }
            }
            RendererHostMsg::RequestClipboardPaste { token } => {
                if token.0 == 0 {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidClipboardRequest,
                    );
                }
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                    && self
                        .input_router
                        .on_request_clipboard_paste(sender_root, *token)
                {
                    self.post(ContentsEvent::ReadClipboard { token: *token });
                }
            }
            RendererHostMsg::ClipboardPasteAck { token } => {
                if token.0 == 0 {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidClipboardRequest,
                    );
                }
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    let mut host = WebContentsInputHost {
                        tab: self.tab,
                        frame_sink_client_id: self.frame_sink_client_id,
                        frame_tree: &self.frame_tree,
                        main_visual_properties: self.visual_properties,
                        on_event: &self.launch.on_event,
                    };
                    self.input_router.on_clipboard_paste_ack(
                        &mut host,
                        sender_root,
                        *token,
                        Instant::now(),
                    );
                }
            }
            RendererHostMsg::WriteClipboard { token, payload } => {
                if token.0 == 0 {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidClipboardRequest,
                    );
                }
                let Ok(text) = payload.clone().into_utf8() else {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidClipboardRequest,
                    );
                };
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                    && self.input_router.consume_write_token(sender_root, *token)
                {
                    let focused = self.frame_tree.focused_frame();
                    let origin = self
                        .frame_tree
                        .host(focused)
                        .filter(|host| host.local_root == sender_root)
                        .and_then(|_| self.frame_tree.origin(focused))
                        .cloned();
                    self.post(ContentsEvent::WriteClipboard { text, origin });
                }
            }
            RendererHostMsg::WriteClipboardText {
                request_id,
                frame,
                has_user_activation,
                payload,
            } => {
                self.handle_write_clipboard_text(
                    hosts,
                    renderer,
                    local_root,
                    *request_id,
                    *frame,
                    *has_user_activation,
                    payload,
                );
            }
            RendererHostMsg::ReadClipboardText {
                request_id,
                frame,
                has_user_activation,
                focused,
            } => {
                self.handle_read_clipboard_text(
                    hosts,
                    renderer,
                    local_root,
                    *request_id,
                    *frame,
                    *has_user_activation,
                    *focused,
                );
            }
            RendererHostMsg::UpdateTextInputState(state) => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    let local_vp = self.local_root_viewport_css(sender_root);
                    let sanitized =
                        crate::renderer_claim::verify_text_input_state(*state, local_vp);
                    self.text_input_states.insert(sender_root, sanitized);
                    if sender_root == self.frame_tree.focused_local_root() {
                        let mapped = self.text_input_state();
                        self.post(ContentsEvent::TextInputStateChanged(mapped));
                    }
                }
            }
            RendererHostMsg::SelectionFocusClaimed => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    if let Some(previous) = self.selection_owner
                        && previous != sender_root
                        && let Some(prev_host) = self
                            .frame_tree
                            .live_current_local_roots()
                            .into_iter()
                            .find(|host| host.local_root == previous)
                    {
                        prev_host.handle.send(RendererMsg::ClearSelection);
                    }
                    self.selection_owner = Some(sender_root);
                }
            }
            RendererHostMsg::ConnectSharedWorker {
                loader,
                client_id,
                url,
                name,
                module,
                credentials,
                port,
            } => {
                let Some(client_root) = local_root else {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::UnknownLocalRoot,
                    );
                };
                let Some(host) = hosts.host_by_id(renderer) else {
                    return;
                };
                // To the client's local root: dropped unanswered (its
                // document went), it tells the connection failed.
                let answer = Responder::new(
                    host.sender(),
                    *client_id,
                    RequestRoute {
                        local_root: Some(client_root),
                        worker: None,
                    },
                );
                let request = crate::shared_worker::ConnectRequest {
                    client: crate::shared_worker::ClientEntry {
                        renderer,
                        local_root: client_root,
                        loader: *loader,
                        client_id: *client_id,
                    },
                    answer,
                    url: url.as_str().to_owned(),
                    name: name.clone(),
                    module: *module,
                    credentials: *credentials,
                    referrer: self.frame_tree.referrer_url_for_loader(renderer, *loader),
                    port: *port,
                    launch: crate::shared_worker::WorkerProcessLaunch {
                        flags: self.launch.flags.clone(),
                        launcher: self.launch.launcher.clone(),
                        viz: self.viz.clone(),
                        partition: self.partition.clone(),
                        on_event: self.launch.on_event.clone(),
                    },
                };
                if let Err(reason) = hosts.connect_shared_worker(request) {
                    self.received_bad_message_from(hosts, renderer, reason);
                }
            }
            // Handled at process level by `RenderProcessHosts::handle_process_message`.
            RendererHostMsg::SharedWorkerStarted { .. }
            | RendererHostMsg::SharedWorkerScriptFailed { .. }
            | RendererHostMsg::SharedWorkerContentSecurityPolicyViolations { .. }
            | RendererHostMsg::SharedWorkerGone { .. }
            | RendererHostMsg::DedicatedWorkerGone { .. }
            | RendererHostMsg::ScriptPaused { .. } => {}
            // The IO thread answers these itself.
            RendererHostMsg::FetchResource { .. }
            | RendererHostMsg::CancelResource { .. }
            | RendererHostMsg::FollowRedirect { .. }
            | RendererHostMsg::FetchResourceSync { .. }
            | RendererHostMsg::CancelSyncResource { .. }
            | RendererHostMsg::DedicatedWorkerCreated { .. }
            | RendererHostMsg::RegisterBlobUrl { .. }
            | RendererHostMsg::ChangeStorage { .. }
            | RendererHostMsg::ForgetStorageAreas
            | RendererHostMsg::IndexedDb(_)
            | RendererHostMsg::EstimateStorage { .. }
            | RendererHostMsg::Blob(_)
            | RendererHostMsg::WebSocket(_)
            | RendererHostMsg::BroadcastChannel(_)
            | RendererHostMsg::GetCookies { .. }
            | RendererHostMsg::SetCookie { .. }
            | RendererHostMsg::CookiesEnabled { .. }
            | RendererHostMsg::GetFontFamily { .. }
            | RendererHostMsg::GetFontFallback { .. }
            | RendererHostMsg::GetFontFiles { .. }
            | RendererHostMsg::GetFontUniqueName { .. } => {}
            // Revoked for its loads already; the navigations asked for
            // before it, which came before it, have their blob.
            RendererHostMsg::RevokeBlobUrl {
                worker,
                loader,
                url,
            } => {
                if let Some(partition) = hosts.blob_partition(renderer, *worker, *loader, url) {
                    self.partition.network().forget_blob_url(&partition, url);
                }
            }
            RendererHostMsg::OpenStorageArea {
                frame,
                kind,
                request_id,
            } => {
                self.open_storage_area(hosts, renderer, *frame, *kind, *request_id);
            }
            RendererHostMsg::DidFinishLoad {
                navigation_id,
                failed_subresources,
                ..
            } => {
                // A frame under a parent of another renderer: its iframe
                // fires `load` there, before that renderer hears it stopped
                // loading (so the parent's own `load` comes after).
                if let Some(node) =
                    self.frame_tree
                        .mark_navigation_loaded(renderer, local_root, *navigation_id)
                    && let Some(parent) = self
                        .frame_tree
                        .parent(node)
                        .and_then(|parent| self.frame_tree.host(parent))
                        .cloned()
                    && let Some(proxy) = self.frame_tree.proxy(node, parent.renderer_id())
                {
                    parent
                        .handle
                        .send(RendererMsg::DispatchLoadEventForFrameOwner {
                            remote: proxy.token,
                        });
                }
                for url in failed_subresources {
                    tracing::warn!(%url, "subresource failed to load");
                }
            }
            RendererHostMsg::VisualStateReady {
                request_id,
                frame_token,
            } => {
                self.on_renderer_visual_state_ready(renderer, *request_id, *frame_token);
            }
            RendererHostMsg::IdleFrameReady {
                request_id,
                frame_token,
            } => {
                self.on_renderer_idle_frame_ready(renderer, *request_id, *frame_token);
            }
            // For the test harness, and for automated checks.
            RendererHostMsg::ReftestWaitEnded { .. }
            | RendererHostMsg::TestharnessResults { .. } => {}
            RendererHostMsg::DevToolsMessage { session, message } => {
                self.last_devtools_message_swallowed = false;
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    let root_token = self.frame_tree.root_local_token();
                    if let Some(kept) = self.devtools_sessions.iter_mut().find(|known| {
                        known.id == *session
                            && match known.frame {
                                None => sender_root == root_token,
                                Some((_, root)) => sender_root == root,
                            }
                    }) {
                        self.last_devtools_message_swallowed =
                            kept.url_breakpoints.answered(message);
                    }
                }
            }
            RendererHostMsg::WebDriverReply { request_id, result } => {
                if let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                {
                    self.on_webdriver_reply(renderer, sender_root, *request_id, result);
                }
            }
            RendererHostMsg::ReportDelivered { request_id } => {
                if let Some(caller_id) = self.report_deliveries.remove(&(renderer, *request_id)) {
                    self.post(ContentsEvent::TestReportDelivered {
                        request_id: caller_id,
                        ok: true,
                    });
                }
            }
            RendererHostMsg::QueueReport { .. } | RendererHostMsg::RequestAudioChannel => {}
            // What was in flight will never be acknowledged; the next
            // renderer starts with nothing in flight. Every tab hears it,
            // whether that renderer hosts its frames or not, and the
            // browser lets go of one no tab uses with it.
            RendererHostMsg::RendererGone => {
                let gone_reports: Vec<u64> = self
                    .report_deliveries
                    .iter()
                    .filter_map(|(&(r, _), &caller_id)| (r == renderer).then_some(caller_id))
                    .collect();
                self.report_deliveries.retain(|&(r, _), _| r != renderer);
                for caller_id in gone_reports {
                    self.post(ContentsEvent::TestReportDelivered {
                        request_id: caller_id,
                        ok: false,
                    });
                }
                self.partition.ports().forget_gone_renderer(renderer);
                if self.has_renderer(renderer) {
                    self.partition
                        .resolved_post_bodies()
                        .forget_renderer(renderer.0);
                    self.partition.resolved_blobs().forget_renderer(renderer.0);
                    if let Some(host) = hosts.host_by_id_mut(renderer) {
                        host.ended();
                    }
                    self.renderer_gone_for(hosts, renderer);
                }
                // A traversal sent to it goes with it.
                let gone: Vec<u64> = self
                    .same_document_traversals
                    .iter()
                    .filter(|sent| sent.renderer == renderer)
                    .map(|sent| sent.request)
                    .collect();
                for request in gone {
                    self.traversal_failed(hosts, peers, renderer, request, true);
                }
                // A navigation it began (of this tab's frame, wherever
                // the renderer is) waits for its task no more: it won't
                // say that task ended, and its navigation goes on.
                let begun = self.frame_tree.begin_ids_in_cancellation_window(renderer);
                if !begun.is_empty() {
                    self.cancellation_windows_ended(hosts, peers, renderer, &begun);
                }
            }
            // Every tab hears it: the request is found by the renderer and
            // its number, in this tab's tables or another's.
            RendererHostMsg::RequestFailed {
                id,
                owner: RequestOwner::Ui,
                reason,
            } => {
                tracing::debug!(id, ?reason, "a renderer failed the browser's request");
                self.commit_failed(hosts, renderer, *id);
                self.traversal_failed(hosts, peers, renderer, *id, false);
                self.visual_state_failed(renderer, *id);
                self.idle_frame_failed(renderer, *id);
                self.webdriver_request_failed(renderer, *id, *reason);
                self.report_delivery_failed(renderer, *id);
                self.input_request_failed(renderer, *id);
                self.focus_advance_failed(renderer, *id);
            }
            // The IO thread's, which it keeps.
            RendererHostMsg::RequestFailed { .. } => {}
            RendererHostMsg::DevToolsSessionState { session, state } => {
                if state.decode_validated().is_none() {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::DevToolsSessionStateTooLarge,
                    );
                }
                // Only the local root where `session` is currently attached
                // may update its stored state cookie; stale or cross-frame
                // updates are silently ignored to tolerate live re-attach
                // races.
                if !self.devtools_session_is_at(session, renderer, local_root) {
                    return;
                }
                if let Some(kept) = self
                    .devtools_sessions
                    .iter_mut()
                    .find(|known| known.id == *session)
                {
                    kept.state = Some(state.clone());
                }
            }
            RendererHostMsg::RendererReady => {}
            RendererHostMsg::DidCreateChildFrame {
                parent,
                frame,
                name,
                created_by_script,
                sandbox,
                container_policy,
            } => {
                match self.frame_tree.add_child_from(
                    renderer,
                    *parent,
                    *frame,
                    name,
                    *created_by_script,
                    *sandbox,
                    container_policy,
                ) {
                    Ok(Some(node)) => self.create_proxies_for_child_frame(hosts, node),
                    Ok(None) => {
                        // Race C: parent was already retired or speculative;
                        // retire the newly created child token so subsequent
                        // racing messages for it are absorbed until acked.
                        let epoch = hosts.next_frame_lifecycle_epoch(renderer);
                        match self
                            .frame_tree
                            .retire_child_token_at(renderer, *frame, None, epoch)
                        {
                            Ok(retire_epoch) => {
                                if let Some(rph) = hosts.host_by_id(renderer) {
                                    rph.send_process(RendererMsg::RetireFrameEpoch {
                                        retire_epoch,
                                    });
                                }
                            }
                            Err(_) => {
                                self.received_bad_message_from(
                                    hosts,
                                    renderer,
                                    BadMessageReason::FrameParentUnknown,
                                );
                            }
                        }
                    }
                    Err(reason) => self.received_bad_message_from(hosts, renderer, reason),
                }
            }
            RendererHostMsg::DidChangeFramePolicy {
                frame,
                sandbox,
                container_policy,
            } => {
                let node = match self.frame_tree.resolve_owner_child_token(
                    renderer,
                    *frame,
                    BadMessageReason::FramePolicyOfUnknownFrame,
                ) {
                    Ok(Some(node)) => node,
                    Ok(None) => return,
                    Err(reason) => return self.received_bad_message_from(hosts, renderer, reason),
                };
                if let Err(reason) =
                    self.frame_tree
                        .set_frame_policy(node, *sandbox, container_policy)
                {
                    self.received_bad_message_from(hosts, renderer, reason);
                }
            }
            RendererHostMsg::DidUpdateReferrerPolicy { frame, policy } => {
                match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => {
                        let Some(host) = self.frame_tree.host(node) else {
                            return;
                        };
                        if local_root.is_some_and(|routed| routed != host.local_root) {
                            return self.received_bad_message_from(
                                hosts,
                                renderer,
                                BadMessageReason::ReferrerPolicyOfUnknownFrame,
                            );
                        }
                        if host.crashed {
                            return;
                        }
                        if let Some((loader_renderer, loader_id)) =
                            self.frame_tree.set_referrer_policy(node, *policy)
                            && loader_renderer == renderer
                            && let Some(rph) = hosts.host_by_id(renderer)
                        {
                            rph.set_loader_referrer_policy(loader_id, *policy);
                        }
                    }
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => {}
                    None => {
                        self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::ReferrerPolicyOfUnknownFrame,
                        );
                    }
                }
            }
            RendererHostMsg::DidAddContentSecurityPolicies { frame, policies } => {
                match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => {
                        let Some(host) = self.frame_tree.host(node) else {
                            return;
                        };
                        if local_root.is_some_and(|routed| routed != host.local_root) {
                            return self.received_bad_message_from(
                                hosts,
                                renderer,
                                BadMessageReason::ContentSecurityPolicyOfUnknownFrame,
                            );
                        }
                        if host.crashed {
                            return;
                        }
                        match self
                            .frame_tree
                            .add_content_security_policies(node, policies)
                        {
                            Ok(Some(added)) => {
                                if added.renderer == renderer
                                    && let Some(rph) = hosts.host_by_id(renderer)
                                {
                                    rph.set_loader_content_security_policies(
                                        added.loader,
                                        added.policies,
                                    );
                                }
                            }
                            Ok(None) => {}
                            Err(reason) => {
                                self.received_bad_message_from(hosts, renderer, reason);
                            }
                        }
                    }
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => {}
                    None => {
                        self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::ContentSecurityPolicyOfUnknownFrame,
                        );
                    }
                }
            }
            RendererHostMsg::DidChangeSrcDoc { frame, srcdoc } => {
                let Ok(srcdoc) = std::str::from_utf8(srcdoc.as_ref()) else {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::InvalidSrcdoc,
                    );
                };
                let node = match self.frame_tree.resolve_owner_child_token(
                    renderer,
                    *frame,
                    BadMessageReason::SrcdocOfUnknownFrame,
                ) {
                    Ok(Some(node)) => node,
                    Ok(None) => return,
                    Err(reason) => return self.received_bad_message_from(hosts, renderer, reason),
                };
                if let Err(reason) = self.frame_tree.set_srcdoc(node, srcdoc) {
                    self.received_bad_message_from(hosts, renderer, reason);
                }
            }
            RendererHostMsg::SynchronizeChildVisualProperties {
                remote,
                size,
                viewport_intersection,
                visible,
                scrolling_disabled,
                local_surface_id,
            } => {
                self.synchronize_child_visual_properties(
                    renderer,
                    *remote,
                    *size,
                    *viewport_intersection,
                    *visible,
                    *scrolling_disabled,
                    *local_surface_id,
                );
            }
            RendererHostMsg::RouteMessageEvent {
                source,
                source_origin,
                target,
                target_origin,
                message,
            } => self.route_message_event(
                hosts,
                peers,
                renderer,
                *source,
                source_origin,
                *target,
                target_origin.as_ref(),
                message,
            ),
            RendererHostMsg::DidDetachFrame { frame } => {
                let node = match self.frame_tree.resolve_owner_child_token(
                    renderer,
                    *frame,
                    BadMessageReason::DetachUnknownFrame,
                ) {
                    Ok(Some(node)) => node,
                    Ok(None) => return,
                    Err(reason) => return self.received_bad_message_from(hosts, renderer, reason),
                };
                let was_focused_in_subtree = self
                    .frame_tree
                    .is_in_subtree(self.frame_tree.focused_frame(), node);
                let fallback = self
                    .frame_tree
                    .parent(node)
                    .unwrap_or_else(|| self.frame_tree.root());
                let removed = match self.frame_tree.remove_subtree(node) {
                    Ok(removed) => removed,
                    Err(reason) => return self.received_bad_message_from(hosts, renderer, reason),
                };
                self.teardown_removed_nodes(hosts, removed);
                if was_focused_in_subtree {
                    self.set_focused_frame(fallback, None, true);
                }
            }
            RendererHostMsg::DidFocusFrame { frame } => {
                match self.frame_tree.lookup_local(renderer, *frame) {
                    Some(LocalLookup::Current(node)) => {
                        let Some(host) = self.frame_tree.host(node) else {
                            return;
                        };
                        if local_root.is_some_and(|routed| routed != host.local_root) {
                            return self.received_bad_message_from(
                                hosts,
                                renderer,
                                BadMessageReason::FocusUnknownFrame,
                            );
                        }
                        if host.crashed {
                            return;
                        }
                        let sender_root = host.local_root;
                        self.set_focused_frame(node, Some(sender_root), false);
                    }
                    Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => {}
                    None => {
                        self.received_bad_message_from(
                            hosts,
                            renderer,
                            BadMessageReason::FocusUnknownFrame,
                        );
                    }
                }
            }
            RendererHostMsg::FocusRemoteFrame { target } => {
                let Some(node) = self.frame_tree.node_of_remote(renderer, *target) else {
                    if self.frame_tree.is_retired_remote_token(renderer, *target) {
                        // Late `FocusRemoteFrame` racing with `SwapRemoteToLocal`:
                        // resync so the sender does not remain stuck in `Remote`.
                        let focused = self.frame_tree.focused_frame();
                        self.set_focused_frame(focused, None, true);
                        return;
                    }
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                };
                let Some(parent) = self.frame_tree.parent(node) else {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                };
                let Some(parent_host) = self.frame_tree.host(parent) else {
                    return;
                };
                if parent_host.renderer_id() != renderer
                    || local_root.is_some_and(|routed| routed != parent_host.local_root)
                {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                }
                if parent_host.crashed {
                    return;
                }
                let parent_local_root = parent_host.local_root;
                if self.frame_tree.is_crashed(node) {
                    // Target crashed; restore focus to its parent so the sender
                    // does not remain stuck in `Remote`.
                    self.set_focused_frame(parent, None, true);
                } else {
                    self.set_focused_frame(node, Some(parent_local_root), false);
                }
            }
            RendererHostMsg::AdvanceFocusIntoRemote {
                request_id,
                remote,
                reverse,
            } => {
                let Some(node) = self.frame_tree.node_of_remote(renderer, *remote) else {
                    if self.frame_tree.is_retired_remote_token(renderer, *remote) {
                        if let Some(id) = *request_id
                            && self
                                .pending_focus_advance
                                .is_some_and(|pending| pending.request_id == id)
                        {
                            self.finish_focus_advance();
                        }
                        return;
                    }
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                };
                let Some(parent) = self.frame_tree.parent(node) else {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                };
                let Some(parent_host) = self.frame_tree.host(parent) else {
                    return;
                };
                if parent_host.renderer_id() != renderer
                    || local_root.is_some_and(|routed| routed != parent_host.local_root)
                {
                    return self.received_bad_message_from(
                        hosts,
                        renderer,
                        BadMessageReason::FocusUnknownFrame,
                    );
                }
                if parent_host.crashed {
                    return;
                }
                let parent_local_root = parent_host.local_root;
                let (hops, from_initial) = match *request_id {
                    Some(id) => {
                        let Some(pending) = self.pending_focus_advance else {
                            return;
                        };
                        if pending.request_id != id || pending.target_root != parent_local_root {
                            return;
                        }
                        (pending.hops, pending.from_initial)
                    }
                    // A Tab in the renderer: a traversal of its own, which
                    // replaces any going on.
                    None => (0, false),
                };
                if hops >= MAX_FOCUS_ADVANCE_HOPS {
                    self.finish_focus_advance();
                    return;
                }
                if let Some(child_host) = self.frame_tree.host(node)
                    && !child_host.crashed
                {
                    let child_root = child_host.local_root;
                    self.start_or_continue_focus_advance(
                        child_root,
                        AdvanceFocusFrom::Parent,
                        *reverse,
                        hops.saturating_add(1),
                        from_initial,
                    );
                } else {
                    // Crashed sad frame: skip directly past it in the parent.
                    self.start_or_continue_focus_advance(
                        parent_local_root,
                        AdvanceFocusFrom::Child(*remote),
                        *reverse,
                        hops.saturating_add(1),
                        from_initial,
                    );
                }
            }
            RendererHostMsg::DidAdvanceFocus { request_id, landed } => {
                let Some(sender_root) = self
                    .frame_tree
                    .resolve_sender_local_root(renderer, local_root)
                else {
                    return;
                };
                let Some(pending) = self.pending_focus_advance else {
                    return;
                };
                if pending.request_id != *request_id || pending.target_root != sender_root {
                    return;
                }
                if *landed {
                    self.finish_focus_advance();
                } else {
                    self.advance_focus_up_from(
                        sender_root,
                        pending.reverse,
                        pending.hops,
                        pending.from_initial,
                    );
                }
            }
        }
    }

    /// Releases any out-of-process local roots, deletes remote proxies, and
    /// stops pending history navigations for detached nodes.
    fn teardown_removed_nodes(
        &mut self,
        hosts: &mut RenderProcessHosts,
        removed: Vec<crate::frame_tree::RemovedNode>,
    ) {
        let removed_ids: Vec<FrameTreeNodeId> = removed.iter().map(|node| node.id).collect();
        self.on_fullscreen_frames_gone(&removed_ids);
        // Race C: retire every detached node's local (`current` + `speculative`)
        // and remote proxy tokens under their owning renderers before releasing
        // local roots or deleting proxies.
        let (retired_epochs, overflowed) = self
            .frame_tree
            .retire_removed_nodes(&removed, |r| hosts.next_frame_lifecycle_epoch(r));
        for overflow_renderer in overflowed {
            self.received_bad_message_from(
                hosts,
                overflow_renderer,
                BadMessageReason::DetachUnknownFrame,
            );
        }
        let mut epoch_delivered: Vec<RendererId> = Vec::new();
        for node in removed {
            if let Some((old_renderer, old_loader)) = node.current_loader {
                Self::forget_loader(hosts, old_renderer, old_loader);
                hosts.shared_worker_document_gone(old_renderer, old_loader);
            }
            for nav_id in node.pending_navigations {
                self.controller.did_stop(nav_id);
            }
            for (proxy_renderer, proxy) in node.proxies {
                if let Some(host) = hosts.host_by_id(proxy_renderer) {
                    let retire_epoch = retired_epochs.get(&proxy_renderer).copied().unwrap_or(0);
                    host.send_process(RendererMsg::DeleteRemoteFrame {
                        remote: proxy.token,
                        retire_epoch,
                    });
                    if retire_epoch > 0 && !epoch_delivered.contains(&proxy_renderer) {
                        epoch_delivered.push(proxy_renderer);
                    }
                }
            }
            if node.current.is_local_root() {
                let r = node.current.renderer_id();
                if let Some((parent_renderer, parent_sink, embed_epoch)) =
                    self.release_local_root_host(hosts, &node.current, node.parent_embedder, false)
                    && let Some(parent_host) = self
                        .frame_tree
                        .live_local_root_for_sink(parent_renderer, parent_sink)
                {
                    parent_host
                        .handle
                        .send(RendererMsg::SetEmbedEpoch { embed_epoch });
                }
                if hosts.host_by_id(r).is_some() && !epoch_delivered.contains(&r) {
                    // `release_local_root_host` sent `DestroyLocalRoot` carrying
                    // an epoch strictly greater than `retired_epochs[r]`.
                    epoch_delivered.push(r);
                }
            }
            if let Some(spec) = node.speculative
                && spec.is_local_root()
            {
                let r = spec.renderer_id();
                self.release_local_root_host(hosts, &spec, None, false);
                if hosts.host_by_id(r).is_some() && !epoch_delivered.contains(&r) {
                    epoch_delivered.push(r);
                }
            }
        }
        for (renderer, retire_epoch) in retired_epochs {
            if retire_epoch > 0
                && !epoch_delivered.contains(&renderer)
                && let Some(rph) = hosts.host_by_id(renderer)
            {
                rph.send_process(RendererMsg::RetireFrameEpoch { retire_epoch });
            }
        }
        self.advance_visual_states();
        self.advance_idle_frames();
    }

    /// The main renderer sent what the browser can't take
    /// (`bad_message::ReceivedBadMessage`).
    pub fn received_bad_message(
        &mut self,
        hosts: &mut RenderProcessHosts,
        reason: BadMessageReason,
    ) {
        let renderer = self.renderer_id();
        self.received_bad_message_from(hosts, renderer, reason);
    }

    /// `renderer` sent what the browser can't take
    /// (`bad_message::ReceivedBadMessage`): only `renderer` is ended, leaving
    /// unaffected processes in the tab alive.
    pub fn received_bad_message_from(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        reason: BadMessageReason,
    ) {
        tracing::error!(
            ?reason,
            ?renderer,
            "a renderer sent a bad message; ending it"
        );
        if let Some(host) = hosts.host_by_id_mut(renderer) {
            host.kill_for_bad_message(reason);
        }
        self.renderer_gone_for(hosts, renderer);
    }

    /// Handles the death of `renderer`:
    /// - If `renderer` is the main frame's renderer, enters whole-tab crashed
    ///   state and tears down all child local roots.
    /// - If `renderer` is a child or speculative renderer, discards any
    ///   `speculative` slots hosted on `renderer` (leaving `current` intact),
    ///   recursively tears down nested descendants of crashed child nodes
    ///   (including `A -> B -> A` grandchildren without hurting the main frame),
    ///   marks affected top-most child nodes crashed, and notifies their parent
    ///   process via `ChildFrameCrashed`.
    fn renderer_gone_for(&mut self, hosts: &mut RenderProcessHosts, renderer: RendererId) {
        if renderer == self.main_handle().id() {
            self.renderer_gone(hosts);
            return;
        }
        self.frame_tree.clear_retired_tokens_for(renderer);
        self.entries_heard.remove(&renderer);
        let _ = self.frame_tree.remove_all_proxies_for(renderer);

        // Pass 1: discard any pending `speculative` hosts on `renderer`,
        // leaving each node's `current` document untouched.
        for node in self.frame_tree.frames() {
            if let Some(spec_token) = self
                .frame_tree
                .speculative_host(node)
                .filter(|spec| spec.renderer_id() == renderer)
                .map(|spec| spec.local_token)
            {
                for nav_id in self.frame_tree.committing_ids_for(node, spec_token) {
                    self.controller.did_stop(nav_id);
                }
                if let Some(spec) = self.frame_tree.take_speculative_host(node)
                    && spec.is_local_root()
                {
                    self.release_local_root_host(hosts, &spec, None, true);
                }
            }
        }

        // Pass 2: find top-most nodes whose `current` host is on `renderer`
        // (descendants also in `renderer` are removed with their ancestor).
        let crashed_roots: Vec<FrameTreeNodeId> = self
            .frame_tree
            .frames()
            .into_iter()
            .filter(|&node| {
                self.frame_tree
                    .host(node)
                    .is_some_and(|host| host.renderer_id() == renderer)
                    && !self
                        .frame_tree
                        .ancestors_top_down(node)
                        .into_iter()
                        .any(|anc| {
                            self.frame_tree
                                .host(anc)
                                .is_some_and(|host| host.renderer_id() == renderer)
                        })
            })
            .collect();

        // Read before any frame lets go of the host, which may then go.
        let exit = hosts
            .host_by_id(renderer)
            .and_then(RenderProcessHost::exit)
            .unwrap_or_default();
        let focused_before = self.frame_tree.focused_frame();
        let focused_crashed_ancestor = crashed_roots
            .iter()
            .copied()
            .find(|&crashed| self.frame_tree.is_in_subtree(focused_before, crashed));

        for &node in &crashed_roots {
            // Recursively tear down every descendant below this crashed child
            // (for example, in `A -> B -> A`, inner `A` receives
            // `DestroyLocalRoot` while Process A's main frame stays alive).
            let removed_descendants = self.frame_tree.remove_children_of(node);
            self.teardown_removed_nodes(hosts, removed_descendants);

            if let Some(navigation) = self.frame_tree.take_any_navigation(node) {
                self.controller.did_stop(navigation.id);
            }
            drop(self.frame_tree.take_any_document_load(node));

            let parent_embedder = self
                .frame_tree
                .parent(node)
                .and_then(|parent| self.frame_tree.local_root_sink_of(parent));
            let release = if let Some(host) = self.frame_tree.host_mut(node) {
                host.crashed = true;
                host.exit = Some(exit);
                let sink = host.frame_sink_id.take();
                let local_token = host.local_token;
                let is_local_root = host.is_local_root();
                let site_instance = Rc::clone(&host.site_instance);
                let local_root = host.local_root;
                Some((sink, local_token, is_local_root, site_instance, local_root))
            } else {
                None
            };
            let mut crashed_embed_epoch = 0u64;
            if let Some((sink, local_token, is_local_root, site_instance, local_root)) = release {
                for nav_id in self.frame_tree.take_committing_ids_for(node, local_token) {
                    self.controller.did_stop(nav_id);
                }
                if let Some(sink) = sink {
                    hosts.revoke_all_embeds(renderer, sink);
                    if let Some((parent_renderer, parent_sink)) = parent_embedder {
                        match hosts.revoke_embed(parent_renderer, parent_sink, sink) {
                            Ok(Some(epoch)) => crashed_embed_epoch = epoch,
                            Ok(None) => {}
                            Err(_) => {
                                self.received_bad_message_from(
                                    hosts,
                                    parent_renderer,
                                    BadMessageReason::FrameSink(
                                        protocol::viz::InvalidFrameSinkMsg::EmbedsSurface,
                                    ),
                                );
                            }
                        }
                        self.frame_sinks
                            .unregister_hierarchy(&self.viz, parent_sink, sink);
                    }
                    self.frame_sinks.invalidate(&self.viz, sink);
                    self.viz_frame_tokens.remove(&sink);
                }
                self.drop_visual_state_waits_for_local_root(local_root);
                self.drop_idle_frame_waits_for_local_root(local_root);
                self.on_local_root_gone(local_root);
                if is_local_root
                    && let Some(gone) = hosts.release_local_root(&site_instance, local_root)
                {
                    gone.abandon();
                }
            }
            if let Some(parent) = self.frame_tree.parent(node)
                && let Some(parent_host) = self.frame_tree.host(parent)
                && !parent_host.crashed
                && let Some(proxy) = self.frame_tree.proxy(node, parent_host.renderer_id())
            {
                let parent_local_root = parent_host.local_root;
                parent_host.handle.send(RendererMsg::ChildFrameCrashed {
                    remote: proxy.token,
                    embed_epoch: crashed_embed_epoch,
                });
                self.mark_visual_state_dirty(parent_local_root);
            }
        }
        if let Some(crashed) = focused_crashed_ancestor {
            let fallback = std::iter::successors(self.frame_tree.parent(crashed), |&id| {
                self.frame_tree.parent(id)
            })
            .find(|&id| !self.frame_tree.is_crashed(id))
            .unwrap_or_else(|| self.frame_tree.root());
            self.set_focused_frame(fallback, None, true);
        }
        self.on_fullscreen_frames_gone(&crashed_roots);
        self.advance_visual_states();
        self.advance_idle_frames();
    }

    /// The main renderer has gone, crashed or ended (`RenderFrameHostImpl::
    /// RenderProcessGone`): the main frame is left alone, showing nothing,
    /// and what was sent to commit goes with the renderer; so does a page's
    /// own navigation, which its renderer's ending cancels (Chromium's
    /// `OnNavigationClientDisconnected`): it may have been ended for what
    /// it sent. The browser's own navigation goes on, to commit in a new
    /// renderer. What was in flight will never be acknowledged.
    fn renderer_gone(&mut self, hosts: &mut RenderProcessHosts) {
        let root = self.frame_tree.root();
        let root_local = self.frame_tree.root_local_token();
        let main_renderer = self.main_handle().id();
        let exit = hosts
            .host_by_id(main_renderer)
            .and_then(RenderProcessHost::exit)
            .unwrap_or_default();
        let remaining_proxies = self.frame_tree.all_proxies();
        let removed_children = self.frame_tree.remove_children_of(root);
        self.teardown_removed_nodes(hosts, removed_children);
        // What WebDriver asked of the renderer fails with it (its other
        // local roots' went with the main frame's children, dropped); what
        // it asks from now on waits for the next renderer (`webdriver`).
        let webdriver_failed = &mut self.webdriver_failed;
        self.webdriver_asked.retain(|&(renderer, _), (_, asking)| {
            if renderer != main_renderer {
                return true;
            }
            webdriver_failed.push((asking.command(), RequestFailure::Gone));
            false
        });
        for child_root in self.frame_tree.distinct_local_roots() {
            if child_root.local_root == root_local {
                continue;
            }
            if let Some(sink) = child_root.frame_sink_id {
                self.frame_sinks.invalidate(&self.viz, sink);
            }
            if let Some(released) =
                hosts.release_local_root(&child_root.site_instance, child_root.local_root)
            {
                if child_root.renderer_id() == main_renderer {
                    released.abandon();
                } else {
                    released.unload();
                }
            }
        }
        for (proxy_renderer, proxy) in remaining_proxies {
            if proxy_renderer != main_renderer
                && let Some(rph) = hosts.host_by_id(proxy_renderer)
            {
                rph.send_process(RendererMsg::DeleteRemoteFrame {
                    remote: proxy.token,
                    retire_epoch: 0,
                });
            }
        }
        // Viz forgets its frames now, as Chromium's view goes with its
        // renderer (`RenderWidgetHostViewAura::RenderProcessGone`, its
        // `DelegatedFrameHost` invalidating the sink): the sad tab is the
        // browser's own, and the next renderer draws on a sink of its own.
        // Nor does what it drew stand for the page as that one starts.
        let crashed_sink = self.main_frame_sink_id();
        self.frame_sinks.invalidate(&self.viz, crashed_sink);
        self.sink_drawn = false;
        let root_host = self.frame_tree.root_host_mut();
        root_host.crashed = true;
        root_host.exit = Some(exit);
        self.resize_ack_pending = None;
        if let Some((viewport_size, device_scale_factor)) = self.desired_resize.take() {
            self.visual_properties.viewport_size = viewport_size;
            self.visual_properties.device_scale_factor = device_scale_factor;
        }
        self.reset_input_router();
        self.viz_frame_tokens.clear();
        self.advance_visual_states();
        self.advance_idle_frames();
        // The sad tab shows in its place, not the page before.
        self.forget_fallback();
        self.clear_blocked_popups();
        if self.fullscreen.clear_without_ipc() {
            self.post(ContentsEvent::FullscreenChanged(false));
        }
        self.dismiss_storage_access_prompt_without_ipc();
        self.refuse_clipboard_read();
        self.cancel_javascript_dialog();
        self.close_external_protocol_dialog();
        if self
            .frame_tree
            .navigation(root)
            .is_some_and(|navigation| navigation.renderer_initiated)
            && let Some(navigation) = self.frame_tree.take_any_navigation(root)
        {
            self.controller.did_stop(navigation.id);
        }
        self.frame_tree.reset();
    }

    /// The tab closes: every local root in the tab is released, and any host
    /// whose last local root was released is asked to exit, and ended on a
    /// thread of its own ([`RenderProcessHost::shutdown`]): the tab doesn't
    /// wait for it, nor does machopo as it ends. What is returned waits,
    /// for whoever wants to (a test).
    pub fn shutdown(&mut self, hosts: &mut RenderProcessHosts) -> RenderersEnding {
        // What it waited for of a renderer another tab keeps is no one's.
        hosts.set_overdue_of(self.tab, &[]);
        hosts.set_dialog_of(self.tab, None);
        for frame in self.frame_tree.frames() {
            if let Some((old_renderer, old_loader)) = self.frame_tree.current_loader(frame) {
                Self::forget_loader(hosts, old_renderer, old_loader);
            }
        }
        let local_roots = self.frame_tree.distinct_local_roots();
        let proxies = self.frame_tree.all_proxies();
        self.stop_navigations();
        let mut ending = RenderersEnding(Vec::new());
        for host_ref in local_roots {
            if let Some(sink) = host_ref.frame_sink_id {
                self.frame_sinks.invalidate(&self.viz, sink);
            }
            if let Some(mut host) =
                hosts.release_local_root(&host_ref.site_instance, host_ref.local_root)
                && let Some(thread) = host.shutdown()
            {
                ending.0.push(thread);
            }
        }
        for (proxy_renderer, proxy) in proxies {
            if let Some(rph) = hosts.host_by_id(proxy_renderer) {
                rph.send_process(RendererMsg::DeleteRemoteFrame {
                    remote: proxy.token,
                    retire_epoch: 0,
                });
            }
        }
        self.frame_tree.reset();
        self.shut_down();
        ending
    }

    /// machopo is ending: the tab's navigations stop, and every renderer
    /// hosting a local root in this tab is asked to exit, without waiting;
    /// [`wait_for_shutdown`] waits, until a deadline every tab shares
    /// (`BrowserView::shutdown` asks every tab first).
    ///
    /// [`wait_for_shutdown`]: Self::wait_for_shutdown
    pub fn ask_to_shut_down(&mut self) {
        self.stop_navigations();
        let mut asked_renderers = Vec::new();
        for host_ref in self.frame_tree.distinct_local_roots() {
            let renderer = host_ref.renderer_id();
            if !asked_renderers.contains(&renderer) {
                asked_renderers.push(renderer);
                host_ref.handle.ask_to_shut_down();
            }
        }
    }

    /// Every frame's navigation and streaming document load stops, keeping the
    /// frame tree's local roots intact until [`wait_for_shutdown`] or
    /// [`shutdown`] releases them.
    fn stop_navigations(&mut self) {
        // Script that waits in a dialog ends with the tab, not before it.
        self.dialogs.close(JavaScriptDialogReply::Canceled);
        for frame in self.frame_tree.frames() {
            drop(self.frame_tree.take_any_navigation(frame));
            drop(self.frame_tree.take_any_document_load(frame));
        }
    }

    /// Waits for the renderer(s) [`ask_to_shut_down`](Self::ask_to_shut_down)
    /// asked to exit until `deadline` (a renderer of this process has its
    /// script stopped meanwhile): a process that hasn't exited by then is
    /// killed, a thread left, and a line says so (`shutdown::gave_up`),
    /// with how long since `asked`. What was given up on, if anything.
    pub fn wait_for_shutdown(
        &mut self,
        hosts: &mut RenderProcessHosts,
        asked: std::time::Instant,
        deadline: std::time::Instant,
    ) -> Option<crate::GaveUp> {
        let mut first_gave_up = None;
        for frame in self.frame_tree.frames() {
            if let Some((old_renderer, old_loader)) = self.frame_tree.current_loader(frame) {
                Self::forget_loader(hosts, old_renderer, old_loader);
            }
        }
        let local_roots = self.frame_tree.distinct_local_roots();
        let proxies = self.frame_tree.all_proxies();
        for host_ref in local_roots {
            if let Some(sink) = host_ref.frame_sink_id {
                self.frame_sinks.invalidate(&self.viz, sink);
            }
            let gave_up = hosts
                .release_local_root(&host_ref.site_instance, host_ref.local_root)
                .and_then(|mut host| host.wait_for_shutdown(deadline));
            match gave_up {
                Some(crate::GaveUp::Killed { pid }) => crate::shutdown::gave_up(
                    &format!("tab {}'s renderer process {pid}", self.tab.0),
                    "killed, not having exited",
                    asked.elapsed(),
                ),
                Some(crate::GaveUp::LeftRunning) => crate::shutdown::gave_up(
                    &format!("tab {}'s renderer thread", self.tab.0),
                    "left running, its script stopped but not ending",
                    asked.elapsed(),
                ),
                None => {}
            }
            if first_gave_up.is_none() {
                first_gave_up = gave_up;
            }
        }
        for (proxy_renderer, proxy) in proxies {
            if let Some(rph) = hosts.host_by_id(proxy_renderer) {
                rph.send_process(RendererMsg::DeleteRemoteFrame {
                    remote: proxy.token,
                    retire_epoch: 0,
                });
            }
        }
        self.frame_tree.reset();
        self.shut_down();
        first_gave_up
    }

    /// What goes once the tab has.
    fn shut_down(&mut self) {
        let pending_reports: Vec<u64> = self.report_deliveries.drain().map(|(_, id)| id).collect();
        for caller_id in pending_reports {
            self.post(ContentsEvent::TestReportDelivered {
                request_id: caller_id,
                ok: false,
            });
        }
        // The tab's `sessionStorage` goes with it.
        self.partition.dom_storage().forget_namespace(self.tab);
        // Replace this tab's callback slot without mutating the shared `Arc`,
        // so any still-live renderer shared with another tab keeps forwarding.
        self.launch.on_event = Arc::new(Mutex::new(Box::new(|_, _| {})));
    }
}

/// How a navigation of `load_type` uses the HTTP cache, the browser's
/// say, not the renderer's (`CalculateCacheLoadFlags`, for a `GET`: machopo's
/// navigations have no body): a reload validates, a reload bypassing it
/// doesn't read it, back and forward use it stale or not.
fn navigation_load_flags(load_type: FrameLoadType) -> LoadFlags {
    let mut flags = LoadFlags::default();
    match load_type {
        FrameLoadType::Standard => {}
        FrameLoadType::Reload => flags.validate_cache = true,
        FrameLoadType::ReloadBypassingCache => flags.bypass_cache = true,
        FrameLoadType::BackForward => flags.skip_cache_validation = true,
    }
    flags
}

/// The entries a tab with no related tabs is driven by: each as its
/// `_with`, reaching no other tab.
impl WebContents {
    /// `go_to_offset_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn go_to_offset(&mut self, hosts: &mut RenderProcessHosts, offset: isize) -> bool {
        self.go_to_offset_with(hosts, &mut Peers::none(), offset)
    }

    /// `on_navigation_body_readable_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn on_navigation_body_readable(
        &mut self,
        hosts: &mut RenderProcessHosts,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) {
        self.on_navigation_body_readable_with(hosts, &mut Peers::none(), frame, navigation_id)
    }

    /// `on_navigation_completed_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn on_navigation_completed(
        &mut self,
        hosts: &mut RenderProcessHosts,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        status: CompletionStatus,
    ) {
        self.on_navigation_completed_with(hosts, &mut Peers::none(), frame, navigation_id, status)
    }

    /// `on_navigation_response_started_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn on_navigation_response_started(
        &mut self,
        hosts: &mut RenderProcessHosts,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        head: ResponseHead,
        body: ipc::data_pipe::Consumer,
    ) {
        self.on_navigation_response_started_with(
            hosts,
            &mut Peers::none(),
            frame,
            navigation_id,
            head,
            body,
        )
    }

    /// `on_renderer_message_for_root_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn on_renderer_message_for_root(
        &mut self,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) {
        self.on_renderer_message_for_root_with(hosts, &mut Peers::none(), renderer, local_root, msg)
    }

    /// `on_navigation_event_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn on_navigation_event(&mut self, hosts: &mut RenderProcessHosts, event: ContentsEvent) {
        self.on_navigation_event_with(hosts, &mut Peers::none(), event)
    }

    /// `begin_initiated_elsewhere_with`, for a tab with no others of its browsing instance to
    /// reach.
    pub fn begin_initiated_elsewhere(
        &mut self,
        hosts: &mut RenderProcessHosts,
        navigation: InitiatedElsewhere,
        initiator: Option<InitiatorState>,
    ) {
        self.begin_initiated_elsewhere_with(hosts, &mut Peers::none(), navigation, initiator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_process_host::CreateLocalRootObserverGuard;
    use protocol::sandbox::SandboxFlags;
    use protocol::viz::{FrameSinkBadMessage, InvalidFrameSinkMsg};

    fn test_flags() -> RendererFlags {
        RendererFlags {
            test_fonts: true,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: false,
            automation: false,
            user_agent: crate::user_agent(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        }
    }

    fn test_partition() -> StoragePartition {
        StoragePartition::new(
            &crate::Profile::in_memory(),
            crate::NetworkContextParams::default(),
        )
        .unwrap()
    }

    /// A tab whose renderer nothing runs in: what it is sent is read
    /// back (`drain_detached_messages_for_testing`), and its events.
    fn detached_tab(
        flags: RendererFlags,
    ) -> (
        WebContents,
        RenderProcessHosts,
        crossbeam_channel::Receiver<ContentsEvent>,
    ) {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let (events_tx, events_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let contents = WebContents::new(
            TabId(0),
            &mut hosts,
            flags,
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(move |_, event| {
                let _ = events_tx.send(event);
            }),
        )
        .unwrap();
        (contents, hosts, events_rx)
    }

    /// `renderer` let the browser's request `id` go unanswered.
    fn let_go(
        contents: &mut WebContents,
        hosts: &mut RenderProcessHosts,
        renderer: RendererId,
        id: u64,
        reason: RequestFailure,
    ) {
        contents.on_renderer_message_for_root(
            hosts,
            renderer,
            None,
            &RendererHostMsg::RequestFailed {
                id,
                owner: RequestOwner::Ui,
                reason,
            },
        );
    }

    /// A visual state is asked of each renderer by its number of the
    /// request: the main frame's let go fails the caller's, another frame's
    /// is settled as one with no frame; a renderer swap asks the new one.
    #[test]
    fn a_visual_state_the_renderer_lets_go() {
        let (mut contents, mut hosts, events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let main_id = |contents: &WebContents| {
            contents.visual_states[0]
                .waiting
                .iter()
                .find(|wait| wait.is_main)
                .map(|wait| (wait.renderer, wait.internal_id))
                .unwrap()
        };

        contents.request_visual_state(7);
        let (renderer, id) = main_id(&contents);
        assert_eq!(renderer, main);
        // Another frame's, of another renderer.
        let other = RendererId(main.0 + 100);
        let child = local_frame_token();
        let sink = contents.frame_sink_id();
        contents.visual_states[0].waiting.push(VisualStateWait {
            internal_id: id,
            local_root: child,
            renderer: other,
            sink,
            is_main: false,
            reply: None,
        });
        let_go(
            &mut contents,
            &mut hosts,
            other,
            id,
            RequestFailure::Dropped,
        );
        assert!(contents.visual_states[0].synced_roots.contains(&child));
        assert_eq!(contents.visual_states[0].waiting.len(), 1);
        assert!(events.try_iter().all(|event| !matches!(
            event,
            ContentsEvent::VisualStateFailed { .. } | ContentsEvent::VisualStateReady { .. }
        )));
        // The main frame's, by another number: nothing.
        let_go(
            &mut contents,
            &mut hosts,
            main,
            id + 1,
            RequestFailure::Dropped,
        );
        assert_eq!(contents.visual_states.len(), 1);
        let_go(&mut contents, &mut hosts, main, id, RequestFailure::Dropped);
        assert!(contents.visual_states.is_empty());
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, ContentsEvent::VisualStateFailed { request_id: 7 }))
        );

        // Swapped for another renderer: asked of that one.
        contents.request_visual_state(8);
        let bi = contents.browsing_instance();
        let _ = contents.replace_renderer(&mut hosts, &mut Peers::none(), None, false, bi);
        let swapped = contents.renderer_id();
        assert_ne!(swapped, main);
        assert_eq!(contents.visual_states.len(), 1);
        assert_eq!(contents.visual_states[0].caller_id, 8);
        let (renderer, id) = main_id(&contents);
        assert_eq!(renderer, swapped);
        let asked = hosts
            .host_by_id(swapped)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(asked.iter().any(|(_, msg)| matches!(
            msg,
            RendererMsg::RequestVisualState { request_id } if *request_id == id
        )));
        contents.shutdown(&mut hosts);
    }

    /// An idle frame is answered by the renderer's number of the request:
    /// the main frame's let go fails the call.
    #[test]
    fn an_idle_frame_the_renderer_lets_go() {
        let (mut contents, mut hosts, events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let root = contents.frame_tree.root_local_token();
        let asked = |contents: &WebContents| {
            let wait = &contents.idle_frames[0].waiting[0];
            (wait.renderer, wait.request_id)
        };
        let ready = |request_id| RendererHostMsg::IdleFrameReady {
            request_id,
            frame_token: Some(3),
        };

        contents.request_idle_frame();
        let (renderer, id) = asked(&contents);
        assert_eq!(renderer, main);
        // Another number, or another renderer's: nothing.
        let other = RendererId(main.0 + 100);
        contents.on_renderer_message_for_root(&mut hosts, main, Some(root), &ready(id + 1));
        contents.on_renderer_message_for_root(&mut hosts, other, Some(root), &ready(id));
        let_go(
            &mut contents,
            &mut hosts,
            other,
            id,
            RequestFailure::Dropped,
        );
        assert_eq!(contents.idle_frames.len(), 1);
        contents.on_renderer_message_for_root(&mut hosts, main, Some(root), &ready(id));
        assert!(contents.idle_frames.is_empty());
        assert!(events.try_iter().any(|event| matches!(
            event,
            ContentsEvent::IdleFrameReady {
                frame_token: Some(3)
            }
        )));

        contents.request_idle_frame();
        let (_, id) = asked(&contents);
        let_go(&mut contents, &mut hosts, main, id, RequestFailure::Dropped);
        assert!(contents.idle_frames.is_empty());
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, ContentsEvent::IdleFrameFailed))
        );
        contents.shutdown(&mut hosts);
    }

    /// WebDriver's commands are the renderer's requests by its numbers:
    /// one it lets go, or whose answer it can't send, fails; a renderer
    /// swap gives the commands back to be sent again and fails the places
    /// asked; the main frame's renderer going fails what it was asked; a
    /// crashed tab's command waits for the next renderer.
    #[test]
    fn webdriver_commands_the_renderer_wont_answer() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let viewport = || WebDriverCommand::FrameViewport;
        // The caller's numbers, not the renderer's.

        contents.webdriver(101, None, viewport()).unwrap();
        contents.webdriver(102, None, viewport()).unwrap();
        let (renderer, one) = contents.webdriver_request(101).unwrap();
        assert_eq!(renderer, main);
        let (_, two) = contents.webdriver_request(102).unwrap();
        assert_ne!(one, two);
        let sent: Vec<u64> = hosts
            .host_by_id(main)
            .unwrap()
            .drain_detached_messages_for_testing()
            .into_iter()
            .filter_map(|(_, msg)| match msg {
                RendererMsg::WebDriver { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [one, two]);
        // Another renderer's failure of the number: nothing.
        let other = RendererId(main.0 + 100);
        let_go(
            &mut contents,
            &mut hosts,
            other,
            one,
            RequestFailure::Dropped,
        );
        assert!(contents.take_webdriver_failed().is_empty());
        let_go(
            &mut contents,
            &mut hosts,
            main,
            one,
            RequestFailure::ReplyRefused,
        );
        let_go(
            &mut contents,
            &mut hosts,
            main,
            two,
            RequestFailure::Dropped,
        );
        assert_eq!(
            contents.take_webdriver_failed(),
            [
                (101, RequestFailure::ReplyRefused),
                (102, RequestFailure::Dropped)
            ]
        );
        assert_eq!(contents.webdriver_request(101), None);

        // A swap: the command goes back, the place asked fails.
        contents.webdriver(103, None, viewport()).unwrap();
        let root = contents.frame_tree.root_local_token();
        contents.webdriver_asked.insert(
            (main, 1_000),
            (
                AskedOf {
                    renderer: main,
                    root,
                    placed: Placed::Nothing,
                },
                Asking::Place(Placing {
                    request_id: 104,
                    value: WebDriverValue::Null,
                    placed: Placed::Rect,
                    place: RectF::new(0.0, 0.0, 1.0, 1.0),
                }),
            ),
        );
        let bi = contents.browsing_instance();
        let _ = contents.replace_renderer(&mut hosts, &mut Peers::none(), None, false, bi);
        assert_eq!(contents.take_webdriver_dropped(), [103]);
        assert_eq!(
            contents.take_webdriver_failed(),
            [(104, RequestFailure::Dropped)]
        );
        assert!(contents.webdriver_asked.is_empty());

        // The main frame's renderer goes.
        let main = contents.renderer_id();
        contents.webdriver(105, None, viewport()).unwrap();
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            None,
            &RendererHostMsg::RendererGone,
        );
        assert!(contents.is_crashed());
        assert_eq!(
            contents.take_webdriver_failed(),
            [(105, RequestFailure::Gone)]
        );
        // Asked of the crashed tab: it waits for the next renderer.
        contents.webdriver(106, None, viewport()).unwrap();
        assert!(contents.take_webdriver_failed().is_empty());
        let bi = contents.browsing_instance();
        let _ = contents.replace_renderer(&mut hosts, &mut Peers::none(), None, false, bi);
        assert_eq!(contents.take_webdriver_dropped(), [106]);
        contents.shutdown(&mut hosts);
    }

    /// A DevTools command of a session that isn't attached isn't sent:
    /// the session's renderer is gone, as far as it goes.
    #[test]
    fn a_devtools_command_of_no_session_is_not_sent() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        assert_eq!(
            contents.devtools_message("s", "{}".to_owned(), false),
            Err(SendError::Gone)
        );
        contents.devtools_attach("s");
        assert_eq!(
            contents.devtools_message("s", "{}".to_owned(), false),
            Ok(())
        );
        contents.shutdown(&mut hosts);
    }

    /// The input router's requests the renderer lets go: an exact hit
    /// test's events go to the frame asked, a paste counts as done. Only
    /// the renderer asked, by its number.
    #[test]
    fn input_requests_the_renderer_lets_go() {
        use gfx::Transform;
        use protocol::input::Modifiers;
        use protocol::viz::HitTestFlags;

        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let other = RendererId(main.0 + 100);
        let root = contents.frame_tree.root_local_token();
        contents.resize(Size::new(400, 300), 1.0);
        // A region of the main frame's Viz can't tell: its renderer is asked.
        let region = |flags, child_count| AggregatedHitTestRegion {
            frame_sink_id: contents.frame_sink_id(),
            flags,
            rect: RectF::new(0.0, 0.0, 400.0, 300.0),
            child_count,
            transform: Transform::IDENTITY,
            device_scale_factor: 1.0,
            sorting_context_id: 0,
        };
        contents.set_hit_test_regions(Arc::from([
            region(HitTestFlags::MINE, 1),
            region(HitTestFlags::MINE.union(HitTestFlags::ASK), 0),
        ]));
        let _ = hosts
            .host_by_id(main)
            .unwrap()
            .drain_detached_messages_for_testing();

        contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        let (asked, id) = contents.input_router.pending_hit_test().unwrap();
        assert_eq!(asked, root);
        let_go(
            &mut contents,
            &mut hosts,
            other,
            id,
            RequestFailure::Dropped,
        );
        let_go(
            &mut contents,
            &mut hosts,
            main,
            id + 1,
            RequestFailure::Dropped,
        );
        assert!(contents.input_router.pending_hit_test().is_some());
        let_go(&mut contents, &mut hosts, main, id, RequestFailure::Dropped);
        assert_eq!(contents.input_router.pending_hit_test(), None);
        // Dispatched to the frame asked: awaiting its ack.
        assert_eq!(contents.input_router.input_in_flight(), 1);
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            Some(root),
            &RendererHostMsg::InputEventAck {
                frame_token: None,
                wheel_outcome: None,
                key_scroll: None,
            },
        );
        assert_eq!(contents.input_router.input_in_flight(), 0);

        // A paste delivered.
        contents.set_mac(false);
        contents.forward_input_event(InputEvent::Key(protocol::input::KeyboardEvent {
            down: true,
            key: "v".to_owned(),
            code: String::new(),
            text: String::new(),
            location: 0,
            key_code: 0,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            clipboard_token: None,
            mac_shortcuts: false,
        }));
        let token = contents.input_router.pending_paste_token().unwrap();
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            Some(root),
            &RendererHostMsg::RequestClipboardPaste { token },
        );
        contents.deliver_clipboard_paste(token, Some("pasted".to_owned()));
        assert_eq!(contents.input_router.delivered_paste(), Some((root, token)));
        let_go(
            &mut contents,
            &mut hosts,
            other,
            token.0,
            RequestFailure::Dropped,
        );
        assert!(contents.input_router.delivered_paste().is_some());
        let_go(
            &mut contents,
            &mut hosts,
            main,
            token.0,
            RequestFailure::Dropped,
        );
        assert_eq!(contents.input_router.delivered_paste(), None);
        contents.shutdown(&mut hosts);
    }

    fn test_commit_params() -> CommitParams {
        CommitParams::new(
            None,
            HistoryEntryParams {
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                manual_scroll_restoration: false,
                scroll_offset: None,
                index: 0,
                length: 1,
                entries_heard: 0,
            },
            TimeTicks::now(),
            FrameLoadType::Standard,
            SandboxFlags::NONE,
        )
    }

    /// Deterministically verifies that a new tab, `replace_renderer` (fresh
    /// and warm-reused) and `prepare_subframe_commit` (fresh and
    /// warm-reused) enqueue `VizMsg::RegisterFrameSinkId` strictly before
    /// calling `create_local_root`, and that `replace_renderer` invalidates
    /// the old sink before registering the new one.
    #[test]
    fn register_frame_sink_id_enqueued_before_create_local_root() {
        let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
        let registered = Arc::new(Mutex::new(HashSet::<FrameSinkId>::new()));
        let viz_events = Arc::new(Mutex::new(Vec::<(bool, FrameSinkId)>::new()));
        let observed = Arc::new(Mutex::new(Vec::<(FrameSinkId, bool)>::new()));
        let registered_cb = Arc::clone(&registered);
        let events_cb = Arc::clone(&viz_events);
        let observed_cb = Arc::clone(&observed);
        let _guard = CreateLocalRootObserverGuard::install(move |init| {
            let sink = init.frame_sink_id;
            let mut reg = registered_cb.lock().unwrap();
            let mut ev = events_cb.lock().unwrap();
            for msg in viz_rx.try_iter() {
                match msg {
                    VizMsg::RegisterFrameSinkId(id, _, _) => {
                        reg.insert(id);
                        ev.push((true, id));
                    }
                    VizMsg::InvalidateFrameSinkId(id) => {
                        ev.push((false, id));
                    }
                    _ => {}
                }
            }
            observed_cb
                .lock()
                .unwrap()
                .push((sink, reg.contains(&sink)));
        });

        // 0. A new tab: its main frame's.
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let initial_sink = contents.frame_sink_id();
        contents.resize(Size::new(640, 480), 1.0);

        // 1. `replace_renderer` with a fresh process.
        let bi = contents.browsing_instance();
        let _ = contents.replace_renderer(&mut hosts, &mut Peers::none(), None, false, bi);
        let sink_after_fresh_replace = contents.frame_sink_id();
        assert_ne!(sink_after_fresh_replace, initial_sink);

        // 2. `prepare_subframe_commit` launching a fresh OOPIF process for b.example.
        let root_renderer = contents.frame_tree.root_host().renderer_id();
        let root_token = contents.frame_tree.root_host().local_token;
        let child1 = contents
            .frame_tree
            .add_child_from(
                root_renderer,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("one"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let origin_b = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        let doc_b1 =
            CommittedDocument::page("https://b.example/one".to_owned(), "<p>one</p>".to_owned());
        let mut params1 = test_commit_params();
        let (b_instance, _, _) = contents
            .prepare_subframe_commit(
                &mut hosts,
                &mut Peers::none(),
                child1,
                1,
                &mut params1,
                &doc_b1,
                &origin_b,
                &CommitSource {
                    begin: None,
                    initiator_renderer: None,
                },
            )
            .expect("fresh subframe OOPIF");

        // 3. `prepare_subframe_commit` reusing warm b.example process.
        let child2 = contents
            .frame_tree
            .add_child_from(
                root_renderer,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("two"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let doc_b2 =
            CommittedDocument::page("https://b.example/two".to_owned(), "<p>two</p>".to_owned());
        let mut params2 = test_commit_params();
        let (b_instance_2, _, _) = contents
            .prepare_subframe_commit(
                &mut hosts,
                &mut Peers::none(),
                child2,
                2,
                &mut params2,
                &doc_b2,
                &origin_b,
                &CommitSource {
                    begin: None,
                    initiator_renderer: None,
                },
            )
            .expect("warm subframe OOPIF");
        assert_eq!(
            hosts.host(&b_instance).unwrap().id(),
            hosts.host(&b_instance_2).unwrap().id(),
            "second b.example subframe must reuse warm host"
        );

        // 4. `replace_renderer` reusing warm b.example process.
        let _ =
            contents.replace_renderer(&mut hosts, &mut Peers::none(), Some(b_instance), false, bi);
        let sink_after_warm_replace = contents.frame_sink_id();
        assert_ne!(sink_after_warm_replace, sink_after_fresh_replace);

        let seen = observed.lock().unwrap().clone();
        assert_eq!(seen.len(), 5, "expected 5 create_local_root calls");
        assert_eq!(seen[0].0, initial_sink);
        for (sink, registered_before) in &seen {
            assert!(
                *registered_before,
                "RegisterFrameSinkId for {sink:?} was not enqueued before create_local_root"
            );
        }

        let events = viz_events.lock().unwrap().clone();
        let inv_initial = events
            .iter()
            .position(|&(reg, id)| !reg && id == initial_sink)
            .expect("initial sink invalidated");
        let reg_fresh = events
            .iter()
            .position(|&(reg, id)| reg && id == sink_after_fresh_replace)
            .expect("fresh replace sink registered");
        assert!(inv_initial < reg_fresh);

        let inv_fresh = events
            .iter()
            .position(|&(reg, id)| !reg && id == sink_after_fresh_replace)
            .expect("fresh replace sink invalidated");
        let reg_warm = events
            .iter()
            .position(|&(reg, id)| reg && id == sink_after_warm_replace)
            .expect("warm replace sink registered");
        assert!(inv_fresh < reg_warm);

        contents.shutdown(&mut hosts);
    }

    /// Discarding an uncommitted `SwapRemoteToLocal` speculative child host
    /// retires its `LocalFrameToken` with the child's `FrameTreeNodeId` so
    /// racing parent operations still resolve the child while `SwapLocalToRemote`
    /// is in flight.
    #[test]
    fn discard_speculative_retires_child_token_with_live_node() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                parent_host.local_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();

        // Promote `child` into a remote process `r_remote`.
        let remote_token = local_frame_token();
        let remote_host = FrameHost::detached_for_testing(r_parent.0 + 1, remote_token);
        let _ = contents.frame_tree.set_speculative_host(child, remote_host);
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            child,
            remote_token,
            1,
            "https://b.example/",
            b_origin,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, remote_token, 1, "https://b.example/")
            .unwrap();

        // Simulate an uncommitted `SwapRemoteToLocal` speculative host in the
        // parent renderer, then discard it.
        let spec_token = local_frame_token();
        let spec_host = parent_host.child(spec_token);
        let _ = contents.frame_tree.set_speculative_host(child, spec_host);
        contents.discard_speculative(&mut hosts, child);

        assert_eq!(
            contents.frame_tree.lookup_local(r_parent, spec_token),
            Some(LocalLookup::Retired)
        );
        assert_eq!(
            contents.frame_tree.live_swapped_child(r_parent, spec_token),
            Some(child)
        );

        contents.shutdown(&mut hosts);
    }

    /// A frame's name change routed takes the newest name the IO thread
    /// kept behind it, which the frame gets in its place; the frame's next
    /// change goes on. A change routed nowhere takes it all the same, and
    /// what it took is no other frame's, and is set by no later change.
    #[test]
    fn a_name_change_routed_sets_the_newest_name_kept_behind_it() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let root = contents.frame_tree.root();
        let root_host = contents.frame_tree.root_host().clone();
        let renderer = root_host.renderer_id();
        let token = root_host.local_token;
        let names = hosts
            .host_by_id(renderer)
            .unwrap()
            .names_for_testing()
            .clone();
        let name = protocol::bounded_frame_name;
        let rename = |text: &str| RendererHostMsg::DidChangeName {
            frame: token,
            name: name(text),
        };

        assert_eq!(names.arrived(token, name("a")), Some(name("a")));
        assert_eq!(names.arrived(token, name("b")), None);
        assert_eq!(names.arrived(token, name("c")), None);
        let routed = hosts.route(renderer, Some(token), &rename("a"));
        assert!(
            matches!(routed, crate::site_instance::Route::LocalRoot { .. }),
            "{routed:?}"
        );
        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(token), &rename("a"));
        assert_eq!(contents.frame_tree.name(root), Some("c"));
        assert_eq!(names.arrived(token, name("d")), Some(name("d")));

        // Routed nowhere (a local root the renderer doesn't have): taken
        // all the same, for no other frame or renderer.
        assert_eq!(names.arrived(token, name("e")), None);
        let unknown = local_frame_token();
        assert!(matches!(
            hosts.route(renderer, Some(unknown), &rename("d")),
            crate::site_instance::Route::Bad(..)
        ));
        assert_eq!(names.arrived(token, name("f")), Some(name("f")));
        assert_eq!(hosts.take_newer_name(renderer, local_frame_token()), None);
        assert_eq!(
            hosts.take_newer_name(RendererId(renderer.0 + 1), token),
            None
        );
        // The next change routed, with nothing newer behind it, is set as
        // it came.
        let _ = hosts.route(renderer, Some(token), &rename("f"));
        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(token), &rename("f"));
        assert_eq!(contents.frame_tree.name(root), Some("f"));

        contents.shutdown(&mut hosts);
    }

    /// End-to-end Race B + Race C + AckFrameLifecycleEpoch verification on
    /// `WebContents`:
    /// - During a `SwapRemoteToLocal` speculative window, parent `DidChangeSrcDoc`,
    ///   `DidChangeFramePolicy`, `DidChangeName`, and child pre-commit
    ///   `OpenStorageArea` / `DidFocusFrame` / `DidUpdateReferrerPolicy` /
    ///   `UpdateState` / `DidCommitSameDocumentNavigation` /
    ///   `DidOpenDocumentInputStream` / `DidCreateChildFrame` all succeed or
    ///   absorb cleanly without killing the renderer.
    /// - Parent `DidDetachFrame` hitting the `Speculative` token cancels the
    ///   navigation, detaches the node, and retires both `current` and
    ///   `speculative` tokens until `AckFrameLifecycleEpoch` reclaims them.
    /// - Forged future `AckFrameLifecycleEpoch` kills the renderer.
    #[test]
    fn speculative_window_and_retired_parent_child_interleavings_avoid_bad_messages() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let root_token = parent_host.local_token;
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();

        // Move `child` to remote process, then install a same-parent
        // `SwapRemoteToLocal` speculative host (`spec_token`) in `r_parent`.
        let remote_token = local_frame_token();
        let remote_host = FrameHost::detached_for_testing(r_parent.0 + 1, remote_token);
        let _ = contents.frame_tree.set_speculative_host(child, remote_host);
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            child,
            remote_token,
            1,
            "https://b.example/",
            b_origin,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, remote_token, 1, "https://b.example/")
            .unwrap();

        let spec_token = local_frame_token();
        let _ = contents
            .frame_tree
            .set_speculative_host(child, parent_host.child(spec_token));

        // Parent updates srcdoc, policy, and name during the Speculative window.
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidChangeSrcDoc {
                frame: protocol::FrameToken::Local(spec_token),
                srcdoc: protocol::BoundedBigBuffer::try_new(protocol::BigBuffer::from(
                    b"<p>spec</p>".to_vec(),
                ))
                .unwrap(),
            },
        );
        assert_eq!(contents.frame_tree.srcdoc(child), Some("<p>spec</p>"));
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidChangeName {
                frame: spec_token,
                name: protocol::bounded_frame_name("renamed"),
            },
        );
        assert_eq!(contents.frame_tree.name(child), Some("renamed"));

        // Child pre-commit racing messages are absorbed cleanly (and
        // OpenStorageArea replies with `area: None` without ProcessLockMismatch).
        for msg in [
            RendererHostMsg::DidFocusFrame { frame: spec_token },
            RendererHostMsg::DidUpdateReferrerPolicy {
                frame: spec_token,
                policy: protocol::network::ReferrerPolicy::NoReferrer,
            },
            RendererHostMsg::UpdateState {
                frame: spec_token,
                manual_scroll_restoration: true,
                scroll_offset: None,
            },
            RendererHostMsg::DidOpenDocumentInputStream {
                frame: spec_token,
                url: None,
            },
            RendererHostMsg::OpenStorageArea {
                frame: spec_token,
                kind: StorageKind::Local,
                request_id: 77,
            },
        ] {
            contents.on_renderer_message_for_root(&mut hosts, r_parent, Some(root_token), &msg);
            assert!(
                !contents.is_crashed(),
                "pre-commit speculative message killed renderer: {msg:?}"
            );
        }

        // Race C: creating a grandchild under speculative `spec_token` retires
        // `late_gc` so follow-up focus messages targeting `late_gc` absorb.
        let late_gc = local_frame_token();
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidCreateChildFrame {
                parent: spec_token,
                frame: late_gc,
                name: protocol::bounded_frame_name("gc"),
                created_by_script: false,
                sandbox: SandboxFlags::NONE,
                container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
            },
        );
        assert_eq!(
            contents.frame_tree.lookup_local(r_parent, late_gc),
            Some(LocalLookup::Retired)
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidFocusFrame { frame: late_gc },
        );
        assert!(!contents.is_crashed());

        // Parent detaching `spec_token` removes the node and retires `spec_token`.
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidDetachFrame {
                frame: protocol::FrameToken::Local(spec_token),
            },
        );
        assert!(!contents.is_crashed());
        assert!(!contents.frame_tree.contains(child));
        assert_eq!(
            contents.frame_tree.lookup_local(r_parent, spec_token),
            Some(LocalLookup::Retired)
        );

        // Acking issued epochs reclaims `late_gc` and `spec_token`; forged
        // future epoch kills the renderer.
        let epoch_now = hosts.next_frame_lifecycle_epoch(r_parent).unwrap();
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            None,
            &RendererHostMsg::AckFrameLifecycleEpoch(epoch_now),
        );
        assert!(!contents.is_crashed());
        assert_eq!(contents.frame_tree.lookup_local(r_parent, late_gc), None);
        assert_eq!(contents.frame_tree.lookup_local(r_parent, spec_token), None);

        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            None,
            &RendererHostMsg::AckFrameLifecycleEpoch(epoch_now + 1),
        );
        assert!(
            contents.is_crashed(),
            "forged future AckFrameLifecycleEpoch must kill renderer"
        );

        contents.shutdown(&mut hosts);
    }

    #[test]
    fn route_message_event_absorbs_retired_port_ignores_gone_renderer_and_rejects_forged_ack() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let root_host = contents.frame_tree.root_host().clone();
        let r_main = root_host.renderer_id();
        let root_token = root_host.local_token;
        let p_out = protocol::PortId([0x31; 16]);
        let p_in = protocol::PortId([0x32; 16]);
        let ports = contents.partition.ports().clone();

        // Export a port pair and retire both ends via peer close (or overflow).
        assert!(ports.route(|router| router.export(r_main, p_out, p_in)));
        assert!(ports.route(|router| router.post(
            r_main,
            p_in,
            protocol::renderer::TransferableMessage {
                message: protocol::renderer::CloneableMessage {
                    data: protocol::RelayBuffer::copy_from_slice(&vec![0u8; 32 << 20]),
                    ..Default::default()
                },
                ..Default::default()
            }
        )));
        assert!(ports.route(|router| router.post(
            r_main,
            p_in,
            protocol::renderer::TransferableMessage {
                message: protocol::renderer::CloneableMessage {
                    data: protocol::RelayBuffer::copy_from_slice(&vec![0u8; 33 << 20]),
                    ..Default::default()
                },
                ..Default::default()
            }
        )));

        // Late `RouteMessageEvent` shipping retired `p_out` must NOT terminate `r_main`.
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_main,
            Some(root_token),
            &RendererHostMsg::RouteMessageEvent {
                source: Some(root_token),
                source_origin: protocol::Unverified::new(
                    protocol::BoundedUrl::try_new("null").unwrap(),
                ),
                target: protocol::RemoteFrameToken([0xAA; 16]),
                target_origin: None,
                message: protocol::renderer::TransferableMessage {
                    ports: vec![p_out],
                    ..Default::default()
                },
            },
        );
        assert!(
            !contents.is_crashed(),
            "retired port in late RouteMessageEvent must not kill renderer"
        );

        // Stale UI-queued `RouteMessageEvent` after IO-thread `renderer_gone`
        // for a child renderer is silently ignored without reporting bad message.
        let stale_renderer = RendererId(999);
        ports.renderer_gone(stale_renderer);
        contents.on_renderer_message_for_root(
            &mut hosts,
            stale_renderer,
            None,
            &RendererHostMsg::RouteMessageEvent {
                source: None,
                source_origin: protocol::Unverified::new(
                    protocol::BoundedUrl::try_new("null").unwrap(),
                ),
                target: protocol::RemoteFrameToken([0xBB; 16]),
                target_origin: None,
                message: protocol::renderer::TransferableMessage {
                    ports: vec![protocol::PortId([0xEE; 16])],
                    ..Default::default()
                },
            },
        );
        assert!(!contents.is_crashed());
        contents.on_renderer_message_for_root(
            &mut hosts,
            stale_renderer,
            None,
            &RendererHostMsg::RendererGone,
        );

        // Valid `AckPortEpoch(2)` reclaims retired ports, and forged future
        // `AckPortEpoch(999)` is rejected by both `hosts.route` and `WebContents`.
        assert!(matches!(
            hosts.route(r_main, None, &RendererHostMsg::AckPortEpoch(2)),
            crate::Route::EveryTab
        ));
        assert!(matches!(
            hosts.route(r_main, None, &RendererHostMsg::AckPortEpoch(999)),
            crate::Route::Bad(_, BadMessageReason::InvalidPortMessage)
        ));
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_main,
            None,
            &RendererHostMsg::AckPortEpoch(999),
        );
        assert!(
            contents.is_crashed(),
            "forged future AckPortEpoch must kill renderer"
        );

        contents.shutdown(&mut hosts);
    }

    /// A renderer's navigation the browser lets go of without beginning it
    /// (its initiator swapped out as it came) is told it failed, at the
    /// local root that asked: the renderer stops waiting for it.
    #[test]
    fn a_navigation_let_go_of_unbegun_is_told_it_failed() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let root_host = contents.frame_tree.root_host().clone();
        let renderer = root_host.renderer_id();
        let root = contents.frame_tree.root();
        let retired = local_frame_token();
        contents
            .frame_tree
            .retire_child_token(renderer, retired, root);
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(root_host.local_token),
            &RendererHostMsg::BeginNavigation {
                frame: FrameToken::Local(root_host.local_token),
                initiator: retired,
                id: 9,
                kind: BeginNavigationKind::To {
                    url: protocol::BoundedUrl::try_new("https://a.example/").unwrap(),
                    replace: false,
                    post_data: None,
                    form_submission: false,
                },
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: Default::default(),
                has_user_activation: false,
                referrer_policy: Default::default(),
            },
        );
        let sent = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [(
                    Some(at),
                    RendererMsg::RequestFailed {
                        id: 9,
                        worker: None,
                        reason: protocol::request::RequestFailure::Dropped,
                    }
                )] if *at == root_host.local_token
            ),
            "{sent:?}"
        );
        contents.shutdown(&mut hosts);
    }

    /// A navigation a renderer began of this tab's frame, from a frame of
    /// its own elsewhere (a child of another site's, setting
    /// `top.location`), waits for the task that asked no more once that
    /// renderer has gone, which won't say the task ended: it commits.
    /// Another renderer's going leaves it waiting.
    #[test]
    fn a_navigation_begun_by_a_renderer_that_went_waits_no_more() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let root_host = contents.frame_tree.root_host().clone();
        let renderer = root_host.renderer_id();
        let root = root_host.local_token;
        let drain = |hosts: &RenderProcessHosts| {
            hosts
                .host_by_id(renderer)
                .unwrap()
                .drain_detached_messages_for_testing()
        };
        let _ = drain(&hosts);
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(root),
            &RendererHostMsg::BeginNavigation {
                frame: FrameToken::Local(root),
                initiator: root,
                id: 9,
                kind: BeginNavigationKind::To {
                    url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
                    replace: false,
                    post_data: None,
                    form_submission: false,
                },
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: Default::default(),
                has_user_activation: false,
                referrer_policy: Default::default(),
            },
        );
        // As another renderer's: the one that began it there.
        let (frame, navigation_id) = contents
            .frame_tree
            .navigation_of_begin_id(renderer, 9)
            .unwrap();
        let elsewhere = RendererId(renderer.0 + 1);
        let elsewhere_root = local_frame_token();
        contents
            .frame_tree
            .navigation_mut(frame, navigation_id)
            .unwrap()
            .begin = Some(BeginSource::new(
            elsewhere,
            FrameToken::Local(elsewhere_root),
            protocol::request::Responder::new(
                RendererHandle::detached_for_testing(elsewhere.0, elsewhere_root).sender(),
                9,
                protocol::request::RequestRoute::default(),
            ),
        ));
        let _ = drain(&hosts);

        contents.on_renderer_message_from(
            &mut hosts,
            RendererId(renderer.0 + 2),
            &RendererHostMsg::RendererGone,
        );
        let sent = drain(&hosts);
        assert!(sent.is_empty(), "{sent:?}");
        assert!(contents.is_navigating(navigation_id));

        contents.on_renderer_message_from(&mut hosts, elsewhere, &RendererHostMsg::RendererGone);
        let sent = drain(&hosts);
        assert!(
            sent.iter().any(|(_, msg)| matches!(
                msg,
                RendererMsg::CommitNavigation { navigation_id: committing, .. }
                    if *committing == navigation_id
            )),
            "{sent:?}"
        );
        assert!(!contents.is_crashed());
        contents.shutdown(&mut hosts);
    }

    /// An input event's ack waited for past its deadline has the renderer
    /// not responding, till the ack comes; while its script is paused at a
    /// breakpoint the wait doesn't count, and after, counts from then.
    /// The clock is `now`, as the event loop gives it.
    #[test]
    fn a_renderer_that_doesnt_ack_input_doesnt_respond_till_it_does() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let root = contents.frame_tree.root_local_token();
        let tab = TabId(0);
        let limit = hosts.hang_timeouts().input;
        assert_eq!(contents.next_hang_deadline(&hosts), None);

        let sent = Instant::now();
        contents.forward_input_event(InputEvent::mouse_move(5.0, 5.0));
        let deadline = contents
            .next_hang_deadline(&hosts)
            .expect("an ack waited for");
        assert!(deadline >= sent + limit && deadline <= Instant::now() + limit);
        let before = deadline - Duration::from_millis(1);
        assert!(!contents.check_responsiveness(&mut hosts, before));
        assert_eq!(hosts.unresponsive_for(tab), None);
        assert!(!hosts.any_unresponsive());
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Input));
        assert!(hosts.any_unresponsive());
        // Told once: the next deadline is another wait's.
        assert_eq!(contents.next_hang_deadline(&hosts), None);
        assert!(!contents.check_responsiveness(&mut hosts, deadline + limit));

        // Without an attached DevTools session, ScriptPaused(true) is ignored
        // so a renderer cannot silence hang detection unilaterally.
        hosts.handle_process_message(main, &RendererHostMsg::ScriptPaused { paused: true });
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Input));

        // Paused at a breakpoint with an attached DevTools session: not counted.
        contents.devtools_attach("hang-session");
        hosts.handle_process_message(main, &RendererHostMsg::ScriptPaused { paused: true });
        assert_eq!(hosts.unresponsive_for(tab), None);
        assert_eq!(contents.next_hang_deadline(&hosts), None);
        assert!(!contents.check_responsiveness(&mut hosts, deadline + limit * 4));
        assert_eq!(hosts.unresponsive_for(tab), None);
        // Going on, counted from then.
        let resumed = Instant::now();
        hosts.handle_process_message(main, &RendererHostMsg::ScriptPaused { paused: false });
        contents.devtools_detach("hang-session");
        let deadline = contents
            .next_hang_deadline(&hosts)
            .expect("an ack waited for");
        assert!(deadline >= resumed + limit && deadline <= Instant::now() + limit);
        assert!(!contents.check_responsiveness(&mut hosts, deadline - Duration::from_millis(1)));
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Input));

        // The ack: responding again.
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            Some(root),
            &RendererHostMsg::InputEventAck {
                frame_token: None,
                wheel_outcome: None,
                key_scroll: None,
            },
        );
        assert!(contents.check_responsiveness(&mut hosts, deadline + limit));
        assert_eq!(hosts.unresponsive_for(tab), None);
        assert!(!hosts.any_unresponsive());
        assert_eq!(contents.next_hang_deadline(&hosts), None);
        contents.shutdown(&mut hosts);
    }

    /// A commit carries its document's Content Security Policies to the
    /// renderer, as their text and what they were delivered with: here an
    /// `about:blank`'s, which are its initiator's, `'self'` still the
    /// initiator's origin.
    #[test]
    fn a_commit_carries_its_documents_content_security_policies() {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};

        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let root = contents.frame_tree.root_local_token();
        let frame = contents.frame_tree.root();
        let initiator = SelfSource::new("https", "initiator.test", Some(8443));
        let policies: Arc<[Policy]> = [
            Policy::parse(
                "img-src 'self' data:",
                Disposition::Enforce,
                Delivery::Header,
                &initiator,
            ),
            Policy::parse(
                "font-src 'none'",
                Disposition::Report,
                Delivery::Meta,
                &initiator,
            ),
        ]
        .into();
        contents
            .frame_tree
            .set_content_security_policies_for_testing(frame, policies.clone());
        let drain = |hosts: &RenderProcessHosts| {
            hosts
                .host_by_id(main)
                .unwrap()
                .drain_detached_messages_for_testing()
        };
        let _ = drain(&hosts);
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            Some(root),
            &RendererHostMsg::BeginNavigation {
                frame: FrameToken::Local(root),
                initiator: root,
                id: 9,
                kind: BeginNavigationKind::To {
                    url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
                    replace: false,
                    post_data: None,
                    form_submission: false,
                },
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: Default::default(),
                has_user_activation: false,
                referrer_policy: Default::default(),
            },
        );
        contents.on_renderer_message_from(
            &mut hosts,
            main,
            &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9] },
        );
        let carried = drain(&hosts)
            .into_iter()
            .find_map(|(_, msg)| match msg {
                RendererMsg::CommitNavigation {
                    content_security_policies,
                    ..
                } => Some(content_security_policies),
                _ => None,
            })
            .expect("a commit sent");
        assert!(!carried.and_deny_all);
        assert_eq!(carried.to_site(), policies.as_ref());
        let _ = contents.shutdown(&mut hosts);
    }

    #[test]
    fn the_media_urls_of_a_document_go_as_another_takes_its_place() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let root = contents.frame_tree.root_local_token();
        let known = |hosts: &RenderProcessHosts, loader: u64| {
            hosts.host_by_id(main).unwrap().knows_media_urls_of(loader)
        };
        let mut loaders = Vec::new();
        for id in [9, 10] {
            contents.on_renderer_message_for_root(
                &mut hosts,
                main,
                Some(root),
                &RendererHostMsg::BeginNavigation {
                    frame: FrameToken::Local(root),
                    initiator: root,
                    id,
                    kind: BeginNavigationKind::To {
                        url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
                        replace: false,
                        post_data: None,
                        form_submission: false,
                    },
                    devtools_initiator: None,
                    history_in_new_child_frame: false,
                    load_flags: Default::default(),
                    has_user_activation: false,
                    referrer_policy: Default::default(),
                },
            );
            contents.on_renderer_message_from(
                &mut hosts,
                main,
                &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![id] },
            );
            let (navigation_id, loader) = hosts
                .host_by_id(main)
                .unwrap()
                .drain_detached_messages_for_testing()
                .into_iter()
                .find_map(|(_, msg)| match msg {
                    RendererMsg::CommitNavigation {
                        navigation_id,
                        loader,
                        ..
                    } => Some((navigation_id, loader)),
                    _ => None,
                })
                .expect("a commit sent");
            // The one there may ask for more until the other is.
            assert!(loaders.iter().all(|earlier| known(&hosts, *earlier)));
            contents.on_renderer_message_for_root(
                &mut hosts,
                main,
                Some(root),
                &RendererHostMsg::DidCommitNavigation {
                    frame: root,
                    navigation_id,
                    url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
                },
            );
            assert!(loaders.iter().all(|earlier| !known(&hosts, *earlier)));
            assert!(known(&hosts, loader));
            loaders.push(loader);
        }
        let _ = contents.shutdown(&mut hosts);
    }

    /// A commit waited for past its deadline has the renderer not
    /// responding till it is answered; the tab closing lets go of what it
    /// waited for, of a renderer that stays (a worker keeps it).
    #[test]
    fn a_renderer_that_doesnt_commit_doesnt_respond_till_it_answers() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let root = contents.frame_tree.root_local_token();
        let tab = TabId(0);
        let limit = hosts.hang_timeouts().commit;
        let drain = |hosts: &RenderProcessHosts| {
            hosts
                .host_by_id(main)
                .unwrap()
                .drain_detached_messages_for_testing()
        };
        let _ = drain(&hosts);
        let sent = Instant::now();
        contents.on_renderer_message_for_root(
            &mut hosts,
            main,
            Some(root),
            &RendererHostMsg::BeginNavigation {
                frame: FrameToken::Local(root),
                initiator: root,
                id: 9,
                kind: BeginNavigationKind::To {
                    url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
                    replace: false,
                    post_data: None,
                    form_submission: false,
                },
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: Default::default(),
                has_user_activation: false,
                referrer_policy: Default::default(),
            },
        );
        // Sent once the task that began it has ended.
        contents.on_renderer_message_from(
            &mut hosts,
            main,
            &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9] },
        );
        let commit = drain(&hosts)
            .into_iter()
            .find_map(|(_, msg)| match msg {
                RendererMsg::CommitNavigation {
                    browser_request_id, ..
                } => Some(browser_request_id),
                _ => None,
            })
            .expect("a commit sent");
        let deadline = contents
            .next_hang_deadline(&hosts)
            .expect("a commit waited for");
        assert!(deadline >= sent + limit && deadline <= Instant::now() + limit);
        assert!(!contents.check_responsiveness(&mut hosts, deadline - Duration::from_millis(1)));
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Commit));

        let_go(
            &mut contents,
            &mut hosts,
            main,
            commit,
            RequestFailure::Dropped,
        );
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert_eq!(hosts.unresponsive_for(tab), None);

        // Overdue again, then the tab closes: no one's any more.
        contents.forward_input_event(InputEvent::mouse_move(5.0, 5.0));
        let deadline = contents
            .next_hang_deadline(&hosts)
            .expect("an ack waited for");
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert!(hosts.any_unresponsive());
        assert!(hosts.increment_worker_ref(main));
        let _ = contents.shutdown(&mut hosts);
        assert!(hosts.host_by_id(main).is_some(), "the worker keeps it");
        assert!(!hosts.any_unresponsive());
    }

    /// A select's dropdown is answered with its request's number: closed,
    /// with its result; replaced by its local root's next one, or hidden by
    /// the renderer, with nothing (the renderer closed it itself).
    #[test]
    fn a_dropdown_is_answered_by_its_number() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let root_host = contents.frame_tree.root_host().clone();
        let renderer = root_host.renderer_id();
        let root = root_host.local_token;
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        let show = |id| RendererHostMsg::ShowPopupMenu {
            id,
            menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
                bounds: gfx::RectF::new(0.0, 0.0, 100.0, 20.0),
                font_size: 13.0,
                color: gfx::Color::BLACK,
                items: Vec::new(),
                selected: None,
                right_aligned: false,
            }),
        };
        let accepted = protocol::renderer::PopupMenuResult::Accepted {
            index: 0,
            by_keyboard: false,
        };

        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &show(1));
        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &show(2));
        contents.popup_menu_closed(accepted);
        let answers = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(
            matches!(
                answers.as_slice(),
                [(
                    Some(at),
                    RendererMsg::PopupMenuClosed {
                        id: 2,
                        result: protocol::renderer::PopupMenuResult::Accepted { .. },
                    }
                )] if *at == root
            ),
            "{answers:?}"
        );

        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &show(3));
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(root),
            &RendererHostMsg::HidePopupMenu,
        );
        contents.popup_menu_closed(accepted);
        let answers = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(answers.is_empty(), "{answers:?}");
        contents.shutdown(&mut hosts);
    }

    /// One dropdown a tab: another local root's gives way, canceled with
    /// its own number (and one with nowhere to go is canceled with its);
    /// one whose local root went is told nothing (the renderer forgets it
    /// with the root).
    #[test]
    fn a_dropdown_gives_way_to_another_roots() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let parent_host = contents.frame_tree.root_host().clone();
        let renderer = parent_host.renderer_id();
        let root = parent_host.local_token;
        // A child frame that is a local root of its own in the same renderer
        // (a page of the site within one of another).
        let child = contents
            .frame_tree
            .add_child_from(
                renderer,
                root,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let child_root = local_frame_token();
        let child_host = FrameHost::new_local_root(
            Rc::clone(&parent_host.site_instance),
            hosts.host_by_id(renderer).unwrap().handle_for(child_root),
            child_root,
            FrameSinkId {
                client_id: 1,
                sink_id: 2,
            },
        );
        let _ = contents.frame_tree.set_speculative_host(child, child_host);
        contents.frame_tree.committing_on(
            child,
            child_root,
            1,
            "https://a.example/",
            CommittedOrigin {
                origin: url::Url::parse("https://a.example/").unwrap().origin(),
                local: false,
            },
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_root, 1, "https://a.example/")
            .unwrap();
        assert!(
            contents
                .frame_tree
                .live_local_root_host(child_root)
                .is_some()
        );
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        let show = |id| RendererHostMsg::ShowPopupMenu {
            id,
            menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
                bounds: gfx::RectF::new(0.0, 0.0, 100.0, 20.0),
                font_size: 13.0,
                color: gfx::Color::BLACK,
                items: Vec::new(),
                selected: None,
                right_aligned: false,
            }),
        };

        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &show(1));
        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(child_root), &show(2));
        let answers = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        let canceled = protocol::renderer::PopupMenuResult::Canceled { by_press: false };
        assert!(
            matches!(
                answers.as_slice(),
                [
                    (Some(first), RendererMsg::PopupMenuClosed { id: 1, result: a }),
                    (Some(second), RendererMsg::PopupMenuClosed { id: 2, result: b }),
                ] if *first == root && *second == child_root && *a == canceled && *b == canceled
            ),
            "{answers:?}"
        );

        contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &show(3));
        contents.on_local_root_gone(root);
        contents
            .popup_menu_closed(protocol::renderer::PopupMenuResult::Canceled { by_press: false });
        let answers = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(answers.is_empty(), "{answers:?}");
        contents.shutdown(&mut hosts);
    }

    #[test]
    fn surface_range_tracks_same_token_resize_and_cross_site_fallback() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let initial = contents.surface_id();
        assert_eq!(initial.local_surface_id.parent_sequence_number, 0);
        assert_eq!(contents.surface_range(), SurfaceRange::single(initial));

        // First resize bumps sequence to 1 and exposes same-token fallback from seq 0.
        contents.resize(Size::new(400, 300), 1.0);
        let after_first = contents.surface_id();
        assert_eq!(after_first.local_surface_id.parent_sequence_number, 1);
        assert_eq!(
            after_first.local_surface_id.embed_token,
            initial.local_surface_id.embed_token
        );
        assert_eq!(
            contents.surface_range(),
            SurfaceRange::new(Some(initial), after_first)
        );

        // Second resize bumps sequence monotonically to 2 while keeping seq 0 lower bound.
        contents.resize(Size::new(500, 400), 1.0);
        let after_second = contents.surface_id();
        assert_eq!(after_second.local_surface_id.parent_sequence_number, 2);
        assert_eq!(
            contents.surface_range(),
            SurfaceRange::new(Some(initial), after_second)
        );

        // Cross-site paint holding fallback takes precedence over same-token lower bound.
        let fallback = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 99,
                sink_id: 7,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 5,
                child_sequence_number: 0,
                embed_token: EmbedToken([0xaa; 16]),
            },
        };
        let now = Instant::now();
        contents.fallback_sink = Some((
            fallback,
            now.checked_add(WebContents::FALLBACK_SINK_TIMEOUT)
                .unwrap_or(now),
        ));
        assert_eq!(
            contents.surface_range(),
            SurfaceRange::new(Some(fallback), after_second)
        );

        contents.shutdown(&mut hosts);
    }

    /// The renderer draws nothing while its script waits in a dialog: what
    /// the page before drew isn't shown under the main frame's, which would
    /// have it say what the page before never did. A document not yet in
    /// opens none.
    #[test]
    fn a_dialog_never_shows_over_the_page_before() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let (renderer, main_root, child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let fallback = Some((
            SurfaceId {
                frame_sink_id: FrameSinkId {
                    client_id: 99,
                    sink_id: 7,
                },
                local_surface_id: LocalSurfaceId::default(),
            },
            Instant::now(),
        ));
        let mut open = |contents: &mut WebContents, root, frame| {
            let dialog = protocol::renderer::JavaScriptDialog {
                message: protocol::bounded_dialog_text(""),
                kind: JavaScriptDialogType::Alert,
            };
            let msg = RendererHostMsg::RunModalDialog {
                request_id: 1,
                frame,
                dialog,
            };
            contents.on_renderer_message_for_root(&mut hosts, renderer, Some(root), &msg);
            assert!(!contents.is_crashed());
        };
        contents.fallback_sink = fallback;
        open(&mut contents, child_root, child_root);
        assert_eq!(contents.fallback_sink, fallback, "not the main frame's");
        open(&mut contents, main_root, main_root);
        assert_eq!(contents.fallback_sink, None);

        contents.set_javascript_dialogs_enabled(true);
        let coming = local_frame_token();
        let host = contents.frame_tree.root_host().child(coming);
        let _ = contents.frame_tree.set_speculative_host(child, host);
        open(&mut contents, main_root, coming);
        assert_eq!(contents.javascript_dialog(), None);
        open(&mut contents, main_root, main_root);
        assert!(contents.javascript_dialog().is_some());
        contents.shutdown(&mut hosts);
    }

    /// Browser validates parent-allocated `LocalSurfaceId`s (token match and
    /// monotonicity), forwards `UpdateVisualProperties` directly to `current`
    /// without echoing `SetRemoteFrameSurface` back to the parent, tolerates
    /// stale cross-swap tokens without killing the parent, cascades DSF changes
    /// only through the main root (never dual-writing promoted children), and
    /// keeps unpromoted `speculative` hosts updated under their own tokens.
    #[test]
    fn synchronize_child_visual_properties_validates_parent_lsid_without_echo_and_cascades_dsf() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        contents.resize(Size::new(400, 300), 1.0);

        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                parent_host.local_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();

        // Install a promoted cross-process `current` host with token `T_cur` at seq=1,
        // plus a parent proxy pointing to it.
        let tok_cur = EmbedToken([0x22; 16]);
        let child_token = local_frame_token();
        let (mut cur_host, cur_rx) = FrameHost::channel_for_testing(r_parent.0 + 1, child_token);
        cur_host.visual_properties = Some(VisualProperties {
            viewport_size: Size::new(100, 80),
            device_scale_factor: 1.0,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: tok_cur,
            },
            viewport_intersection: Some(RectF::new(0.0, 0.0, 100.0, 80.0)),
            throttled: false,
            scrolling_disabled: false,
        });
        let _ = contents.frame_tree.set_speculative_host(child, cur_host);
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            child,
            child_token,
            1,
            "https://b.example/",
            b_origin,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_token, 1, "https://b.example/")
            .unwrap();
        let remote_tok = remote_frame_token();
        contents.frame_tree.insert_proxy(
            child,
            r_parent,
            RemoteFrameProxy {
                token: remote_tok,
                site_instance: Rc::clone(&parent_host.site_instance),
            },
        );

        // Install a concurrent unpromoted `speculative` host with its own token `T_spec`.
        let tok_spec = EmbedToken([0x33; 16]);
        let spec_token = local_frame_token();
        let (mut spec_host, spec_rx) = FrameHost::channel_for_testing(r_parent.0 + 2, spec_token);
        spec_host.visual_properties = Some(VisualProperties {
            viewport_size: Size::new(100, 80),
            device_scale_factor: 1.0,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: tok_spec,
            },
            viewport_intersection: Some(RectF::new(0.0, 0.0, 100.0, 80.0)),
            throttled: false,
            scrolling_disabled: false,
        });
        let _ = contents.frame_tree.set_speculative_host(child, spec_host);

        // Drain initial setup messages sent to parent.
        let parent_host_entry = hosts.host(&parent_host.site_instance).unwrap();
        let _ = parent_host_entry.drain_detached_messages_for_testing();
        let _ = cur_rx.drain_browser_messages_for_testing();
        let _ = spec_rx.drain_browser_messages_for_testing();

        // 1. Valid parent-allocated resize (T_cur, seq=2) forwards directly to
        //    `current` (and updates `speculative` under `T_spec`) with ZERO
        //    `SetRemoteFrameSurface` echo back to parent.
        contents.synchronize_child_visual_properties(
            r_parent,
            remote_tok,
            SizeF::new(160.0, 120.0),
            RectF::new(0.0, 0.0, 160.0, 120.0),
            true,
            false,
            Some(LocalSurfaceId {
                parent_sequence_number: 2,
                child_sequence_number: 99, // untrusted child_seq must be ignored
                embed_token: tok_cur,
            }),
        );
        let parent_msgs = hosts
            .host(&parent_host.site_instance)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(
            !parent_msgs
                .iter()
                .any(|(_, m)| matches!(m, RendererMsg::SetRemoteFrameSurface { .. })),
            "resize must not echo SetRemoteFrameSurface back to parent"
        );
        let cur_msgs = cur_rx.drain_browser_messages_for_testing();
        assert_eq!(cur_msgs.len(), 1);
        let RendererMsg::UpdateVisualProperties(cur_vp) = &cur_msgs[0].1 else {
            panic!("expected UpdateVisualProperties for current");
        };
        assert_eq!(cur_vp.viewport_size, Size::new(160, 120));
        assert_eq!(cur_vp.local_surface_id.parent_sequence_number, 2);
        assert_eq!(cur_vp.local_surface_id.child_sequence_number, 0);
        assert_eq!(cur_vp.local_surface_id.embed_token, tok_cur);

        let spec_msgs = spec_rx.drain_browser_messages_for_testing();
        assert_eq!(spec_msgs.len(), 1);
        let RendererMsg::UpdateVisualProperties(spec_vp) = &spec_msgs[0].1 else {
            panic!("expected UpdateVisualProperties for speculative");
        };
        assert_eq!(spec_vp.viewport_size, Size::new(160, 120));
        assert_eq!(spec_vp.local_surface_id.embed_token, tok_spec);
        assert_eq!(spec_vp.local_surface_id.parent_sequence_number, 2);

        // 2. Stale old EmbedToken (across Remote -> Remote swap) does NOT kill
        //    parent or mutate `current`, while still saving geometry for `speculative`.
        let stale_tok = EmbedToken([0x99; 16]);
        contents.synchronize_child_visual_properties(
            r_parent,
            remote_tok,
            SizeF::new(180.0, 130.0),
            RectF::new(0.0, 0.0, 180.0, 130.0),
            true,
            false,
            Some(LocalSurfaceId {
                parent_sequence_number: 9,
                child_sequence_number: 0,
                embed_token: stale_tok,
            }),
        );
        assert!(!contents.is_crashed());
        assert!(
            cur_rx.drain_browser_messages_for_testing().is_empty(),
            "stale EmbedToken must not mutate current"
        );
        assert_eq!(
            contents
                .frame_tree
                .host(child)
                .unwrap()
                .visual_properties
                .unwrap()
                .local_surface_id
                .parent_sequence_number,
            2
        );
        assert_eq!(
            spec_rx.drain_browser_messages_for_testing().len(),
            1,
            "speculative still receives updated ChildReportedGeometry"
        );

        // 3. Regressed parent_sequence_number (seq=1 < seq=2) is ignored for
        //    geometry/lsid (strictly monotonic), never overwriting viewport_size.
        contents.synchronize_child_visual_properties(
            r_parent,
            remote_tok,
            SizeF::new(90.0, 70.0),
            RectF::new(0.0, 0.0, 90.0, 70.0),
            true,
            false,
            Some(LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: tok_cur,
            }),
        );
        let cur_after_regress = contents
            .frame_tree
            .host(child)
            .unwrap()
            .visual_properties
            .unwrap();
        assert_eq!(cur_after_regress.local_surface_id.parent_sequence_number, 2);
        assert_eq!(cur_after_regress.viewport_size, Size::new(160, 120));
        let _ = cur_rx.drain_browser_messages_for_testing();
        let _ = spec_rx.drain_browser_messages_for_testing();

        // 4. `local_surface_id: None` updates only intersection/throttled/scrolling
        //    without altering `viewport_size`, `dsf`, or `local_surface_id`.
        contents.synchronize_child_visual_properties(
            r_parent,
            remote_tok,
            SizeF::new(220.0, 150.0),
            RectF::default(),
            true,
            true,
            None,
        );
        let cur_after_none = contents
            .frame_tree
            .host(child)
            .unwrap()
            .visual_properties
            .unwrap();
        assert_eq!(cur_after_none.viewport_size, Size::new(160, 120));
        assert_eq!(cur_after_none.local_surface_id.parent_sequence_number, 2);
        assert!(cur_after_none.throttled);
        assert!(cur_after_none.scrolling_disabled);
        let _ = cur_rx.drain_browser_messages_for_testing();
        let _ = spec_rx.drain_browser_messages_for_testing();

        // 5. Top-level DSF change in `WebContents::resize` updates the main
        //    local root and unpromoted `speculative`, but does NOT dual-write
        //    the promoted `current` child (which receives DSF top-down from parent).
        let _ = hosts
            .host(&parent_host.site_instance)
            .unwrap()
            .drain_detached_messages_for_testing();
        contents.resize(Size::new(800, 600), 2.0);
        assert!(
            cur_rx.drain_browser_messages_for_testing().is_empty(),
            "DSF change must cascade from parent instead of dual-writing current"
        );
        assert_eq!(
            contents
                .frame_tree
                .host(child)
                .unwrap()
                .visual_properties
                .unwrap()
                .local_surface_id
                .parent_sequence_number,
            2
        );
        let spec_dsf_msgs = spec_rx.drain_browser_messages_for_testing();
        assert_eq!(spec_dsf_msgs.len(), 1);
        let RendererMsg::UpdateVisualProperties(spec_dsf_vp) = &spec_dsf_msgs[0].1 else {
            panic!("expected UpdateVisualProperties for speculative on DSF change");
        };
        assert_eq!(spec_dsf_vp.device_scale_factor, 2.0);
        assert_eq!(spec_dsf_vp.local_surface_id.embed_token, tok_spec);

        contents.shutdown(&mut hosts);
    }

    /// A cross-process focus traversal waits on no one: a Tab started
    /// meanwhile, in whichever frame, replaces it (the last one's answer
    /// is then nothing), and a target that fails the
    /// `AdvanceFocus`, or can't be sent it, is passed: the traversal goes
    /// on past it in its parent's local root.
    /// A window's message to a frame whose renderer's channel has gone (the
    /// browser yet to hear) went nowhere: the ports it ships are closed, and
    /// the poster's ends told, not left with a renderer that will never
    /// have them.
    #[test]
    fn the_ports_of_a_window_message_not_sent_are_closed() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let root_token = parent_host.local_token;
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let child_token = local_frame_token();
        let (child_host, child_rx) = FrameHost::channel_for_testing(r_parent.0 + 1, child_token);
        let _ = contents.frame_tree.set_speculative_host(child, child_host);
        let origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            child,
            child_token,
            1,
            "https://b.example/",
            origin,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_token, 1, "https://b.example/")
            .unwrap();
        let remote = remote_frame_token();
        contents.frame_tree.insert_proxy(
            child,
            r_parent,
            RemoteFrameProxy {
                token: remote,
                site_instance: Rc::clone(&parent_host.site_instance),
            },
        );
        let parent_messages = |hosts: &RenderProcessHosts| {
            hosts
                .host(&parent_host.site_instance)
                .unwrap()
                .drain_detached_messages_for_testing()
        };
        let ports = contents.partition.ports().clone();
        let post = |contents: &mut WebContents, hosts: &mut RenderProcessHosts, shipped| {
            contents.on_renderer_message_for_root(
                hosts,
                r_parent,
                Some(root_token),
                &RendererHostMsg::RouteMessageEvent {
                    source: None,
                    source_origin: protocol::Unverified::new(
                        protocol::BoundedUrl::try_new("null").unwrap(),
                    ),
                    target: remote,
                    target_origin: None,
                    message: protocol::renderer::TransferableMessage {
                        ports: vec![shipped],
                        ..Default::default()
                    },
                },
            );
        };
        let (shipped, staying) = (protocol::PortId([0x41; 16]), protocol::PortId([0x42; 16]));
        assert!(ports.route(|router| router.export(r_parent, shipped, staying)));
        parent_messages(&hosts);

        child_rx.close_for_testing();
        post(&mut contents, &mut hosts, shipped);
        assert!(!contents.is_crashed());
        let heard = parent_messages(&hosts);
        assert!(
            heard.iter().any(|(_, msg)| matches!(
                msg,
                RendererMsg::PortClosed { port, .. } if *port == staying
            )),
            "{heard:?}"
        );
        // Nothing of the pipe is left: the poster's late message through
        // its end is taken, its renderer not at fault.
        assert!(ports.route(|router| router.post(
            r_parent,
            staying,
            protocol::renderer::TransferableMessage::default()
        )));
        contents.shutdown(&mut hosts);
    }

    #[test]
    fn route_message_event_refuses_null_target_origin_for_opaque_target() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let root_token = parent_host.local_token;
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::ORIGIN,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let child_token = local_frame_token();
        let (child_host, child_rx) = FrameHost::channel_for_testing(r_parent.0 + 1, child_token);
        let _ = contents.frame_tree.set_speculative_host(child, child_host);
        contents.frame_tree.committing_on(
            child,
            child_token,
            1,
            "https://b.example/sandboxed",
            CommittedOrigin::opaque(),
            SandboxFlags::ORIGIN,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_token, 1, "https://b.example/sandboxed")
            .unwrap();
        let remote = remote_frame_token();
        contents.frame_tree.insert_proxy(
            child,
            r_parent,
            RemoteFrameProxy {
                token: remote,
                site_instance: Rc::clone(&parent_host.site_instance),
            },
        );

        let send = |contents: &mut WebContents,
                    hosts: &mut RenderProcessHosts,
                    target_origin: Option<&str>| {
            contents.on_renderer_message_for_root(
                hosts,
                r_parent,
                Some(root_token),
                &RendererHostMsg::RouteMessageEvent {
                    source: None,
                    source_origin: protocol::Unverified::new(
                        protocol::BoundedUrl::try_new("null").unwrap(),
                    ),
                    target: remote,
                    target_origin: target_origin.map(|s| protocol::BoundedUrl::try_new(s).unwrap()),
                    message: protocol::renderer::TransferableMessage::default(),
                },
            );
        };

        // Named `"null"` target_origin MUST be dropped even when target is opaque.
        send(&mut contents, &mut hosts, Some("null"));
        assert!(
            child_rx.drain_browser_messages_for_testing().is_empty(),
            "browser router must not deliver target_origin=\"null\" to an opaque target"
        );

        // Wildcard (`None`) delivers normally.
        send(&mut contents, &mut hosts, None);
        assert!(
            child_rx
                .drain_browser_messages_for_testing()
                .iter()
                .any(|(_, msg)| matches!(msg, RendererMsg::PostMessageEvent { .. })),
            "wildcard target_origin must still deliver to an opaque target"
        );
        contents.shutdown(&mut hosts);
    }

    #[test]
    fn a_focus_traversal_is_replaced_and_goes_past_a_target_that_fails() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let parent_host = contents.frame_tree.root_host().clone();
        let r_parent = parent_host.renderer_id();
        let root_token = parent_host.local_token;
        let child = contents
            .frame_tree
            .add_child_from(
                r_parent,
                root_token,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let child_token = local_frame_token();
        let (child_host, child_rx) = FrameHost::channel_for_testing(r_parent.0 + 1, child_token);
        let r_child = child_host.renderer_id();
        let _ = contents.frame_tree.set_speculative_host(child, child_host);
        let origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            child,
            child_token,
            1,
            "https://b.example/",
            origin,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_token, 1, "https://b.example/")
            .unwrap();
        let remote = remote_frame_token();
        contents.frame_tree.insert_proxy(
            child,
            r_parent,
            RemoteFrameProxy {
                token: remote,
                site_instance: Rc::clone(&parent_host.site_instance),
            },
        );
        let parent_messages = |hosts: &RenderProcessHosts| {
            hosts
                .host(&parent_host.site_instance)
                .unwrap()
                .drain_detached_messages_for_testing()
        };
        let advances = |messages: Vec<(Option<LocalFrameToken>, RendererMsg)>| {
            messages
                .into_iter()
                .filter_map(|(_, msg)| match msg {
                    RendererMsg::AdvanceFocus {
                        request_id, from, ..
                    } => Some((request_id, from)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let tab_into_child = |contents: &mut WebContents, hosts: &mut RenderProcessHosts| {
            contents.on_renderer_message_for_root(
                hosts,
                r_parent,
                Some(root_token),
                &RendererHostMsg::AdvanceFocusIntoRemote {
                    request_id: None,
                    remote,
                    reverse: false,
                },
            );
        };
        parent_messages(&hosts);
        let _ = child_rx.drain_browser_messages_for_testing();

        // A Tab into the child, and another before it lands: the second
        // replaces the first, whose answer is then nothing.
        tab_into_child(&mut contents, &mut hosts);
        tab_into_child(&mut contents, &mut hosts);
        let [
            (first, AdvanceFocusFrom::Parent),
            (second, AdvanceFocusFrom::Parent),
        ] = advances(child_rx.drain_browser_messages_for_testing())[..]
        else {
            panic!("two AdvanceFocus into the child");
        };
        assert!(contents.focus_advance_pending());
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_child,
            Some(child_token),
            &RendererHostMsg::DidAdvanceFocus {
                request_id: first,
                landed: true,
            },
        );
        assert!(
            contents.focus_advance_pending(),
            "the first's answer is nothing"
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_child,
            Some(child_token),
            &RendererHostMsg::DidAdvanceFocus {
                request_id: second,
                landed: true,
            },
        );
        assert!(!contents.focus_advance_pending());

        // A Tab in the child before the traversal into it has landed:
        // one of its own, which replaces it, from the child up.
        tab_into_child(&mut contents, &mut hosts);
        let [(replaced, AdvanceFocusFrom::Parent)] =
            advances(child_rx.drain_browser_messages_for_testing())[..]
        else {
            panic!("an AdvanceFocus into the child");
        };
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_child,
            Some(child_token),
            &RendererHostMsg::TakeFocus { reverse: false },
        );
        let [(up, AdvanceFocusFrom::Child(from))] = advances(parent_messages(&hosts))[..] else {
            panic!("an AdvanceFocus past the child in the parent");
        };
        assert_eq!(from, remote);
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_child,
            Some(child_token),
            &RendererHostMsg::DidAdvanceFocus {
                request_id: replaced,
                landed: true,
            },
        );
        assert!(
            contents.focus_advance_pending(),
            "the replaced one's answer is nothing"
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidAdvanceFocus {
                request_id: up,
                landed: true,
            },
        );
        assert!(!contents.focus_advance_pending());

        // The child fails it: the traversal goes on past it in the parent.
        // Another renderer's request of the same number is not it.
        tab_into_child(&mut contents, &mut hosts);
        let [(failed, AdvanceFocusFrom::Parent)] =
            advances(child_rx.drain_browser_messages_for_testing())[..]
        else {
            panic!("an AdvanceFocus into the child");
        };
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::RequestFailed {
                id: failed,
                owner: RequestOwner::Ui,
                reason: RequestFailure::Dropped,
            },
        );
        assert!(advances(parent_messages(&hosts)).is_empty());
        assert!(contents.focus_advance_pending());
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_child,
            Some(child_token),
            &RendererHostMsg::RequestFailed {
                id: failed,
                owner: RequestOwner::Ui,
                reason: RequestFailure::Dropped,
            },
        );
        let [(past, AdvanceFocusFrom::Child(from))] = advances(parent_messages(&hosts))[..] else {
            panic!("an AdvanceFocus past the child in the parent");
        };
        assert_eq!(from, remote);
        assert!(contents.focus_advance_pending());
        contents.on_renderer_message_for_root(
            &mut hosts,
            r_parent,
            Some(root_token),
            &RendererHostMsg::DidAdvanceFocus {
                request_id: past,
                landed: true,
            },
        );
        assert!(!contents.focus_advance_pending());

        // It can't be sent: the same, there and then.
        child_rx.close_for_testing();
        tab_into_child(&mut contents, &mut hosts);
        let [(_, AdvanceFocusFrom::Child(from))] = advances(parent_messages(&hosts))[..] else {
            panic!("an AdvanceFocus past the child in the parent");
        };
        assert_eq!(from, remote);

        contents.shutdown(&mut hosts);
    }

    #[test]
    fn resize_interactive_backpressures_until_viz_activation_and_flushes_latest() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let main_sink = contents.frame_sink_id();
        let site = Rc::clone(&contents.frame_tree.root_host().site_instance);
        let drain_updates = |hosts: &mut RenderProcessHosts| -> Vec<VisualProperties> {
            hosts
                .host(&site)
                .unwrap()
                .drain_detached_messages_for_testing()
                .into_iter()
                .filter_map(|(_, msg)| match msg {
                    RendererMsg::UpdateVisualProperties(vp) => Some(vp),
                    _ => None,
                })
                .collect()
        };
        let _ = drain_updates(&mut hosts);

        // 1. Initial sizing from 0x0 bypasses backpressure so the first real
        //    viewport size is delivered without stalling follow-ups.
        assert!(contents.resize_interactive(Size::new(400, 300), 1.0));
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        let first = drain_updates(&mut hosts);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].viewport_size, Size::new(400, 300));
        assert_eq!(first[0].local_surface_id.parent_sequence_number, 1);

        // 2. First interactive resize sends immediately and arms backpressure.
        assert!(contents.resize_interactive(Size::new(500, 300), 1.0));
        assert!(contents.is_resize_ack_pending());
        assert!(contents.has_pending_resize_work());
        let second = drain_updates(&mut hosts);
        assert_eq!(second.len(), 1);
        let lsid_2 = second[0].local_surface_id;
        assert_eq!(lsid_2.parent_sequence_number, 2);

        // 3. Subsequent interactive resizes while pending coalesce into
        //    `desired_resize` without advancing `LocalSurfaceId` or sending IPC.
        assert!(!contents.resize_interactive(Size::new(600, 300), 1.0));
        assert!(!contents.resize_interactive(Size::new(700, 350), 2.0));
        assert!(drain_updates(&mut hosts).is_empty());
        assert_eq!(contents.surface_id().local_surface_id, lsid_2);
        assert!(!contents.flush_deferred_resize());

        // 4. Stale seq, wrong EmbedToken, and non-main sink activations must
        //    NOT clear backpressure.
        let mut stale_lsid = lsid_2;
        stale_lsid.parent_sequence_number = 1;
        contents.on_frame_token_changed(main_sink, 1, stale_lsid);
        assert!(contents.is_resize_ack_pending());

        let mut wrong_token_lsid = lsid_2;
        wrong_token_lsid.embed_token = EmbedToken([0x5a; 16]);
        contents.on_frame_token_changed(main_sink, 2, wrong_token_lsid);
        assert!(contents.is_resize_ack_pending());

        let child_sink = FrameSinkId {
            client_id: main_sink.client_id,
            sink_id: main_sink.sink_id + 1,
        };
        contents.on_frame_token_changed(child_sink, 3, lsid_2);
        assert!(contents.is_resize_ack_pending());

        // 5. Matching main-sink activation clears backpressure while keeping
        //    `has_pending_resize_work()` true so the UI flushes `desired_resize`.
        contents.on_frame_token_changed(main_sink, 4, lsid_2);
        assert!(!contents.is_resize_ack_pending());
        assert!(contents.has_pending_resize_work());

        // That is a frame of a size, but not of the latest.
        assert!(!contents.has_frame_of_latest_size());
        assert!(contents.flush_deferred_resize());
        assert!(!contents.has_frame_of_latest_size());
        let third = drain_updates(&mut hosts);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].viewport_size, Size::new(700, 350));
        assert_eq!(third[0].device_scale_factor, 2.0);
        let lsid_3 = third[0].local_surface_id;
        assert_eq!(lsid_3.parent_sequence_number, 3);
        assert!(contents.is_resize_ack_pending());

        // 6. Newer-or-equal activation clears pending and leaves zero work.
        let mut newer_lsid = lsid_3;
        newer_lsid.parent_sequence_number = 4;
        contents.on_frame_token_changed(main_sink, 5, newer_lsid);
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        assert!(!contents.flush_deferred_resize());
        assert!(contents.has_frame_of_latest_size());

        // 7. Dragging back to the already-in-flight `(size, scale)` drops
        //    `desired_resize` so activation triggers no redundant resize.
        assert!(contents.resize_interactive(Size::new(800, 400), 2.0));
        let lsid_4 = contents.surface_id().local_surface_id;
        let _ = drain_updates(&mut hosts);
        assert!(!contents.resize_interactive(Size::new(900, 400), 2.0));
        assert!(!contents.resize_interactive(Size::new(800, 400), 2.0));
        contents.on_frame_token_changed(main_sink, 6, lsid_4);
        assert!(!contents.has_pending_resize_work());
        assert!(!contents.flush_deferred_resize());
        assert!(drain_updates(&mut hosts).is_empty());

        // 8. A renderer that takes longer than the backpressure waits has
        //    still drawn nothing of the latest size, nor has a child's sink.
        assert!(contents.has_frame_of_latest_size());
        assert!(contents.resize_interactive(Size::new(900, 400), 2.0));
        while !contents.tick_resize_backpressure() {}
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_frame_of_latest_size());
        let lsid_5 = contents.surface_id().local_surface_id;
        contents.on_frame_token_changed(child_sink, 7, lsid_5);
        assert!(!contents.has_frame_of_latest_size());
        contents.on_frame_token_changed(main_sink, 7, lsid_5);
        assert!(contents.has_frame_of_latest_size());

        contents.shutdown(&mut hosts);
    }

    #[test]
    fn resize_interactive_backpressure_expires_after_max_frames_and_resets_on_lifecycle() {
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();

        let drain_updates = |contents: &WebContents, hosts: &mut RenderProcessHosts| {
            let site = Rc::clone(&contents.frame_tree.root_host().site_instance);
            hosts
                .host(&site)
                .unwrap()
                .drain_detached_messages_for_testing()
                .into_iter()
                .filter_map(|(_, msg)| match msg {
                    RendererMsg::UpdateVisualProperties(vp) => Some(vp),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // 1. Timeout safety valve releases backpressure on the 6th tick.
        contents.resize(Size::new(400, 300), 1.0);
        let _ = drain_updates(&contents, &mut hosts);
        assert!(contents.resize_interactive(Size::new(500, 300), 1.0));
        assert!(!contents.resize_interactive(Size::new(600, 300), 1.0));
        let _ = drain_updates(&contents, &mut hosts);

        for tick in 1..MAX_RESIZE_BACKPRESSURE_FRAMES {
            assert!(
                !contents.tick_resize_backpressure(),
                "must stay pending on tick {tick}"
            );
            assert!(contents.is_resize_ack_pending());
        }
        assert!(contents.tick_resize_backpressure());
        assert!(!contents.is_resize_ack_pending());
        assert!(contents.has_pending_resize_work());
        assert!(contents.flush_deferred_resize());
        let after_timeout = drain_updates(&contents, &mut hosts);
        assert_eq!(after_timeout.len(), 1);
        assert_eq!(after_timeout[0].viewport_size, Size::new(600, 300));
        assert!(contents.is_resize_ack_pending());

        // 2. `was_hidden()` clears pending and delivers any deferred resize.
        assert!(!contents.resize_interactive(Size::new(650, 320), 1.0));
        contents.was_hidden();
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        let on_hide = drain_updates(&contents, &mut hosts);
        assert_eq!(on_hide.len(), 1);
        assert_eq!(on_hide[0].viewport_size, Size::new(650, 320));
        // Resizing while hidden bypasses backpressure immediately.
        assert!(contents.resize_interactive(Size::new(680, 320), 1.0));
        assert!(!contents.is_resize_ack_pending());
        let _ = drain_updates(&contents, &mut hosts);

        // 3. Immediate `resize()` clears pending and desired resize.
        contents.was_shown();
        assert!(contents.resize_interactive(Size::new(700, 350), 1.0));
        assert!(!contents.resize_interactive(Size::new(710, 350), 1.0));
        let _ = drain_updates(&contents, &mut hosts);
        contents.resize(Size::new(720, 360), 1.0);
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        let on_immediate = drain_updates(&contents, &mut hosts);
        assert_eq!(on_immediate.len(), 1);
        assert_eq!(on_immediate[0].viewport_size, Size::new(720, 360));

        // 4. `replace_renderer()` clears pending and carries `desired_resize`
        //    into the new renderer's initial visual properties.
        assert!(contents.resize_interactive(Size::new(740, 380), 1.0));
        assert!(!contents.resize_interactive(Size::new(760, 400), 2.0));
        let mut peers = Peers::new(Vec::new());
        let bi = contents.main_site_instance().browsing_instance();
        let replaced = contents.replace_renderer(&mut hosts, &mut peers, None, false, bi);
        assert!(replaced.is_some());
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        assert_eq!(
            contents.visual_properties.viewport_size,
            Size::new(760, 400)
        );
        assert_eq!(contents.visual_properties.device_scale_factor, 2.0);
        let _ = drain_updates(&contents, &mut hosts);

        // 5. `renderer_gone()` clears pending and preserves `desired_resize`
        //    for reload; subsequent interactive resizes while crashed do not
        //    re-arm backpressure.
        assert!(contents.resize_interactive(Size::new(800, 420), 2.0));
        assert!(!contents.resize_interactive(Size::new(820, 440), 1.5));
        contents.renderer_gone(&mut hosts);
        assert!(!contents.is_resize_ack_pending());
        assert!(!contents.has_pending_resize_work());
        assert_eq!(
            contents.visual_properties.viewport_size,
            Size::new(820, 440)
        );
        assert_eq!(contents.visual_properties.device_scale_factor, 1.5);
        assert!(contents.resize_interactive(Size::new(840, 460), 1.5));
        assert!(!contents.is_resize_ack_pending());

        contents.shutdown(&mut hosts);
    }

    #[test]
    fn create_local_root_clears_window_name_before_swap_on_browsing_instance_switch() {
        let mut hosts = RenderProcessHosts::new();
        let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let root = contents.frame_tree.root();
        let origin_a = CommittedOrigin {
            origin: url::Url::parse("https://a.example/").unwrap().origin(),
            local: false,
        };
        let origin_b = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        let origin_c = CommittedOrigin {
            origin: url::Url::parse("https://c.example/").unwrap().origin(),
            local: false,
        };

        // Initial commit locks the main host to a.example.
        let doc_a = CommittedDocument::page("https://a.example/".to_owned(), "<p>a</p>".to_owned());
        let mut params_a = test_commit_params();
        assert!(contents.prepare_main_frame_commit(
            &mut hosts,
            &mut Peers::none(),
            1,
            &mut params_a,
            &doc_a,
            &origin_a,
        ));
        contents.frame_tree.committing_on(
            root,
            contents.frame_tree.root_host().local_token,
            1,
            &doc_a.url,
            origin_a.clone(),
            SandboxFlags::NONE,
            doc_a.policy_container.clone(),
        );
        let _ = contents.frame_tree.did_commit(root, 1, &doc_a.url);

        let seen_names = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_cb = Arc::clone(&seen_names);
        let _guard = CreateLocalRootObserverGuard::install(move |init| {
            seen_cb
                .lock()
                .unwrap()
                .push(init.replication.name.as_str().to_owned());
        });

        // 1. Same-BrowsingInstance cross-site swap (renderer-initiated, no COOP)
        //    preserves `window.name` in `CreateLocalRoot`.
        assert!(
            contents
                .frame_tree
                .set_name(root, protocol::bounded_frame_name("carry-me"))
        );
        let doc_b = CommittedDocument::page("https://b.example/".to_owned(), "<p>b</p>".to_owned());
        let mut params_same_bi = test_commit_params();
        assert!(contents.prepare_main_frame_commit(
            &mut hosts,
            &mut Peers::none(),
            2,
            &mut params_same_bi,
            &doc_b,
            &origin_b,
        ));
        assert_eq!(seen_names.lock().unwrap().as_slice(), ["carry-me"]);
        assert_eq!(contents.frame_tree.name(root), Some("carry-me"));
        contents.frame_tree.committing_on(
            root,
            contents.frame_tree.root_host().local_token,
            2,
            &doc_b.url,
            origin_b.clone(),
            SandboxFlags::NONE,
            doc_b.policy_container,
        );
        let _ = contents.frame_tree.did_commit(root, 2, &doc_b.url);

        // 2. Browser-initiated cross-site swap (`BrowsingInstanceSwap::Security`)
        //    clears `window.name` BEFORE `CreateLocalRoot` is sent.
        seen_names.lock().unwrap().clear();
        let doc_c = CommittedDocument::page("https://c.example/".to_owned(), "<p>c</p>".to_owned());
        let mut params_security = test_commit_params();
        params_security.set_browser_initiated(true);
        assert!(contents.prepare_main_frame_commit(
            &mut hosts,
            &mut Peers::none(),
            3,
            &mut params_security,
            &doc_c,
            &origin_c,
        ));
        assert_eq!(seen_names.lock().unwrap().as_slice(), [""]);
        assert_eq!(contents.frame_tree.name(root), Some(""));

        // 3. COOP swap (`BrowsingInstanceSwap::OpenerPolicy`) also clears
        //    `window.name` BEFORE `CreateLocalRoot` is sent.
        seen_names.lock().unwrap().clear();
        assert!(
            contents
                .frame_tree
                .set_name(root, protocol::bounded_frame_name("coop-secret"))
        );
        let mut params_coop = test_commit_params();
        params_coop.set_opener_policy_swap(true);
        assert!(contents.prepare_main_frame_commit(
            &mut hosts,
            &mut Peers::none(),
            4,
            &mut params_coop,
            &doc_a,
            &origin_a,
        ));
        assert_eq!(seen_names.lock().unwrap().as_slice(), [""]);
        assert_eq!(contents.frame_tree.name(root), Some(""));

        contents.shutdown(&mut hosts);
    }

    /// Helper: installs a same-renderer child local root (`A -> B -> sub.A`
    /// topology) under `contents` and returns `(renderer, main_root, child, child_root)`.
    fn attach_same_renderer_child_local_root(
        contents: &mut WebContents,
        hosts: &mut RenderProcessHosts,
    ) -> (
        RendererId,
        LocalFrameToken,
        FrameTreeNodeId,
        LocalFrameToken,
    ) {
        let parent_host = contents.frame_tree.root_host().clone();
        let renderer = parent_host.renderer_id();
        let main_root = parent_host.local_token;
        let child = contents
            .frame_tree
            .add_child_from(
                renderer,
                main_root,
                local_frame_token(),
                &protocol::bounded_frame_name("child"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let child_root = local_frame_token();
        let child_host = FrameHost::new_local_root(
            Rc::clone(&parent_host.site_instance),
            hosts.host_by_id(renderer).unwrap().handle_for(child_root),
            child_root,
            FrameSinkId {
                client_id: 1,
                sink_id: 2,
            },
        )
        .with_visual_properties(VisualProperties {
            viewport_size: Size::new(200, 100),
            device_scale_factor: 1.0,
            local_surface_id: LocalSurfaceId::default(),
            viewport_intersection: None,
            throttled: false,
            scrolling_disabled: false,
        });
        let _ = contents.frame_tree.set_speculative_host(child, child_host);
        contents.frame_tree.committing_on(
            child,
            child_root,
            100,
            "https://a.example/sub",
            CommittedOrigin {
                origin: url::Url::parse("https://a.example/").unwrap().origin(),
                local: false,
            },
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .did_commit_on(child, child_root, 100, "https://a.example/sub")
            .unwrap();
        (renderer, main_root, child, child_root)
    }

    /// A site that has no WebGL has it again as the user goes to a page of it themselves: not as
    /// a page takes itself there, nor for what is in a frame.
    #[test]
    fn who_goes_to_a_site_gives_it_webgl_again() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let root = contents.frame_tree.root();
        let (_, main_root, child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let now = Instant::now();
        let mut id = 200;
        for (frame, by_browser, url, is_allowed) in [
            (root, false, "https://a.example/", false),
            (child, true, "https://a.example/sub", false),
            (root, true, "https://b.example/", false),
            (root, true, "https://a.example:99/other", true),
        ] {
            let sites = || ["a.example".to_owned()].into();
            hosts.webgl_blocks().gpu_broke(sites(), now);
            hosts.webgl_blocks().gpu_broke(sites(), now);
            let mut params = test_commit_params();
            params.set_browser_initiated(by_browser);
            id += 1;
            contents.commit(
                &mut hosts,
                &mut Peers::none(),
                frame,
                id,
                params,
                CommittedDocument::page(url.to_owned(), "<p>a</p>".to_owned()),
                None,
                CommitSource::default(),
            );
            let is_allowed_now = hosts.webgl_blocks().allows("a.example", now);
            assert_eq!(is_allowed_now, is_allowed, "{url}");
            hosts.webgl_blocks().user_went_to("a.example");
        }
        // It counts for the page that is there, whatever is in it: none is yet.
        assert_eq!(contents.webgl_site(main_root), "");
        assert_eq!(contents.webgl_site(child_root), "");
        contents.shutdown(&mut hosts);
    }

    /// A sibling local root in the same renderer (`A -> B -> sub.A`) cannot
    /// spoof main-frame-only messages (`UpdateTitle`, `RequestClose`,
    /// `RequestFocus`) or commit the main frame's local token from the child
    /// root's route.
    #[test]
    fn same_process_subframe_local_root_cannot_spoof_main_frame_messages() {
        for msg in [
            RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("spoof").unwrap()),
            RendererHostMsg::RequestClose,
            RendererHostMsg::RequestFocus,
        ] {
            let (mut contents, mut hosts, _events) = detached_tab(test_flags());
            let (renderer, _main_root, _child, child_root) =
                attach_same_renderer_child_local_root(&mut contents, &mut hosts);
            contents.on_renderer_message_for_root(&mut hosts, renderer, Some(child_root), &msg);
            assert_eq!(contents.title(), "", "msg={msg:?}");
            assert!(!contents.take_close_requested(), "msg={msg:?}");
            assert!(!contents.take_focus_requested(), "msg={msg:?}");
            assert_eq!(
                contents.crashed_info().and_then(|info| info.bad_message),
                Some(BadMessageReason::UnknownLocalRoot),
                "subframe local root spoofing {msg:?} must trigger UnknownLocalRoot"
            );
            contents.shutdown(&mut hosts);
        }

        // Cross-local-root DidCommitNavigation (child_root naming main_root token)
        // triggers UnknownLocalRoot without mutating committed_url.
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let (renderer, main_root, _child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let root = contents.frame_tree.root();
        contents.frame_tree.committing_on(
            root,
            main_root,
            5,
            "https://a.example/",
            CommittedOrigin {
                origin: url::Url::parse("https://a.example/").unwrap().origin(),
                local: false,
            },
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::DidCommitNavigation {
                frame: main_root,
                navigation_id: 5,
                url: protocol::BoundedUrl::try_new("https://a.example/").unwrap(),
            },
        );
        assert_eq!(contents.last_committed_url(), None);
        assert_eq!(
            contents.crashed_info().and_then(|info| info.bad_message),
            Some(BadMessageReason::UnknownLocalRoot)
        );
        contents.shutdown(&mut hosts);
    }

    /// Another origin's page stands for the next till that draws once the user
    /// has acted on it, not on the one before it.
    #[test]
    fn a_page_is_held_for_what_the_user_did_on_it() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let origin = |url: &str| url::Url::parse(url).unwrap().origin();
        let next = origin("https://b.example/");
        assert!(contents.allows_paint_holding(&next), "of the first page");
        let root = contents.frame_tree.root();
        let main_root = contents.frame_tree.root_local_token();
        contents.frame_tree.committing_on(
            root,
            main_root,
            5,
            "https://a.example/",
            CommittedOrigin {
                origin: origin("https://a.example/"),
                local: false,
            },
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents
            .frame_tree
            .set_committing_user_activated(root, main_root, 5, true);
        contents
            .frame_tree
            .did_commit(root, 5, "https://a.example/")
            .unwrap();
        contents.committed_url = Some("https://a.example/".to_owned());
        assert!(contents.frame_tree.ever_user_activated(root));
        assert!(!contents.allows_paint_holding(&next));
        assert!(contents.allows_paint_holding(&origin("https://a.example/x")));
        contents.frame_tree.set_user_activated(root);
        assert!(contents.allows_paint_holding(&next));
        contents.shutdown(&mut hosts);
    }

    /// Pages of one site, over HTTP or HTTPS, are gone on with; nothing else
    /// is, itself included.
    #[test]
    fn pages_that_the_users_acting_goes_on_to() {
        let goes_on = |from: &str, to: &str| {
            let origin = |url: &str| url::Url::parse(url).unwrap().origin();
            propagates_user_activation(&origin(from), &origin(to))
        };
        for (from, to, expected) in [
            ("https://a.test/", "https://a.test/", true),
            ("http://a.test:81/", "https://www.a.test/", true),
            ("https://a.co.uk/", "https://b.co.uk/", false),
            ("http://127.0.0.1:1/", "http://127.0.0.1:2/", true),
            ("http://127.0.0.1/", "http://127.0.0.2/", false),
            ("https://a.test/", "ftp://a.test/", false),
            ("ftp://a.test/", "https://a.test/", false),
            ("file:///a", "file:///a", false),
            ("data:,a", "data:,a", false),
        ] {
            assert_eq!(goes_on(from, to), expected, "{from} {to}");
        }
    }

    /// What a navigation's check found of a frame's document goes to it,
    /// through its local root, only while the frame shows the document it
    /// showed as the navigation started; to a frame of another tab's,
    /// whatever it shows.
    #[test]
    fn csp_violations_go_to_the_document_a_navigation_started_with() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let root = contents.frame_tree.root();
        let (renderer, main_root) = {
            let host = contents.frame_tree.host(root).unwrap();
            (host.renderer_id(), host.local_root)
        };
        let commit = |contents: &mut WebContents, hosts: &mut RenderProcessHosts, id, url| {
            contents.frame_tree.committing_on(
                root,
                main_root,
                id,
                url,
                CommittedOrigin {
                    origin: url::Url::parse(url).unwrap().origin(),
                    local: false,
                },
                SandboxFlags::NONE,
                net::policy_container::PolicyContainer::default(),
            );
            contents.on_renderer_message_for_root(
                hosts,
                renderer,
                Some(main_root),
                &RendererHostMsg::DidCommitNavigation {
                    frame: main_root,
                    navigation_id: id,
                    url: protocol::BoundedUrl::try_new(url).unwrap(),
                },
            );
        };
        let told =
            |hosts: &RenderProcessHosts| -> Vec<(Option<LocalFrameToken>, LocalFrameToken, usize)> {
                hosts
                    .host_by_id(renderer)
                    .unwrap()
                    .drain_detached_messages_for_testing()
                    .into_iter()
                    .filter_map(|(route, msg)| match msg {
                        RendererMsg::FrameContentSecurityPolicyViolations { frame, violations } => {
                            Some((route, frame, violations.len()))
                        }
                        _ => None,
                    })
                    .collect()
            };
        let violation = || {
            vec![
                WireCspViolation::from_site(&site::csp::Violation {
                    effective_directive: site::csp::Directive::FrameSrc,
                    original_policy: "frame-src 'none'".to_owned(),
                    disposition: site::csp::Disposition::Enforce,
                    blocked: site::csp::Blocked::Url(
                        url::Url::parse("https://b.example/").unwrap(),
                    ),
                    sample: String::new(),
                    message: "Framing".to_owned(),
                    report_to: None,
                    report_uris: Vec::new(),
                })
                .unwrap(),
            ]
        };
        commit(&mut contents, &mut hosts, 1, "https://a.example/one");
        let here = contents.csp_reporter(root).unwrap();
        let elsewhere = contents.csp_reporter_elsewhere(root).unwrap();
        assert_eq!(elsewhere.document, None);
        let _ = told(&hosts);

        contents.tell_csp_violations(&hosts, here, violation());
        assert_eq!(told(&hosts), [(Some(main_root), main_root, 1)]);

        commit(&mut contents, &mut hosts, 2, "https://a.example/two");
        let _ = told(&hosts);
        contents.tell_csp_violations(&hosts, here, violation());
        assert_eq!(told(&hosts), [], "it shows another document");
        contents.tell_csp_violations(&hosts, elsewhere, violation());
        assert_eq!(told(&hosts), [(Some(main_root), main_root, 1)]);
    }

    /// `SentTraversal` is bound to `(renderer, local_root, frame, local_token)`:
    /// neither a sibling frame's `DidCommitSameDocumentNavigation` nor a sibling
    /// local root's `SameDocumentNavigationFailed` can hijack or consume the
    /// real frame's pending same-document traversal.
    #[test]
    fn same_document_traversal_rejects_cross_frame_and_cross_local_root_spoofing() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let (renderer, main_root, _child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let root = contents.frame_tree.root();
        let in_process_child_token = local_frame_token();
        let _in_process_child = contents
            .frame_tree
            .add_child_from(
                renderer,
                main_root,
                in_process_child_token,
                &protocol::bounded_frame_name("same_proc"),
                false,
                SandboxFlags::NONE,
                &protocol::permissions_policy::WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();

        // Commit main frame at /one, push /two, and start a same-document traversal back to /one.
        let origin_a = CommittedOrigin {
            origin: url::Url::parse("https://a.example/").unwrap().origin(),
            local: false,
        };
        contents.frame_tree.committing_on(
            root,
            main_root,
            1,
            "https://a.example/one",
            origin_a,
            SandboxFlags::NONE,
            net::policy_container::PolicyContainer::default(),
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DidCommitNavigation {
                frame: main_root,
                navigation_id: 1,
                url: protocol::BoundedUrl::try_new("https://a.example/one").unwrap(),
            },
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DidCommitSameDocumentNavigation {
                frame: main_root,
                url: protocol::BoundedUrl::try_new("https://a.example/two").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: None,
                navigation_id: None,
            },
        );
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(contents.go_back(&mut hosts));
        let nav_id = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing()
            .into_iter()
            .find_map(|(_, msg)| match msg {
                RendererMsg::CommitSameDocumentNavigation { navigation_id, .. } => {
                    Some(navigation_id)
                }
                _ => None,
            })
            .expect("browser sent CommitSameDocumentNavigation");

        // 1. Sibling in-process child frame attempting to commit main's traversal
        //    is ignored and does NOT consume the pending traversal.
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DidCommitSameDocumentNavigation {
                frame: in_process_child_token,
                url: protocol::BoundedUrl::try_new("https://a.example/spoof").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: None,
                navigation_id: Some(nav_id),
            },
        );
        assert_eq!(contents.last_committed_url(), Some("https://a.example/two"));
        assert_eq!(contents.same_document_traversals.len(), 1);

        // 2. Sibling local root (`child_root`) attempting to fail main's traversal
        //    via SameDocumentNavigationFailed is ignored and does NOT consume it.
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::SameDocumentNavigationFailed {
                navigation_id: nav_id,
            },
        );
        assert_eq!(contents.same_document_traversals.len(), 1);

        // 3. The real main frame can still commit the traversal cleanly.
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DidCommitSameDocumentNavigation {
                frame: main_root,
                url: protocol::BoundedUrl::try_new("https://a.example/one").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: None,
                navigation_id: Some(nav_id),
            },
        );
        assert_eq!(contents.last_committed_url(), Some("https://a.example/one"));
        assert!(contents.same_document_traversals.is_empty());
        contents.shutdown(&mut hosts);
    }

    /// `TakeFocus` is honored only for the currently focused local root (or the
    /// target of an active `pending_focus_advance`), blocking unfocused local
    /// roots from stealing or ejecting focus.
    #[test]
    fn take_focus_ignores_unfocused_local_roots() {
        let (mut contents, mut hosts, events) = detached_tab(test_flags());
        let (renderer, main_root, child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        while events.try_recv().is_ok() {}

        // Focus is currently on main_root: child_root's TakeFocus is ignored.
        assert_eq!(contents.frame_tree.focused_local_root(), main_root);
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::TakeFocus { reverse: false },
        );
        assert!(!contents.focus_advance_pending());
        assert!(
            hosts
                .host_by_id(renderer)
                .unwrap()
                .drain_detached_messages_for_testing()
                .is_empty()
        );

        // Move focus to child_root: main_root's TakeFocus is now ignored (no ContentsEvent::TakeFocus).
        contents.set_focused_frame(child, None, false);
        assert_eq!(contents.frame_tree.focused_local_root(), child_root);
        while events.try_recv().is_ok() {}
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::TakeFocus { reverse: false },
        );
        let mut saw_take_focus = false;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, ContentsEvent::TakeFocus { .. }) {
                saw_take_focus = true;
            }
        }
        assert!(
            !saw_take_focus,
            "unfocused main_root must not emit TakeFocus"
        );

        // Move focus back to main_root: main_root's TakeFocus is honored.
        let root = contents.frame_tree.root();
        contents.set_focused_frame(root, None, false);
        while events.try_recv().is_ok() {}
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::TakeFocus { reverse: true },
        );
        let mut saw_reverse_take_focus = false;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, ContentsEvent::TakeFocus { reverse: true }) {
                saw_reverse_take_focus = true;
            }
        }
        assert!(saw_reverse_take_focus);
        contents.shutdown(&mut hosts);
    }

    /// `ShowPopupMenu`, `UpdateTextInputState`, and `ScrollRectToVisibleInParent`
    /// clamp untrusted geometry to the reporting local root and tab viewports
    /// and reject non-finite coordinates.
    #[test]
    fn renderer_ui_geometry_claims_are_clamped_to_viewports() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        contents.visual_properties.viewport_size = Size::new(800, 600);
        contents.visual_properties.device_scale_factor = 2.0; // CSS tab viewport: 400x300
        let (renderer, main_root, child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let proxy = protocol::RemoteFrameToken([0x55; 16]);
        let root_si = Rc::clone(&contents.frame_tree.root_host().site_instance);
        contents.frame_tree.insert_proxy(
            child,
            renderer,
            crate::frame_tree::RemoteFrameProxy {
                token: proxy,
                site_instance: root_si,
            },
        );
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();

        // 1. ShowPopupMenu clamps bounds to tab CSS viewport (400x300) and font_size to 128.0.
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::ShowPopupMenu {
                id: 1,
                menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
                    bounds: gfx::RectF::new(-50.0, -40.0, 9999.0, 9999.0),
                    font_size: 5000.0,
                    color: gfx::Color::BLACK,
                    items: Vec::new(),
                    selected: None,
                    right_aligned: false,
                }),
            },
        );
        let menu = contents.take_popup_menu().expect("clamped popup shown");
        assert_eq!(menu.bounds, gfx::RectF::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(menu.font_size, crate::renderer_claim::MAX_POPUP_FONT_SIZE);

        // Non-finite popup bounds cancel the popup immediately.
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::ShowPopupMenu {
                id: 2,
                menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
                    bounds: gfx::RectF::new(f32::NAN, 0.0, 10.0, 10.0),
                    font_size: 13.0,
                    color: gfx::Color::BLACK,
                    items: Vec::new(),
                    selected: None,
                    right_aligned: false,
                }),
            },
        );
        assert!(contents.take_popup_menu().is_none());
        let sent = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(sent.iter().any(|(_, msg)| matches!(
            msg,
            RendererMsg::PopupMenuClosed {
                id: 2,
                result: protocol::renderer::PopupMenuResult::Canceled { by_press: false }
            }
        )));

        // 2. UpdateTextInputState clamps caret_rect to tab viewport (400x300).
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::UpdateTextInputState(protocol::Unverified::new(TextInputState {
                editable: true,
                ime_enabled: true,
                caret_rect: Some(gfx::RectF::new(-100.0, 290.0, 150.0, 50.0)),
            })),
        );
        assert_eq!(
            contents.text_input_state().caret_rect,
            Some(gfx::RectF::new(0.0, 290.0, 50.0, 10.0))
        );

        // 3. ScrollRectToVisibleInParent clamps to child's 200x100 viewport and drops NaN.
        let _ = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing();
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::ScrollRectToVisibleInParent {
                rect: protocol::Unverified::new(gfx::RectF::new(-20.0, 90.0, 500.0, 80.0)),
                params: gfx::ScrollIntoViewParams {
                    block: gfx::ScrollAlignment::Nearest,
                    inline: gfx::ScrollAlignment::Nearest,
                    nearest_only: false,
                    behavior: gfx::ScrollBehaviorOption::Instant,
                },
            },
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::ScrollRectToVisibleInParent {
                rect: protocol::Unverified::new(gfx::RectF::new(f32::NAN, 0.0, 10.0, 10.0)),
                params: gfx::ScrollIntoViewParams {
                    block: gfx::ScrollAlignment::Nearest,
                    inline: gfx::ScrollAlignment::Nearest,
                    nearest_only: false,
                    behavior: gfx::ScrollBehaviorOption::Instant,
                },
            },
        );
        let scrolled: Vec<gfx::RectF> = hosts
            .host_by_id(renderer)
            .unwrap()
            .drain_detached_messages_for_testing()
            .into_iter()
            .filter_map(|(_, msg)| match msg {
                RendererMsg::ScrollRectToVisible { rect, .. } => Some(rect),
                _ => None,
            })
            .collect();
        assert_eq!(scrolled, vec![gfx::RectF::new(0.0, 90.0, 200.0, 10.0)]);
        contents.shutdown(&mut hosts);
    }

    /// `DevToolsSessionState` updates are accepted only from the local root
    /// where `session` is attached, silently ignored from any other root, and
    /// terminate the sender if `MAX_AGENTS` / `MAX_BYTES` is exceeded.
    #[test]
    fn devtools_session_state_requires_owning_local_root_and_agent_limit() {
        use protocol::renderer::DevToolsSessionStatePayload;

        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let (renderer, main_root, child, child_root) =
            attach_same_renderer_child_local_root(&mut contents, &mut hosts);
        let child_devtools_id = contents
            .frame_tree
            .devtools_token(child)
            .unwrap()
            .to_string();

        contents.devtools_attach("main-s");
        assert!(contents.devtools_attach_frame("child-s", &child_devtools_id));

        let mk_state = |domain: &str, json: &str| {
            DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
                agents: vec![(domain.to_owned(), json.to_owned())],
                engine: None,
            })
            .unwrap()
        };

        // Owning roots can set their own session states.
        let main_state = mk_state("Page", r#"{"main":true}"#);
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DevToolsSessionState {
                session: "main-s".to_owned(),
                state: main_state.clone(),
            },
        );
        let child_state = mk_state("Network", r#"{"child":true}"#);
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::DevToolsSessionState {
                session: "child-s".to_owned(),
                state: child_state.clone(),
            },
        );

        // Cross-root overwrites are silently ignored without killing the sender.
        let spoofed = mk_state("Page", r#"{"spoofed":true}"#);
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(child_root),
            &RendererHostMsg::DevToolsSessionState {
                session: "main-s".to_owned(),
                state: spoofed.clone(),
            },
        );
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DevToolsSessionState {
                session: "child-s".to_owned(),
                state: spoofed,
            },
        );
        assert!(!contents.is_crashed());
        assert_eq!(
            contents
                .devtools_sessions
                .iter()
                .find(|s| s.id == "main-s")
                .and_then(|s| s.state.clone()),
            Some(main_state)
        );
        assert_eq!(
            contents
                .devtools_sessions
                .iter()
                .find(|s| s.id == "child-s")
                .and_then(|s| s.state.clone()),
            Some(child_state)
        );

        // Exceeding MAX_AGENTS (65 entries) is a bad message.
        let too_many = DevToolsSessionState::try_encode(&DevToolsSessionStatePayload {
            agents: (0..=DevToolsSessionState::MAX_AGENTS)
                .map(|i| (format!("A{i}"), "{}".to_owned()))
                .collect(),
            engine: None,
        })
        .unwrap();
        contents.on_renderer_message_for_root(
            &mut hosts,
            renderer,
            Some(main_root),
            &RendererHostMsg::DevToolsSessionState {
                session: "main-s".to_owned(),
                state: too_many,
            },
        );
        assert!(contents.is_crashed());
        contents.shutdown(&mut hosts);
    }

    /// `ScriptPaused { paused: true }` is ignored without an attached DevTools
    /// session, honored while attached, and automatically invalidated as soon
    /// as the last DevTools session detaches (even if the renderer never sends
    /// `ScriptPaused { paused: false }`).
    #[test]
    fn script_paused_requires_live_devtools_session_and_resumes_on_detach() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let main = contents.renderer_id();
        let tab = TabId(0);
        let limit = hosts.hang_timeouts().input;

        contents.forward_input_event(InputEvent::mouse_move(1.0, 1.0));
        let deadline = contents.next_hang_deadline(&hosts).expect("wait armed");

        // Reach overdue state first, then verify an unattached renderer cannot
        // clear overdue or pre-arm a pause by sending ScriptPaused(true).
        assert!(contents.check_responsiveness(&mut hosts, deadline));
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Input));
        hosts.handle_process_message(main, &RendererHostMsg::ScriptPaused { paused: true });
        assert_eq!(
            hosts.unresponsive_for(tab),
            Some(Overdue::Input),
            "unattached ScriptPaused(true) must not clear overdue state"
        );
        assert!(hosts.counted_from(main, Instant::now()).is_some());

        // Attaching a DevTools session must not retroactively honor a prior
        // unattached ScriptPaused(true); only a ScriptPaused(true) sent while
        // attached pauses hang detection.
        contents.devtools_attach("s1");
        assert!(
            hosts.counted_from(main, Instant::now()).is_some(),
            "prior unattached ScriptPaused(true) must not activate upon attach"
        );
        hosts.handle_process_message(main, &RendererHostMsg::ScriptPaused { paused: true });
        assert_eq!(hosts.unresponsive_for(tab), None);
        assert_eq!(contents.next_hang_deadline(&hosts), None);

        // Detaching the last session resumes hang counting even without
        // ScriptPaused(false).
        let detached_at = Instant::now();
        contents.devtools_detach("s1");
        let resumed_deadline = contents
            .next_hang_deadline(&hosts)
            .expect("hang timer resumed after detach");
        assert!(resumed_deadline >= detached_at + limit);

        // Re-attaching a new session does not resurrect the stale pause.
        contents.devtools_attach("s2");
        assert!(contents.next_hang_deadline(&hosts).is_some());
        assert!(contents.check_responsiveness(&mut hosts, resumed_deadline));
        assert_eq!(hosts.unresponsive_for(tab), Some(Overdue::Input));

        contents.devtools_detach("s2");
        contents.shutdown(&mut hosts);
    }

    /// Client-requested `Debugger.setBreakpointByUrl` commands are tracked by
    /// the browser, replayed with negative call IDs on renderer swap (with
    /// replies swallowed), dropped on `removeBreakpoint` / `disable`, and
    /// bounded by `MAX_URL_BREAKPOINTS` and `MAX_PENDING_URL_BREAKPOINTS`.
    #[test]
    fn browser_url_breakpoints_replay_across_swap_and_swallow_replies() {
        let (mut contents, mut hosts, _events) = detached_tab(test_flags());
        let first_renderer = contents.renderer_id();
        let first_root = contents.frame_tree.root_local_token();
        contents.devtools_attach("s1");

        // Client sets a URL breakpoint; renderer replies with breakpointId.
        contents
            .devtools_message(
                "s1",
                serde_json::json!({
                    "id": 7,
                    "method": "Debugger.setBreakpointByUrl",
                    "params": { "url": "https://a.test/app.js", "lineNumber": 3 }
                })
                .to_string(),
                false,
            )
            .unwrap();
        contents.on_renderer_message_for_root(
            &mut hosts,
            first_renderer,
            Some(first_root),
            &RendererHostMsg::DevToolsMessage {
                session: "s1".to_owned(),
                message: serde_json::json!({
                    "id": 7,
                    "result": { "breakpointId": "1:3:0:https://a.test/app.js", "locations": [] }
                })
                .to_string(),
            },
        );
        assert!(
            !contents.take_last_devtools_message_swallowed(),
            "client reply must be forwarded"
        );

        // Swap to a fresh renderer: browser sends DevToolsAttach + negative-ID replay.
        let replaced = contents.replace_renderer(
            &mut hosts,
            &mut Peers::none(),
            None,
            false,
            BrowsingInstanceId::new(),
        );
        if let Some(Some(old)) = replaced {
            old.abandon();
        }
        let second_renderer = contents.renderer_id();
        let second_root = contents.frame_tree.root_local_token();
        assert_ne!(second_renderer, first_renderer);
        let sent = hosts
            .host_by_id(second_renderer)
            .unwrap()
            .drain_detached_devtools_for_testing();
        let replayed: Vec<serde_json::Value> = sent
            .iter()
            .filter_map(|queued| match queued {
                renderer::DevToolsQueued::Message { session, message } if session == "s1" => {
                    serde_json::from_str(message).ok()
                }
                _ => None,
            })
            .collect();
        assert_eq!(replayed.len(), 1, "{replayed:?}");
        assert_eq!(replayed[0]["method"], "Debugger.setBreakpointByUrl");
        assert_eq!(replayed[0]["params"]["url"], "https://a.test/app.js");
        let restore_id = replayed[0]["id"].as_i64().unwrap();
        assert!(restore_id < 0);

        // Renderer's reply to the negative restore ID is swallowed by the browser.
        contents.on_renderer_message_for_root(
            &mut hosts,
            second_renderer,
            Some(second_root),
            &RendererHostMsg::DevToolsMessage {
                session: "s1".to_owned(),
                message: serde_json::json!({
                    "id": restore_id,
                    "result": { "breakpointId": "1:3:0:https://a.test/app.js", "locations": [] }
                })
                .to_string(),
            },
        );
        assert!(
            contents.take_last_devtools_message_swallowed(),
            "negative-ID restore reply must be swallowed"
        );

        // Removing the breakpoint stops future replays.
        contents
            .devtools_message(
                "s1",
                serde_json::json!({
                    "id": 8,
                    "method": "Debugger.removeBreakpoint",
                    "params": { "breakpointId": "1:3:0:https://a.test/app.js" }
                })
                .to_string(),
                false,
            )
            .unwrap();
        let replaced = contents.replace_renderer(
            &mut hosts,
            &mut Peers::none(),
            None,
            false,
            BrowsingInstanceId::new(),
        );
        if let Some(Some(old)) = replaced {
            old.abandon();
        }
        let third_renderer = contents.renderer_id();
        let sent_third = hosts
            .host_by_id(third_renderer)
            .unwrap()
            .drain_detached_devtools_for_testing();
        assert!(
            !sent_third
                .iter()
                .any(|queued| matches!(queued, renderer::DevToolsQueued::Message { .. })),
            "removed breakpoint must not replay: {sent_third:?}"
        );

        // Caps bound both pending and saved URL breakpoints.
        let mut bp = BrowserUrlBreakpoints::default();
        for i in 1..=(MAX_PENDING_URL_BREAKPOINTS + 10) {
            let parsed = BrowserUrlBreakpoints::parse_client_command(
                &serde_json::json!({
                    "id": i,
                    "method": "Debugger.setBreakpointByUrl",
                    "params": { "url": format!("https://a.test/{i}.js"), "lineNumber": 0 }
                })
                .to_string(),
            )
            .unwrap();
            bp.apply_client_command(parsed);
        }
        assert_eq!(bp.asked.len(), MAX_PENDING_URL_BREAKPOINTS);
        for i in 1..=(MAX_URL_BREAKPOINTS + 10) {
            let parsed = BrowserUrlBreakpoints::parse_client_command(
                &serde_json::json!({
                    "id": i,
                    "method": "Debugger.setBreakpointByUrl",
                    "params": { "url": format!("https://b.test/{i}.js"), "lineNumber": 0 }
                })
                .to_string(),
            )
            .unwrap();
            bp.apply_client_command(parsed);
            assert!(
                !bp.answered(
                    &serde_json::json!({
                        "id": i,
                        "result": { "breakpointId": format!("bp-{i}") }
                    })
                    .to_string()
                )
            );
        }
        assert_eq!(bp.set.len(), MAX_URL_BREAKPOINTS);
        // Debugger.disable clears all saved breakpoints.
        bp.apply_client_command(
            BrowserUrlBreakpoints::parse_client_command(
                r#"{"id":999,"method":"Debugger.disable","params":{}}"#,
            )
            .unwrap(),
        );
        assert!(bp.set.is_empty());

        contents.shutdown(&mut hosts);
    }

    /// A main renderer that goes takes its frame sink from Viz at once, not
    /// at the next commit; what it drew doesn't stand for the page as the
    /// next renderer starts, and that one draws on a sink of its own.
    #[test]
    fn a_main_renderer_gone_takes_its_sink_from_viz_at_once() {
        let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let crashed_sink = contents.main_frame_sink_id();
        contents.first_frame(crashed_sink);
        let _drained = viz_rx.try_iter().count();

        contents.renderer_gone(&mut hosts);
        let at_crash: Vec<VizMsg> = viz_rx.try_iter().collect();
        assert!(
            at_crash
                .iter()
                .any(|m| matches!(m, VizMsg::InvalidateFrameSinkId(s) if *s == crashed_sink)),
            "{at_crash:?}"
        );

        let bi = contents.main_site_instance().browsing_instance();
        if let Some(Some(old)) =
            contents.replace_renderer(&mut hosts, &mut Peers::none(), None, true, bi)
        {
            old.abandon();
        }
        assert_eq!(
            contents.fallback_surface_id(),
            None,
            "nothing drawn stands in"
        );
        let next_sink = contents.main_frame_sink_id();
        assert_ne!(next_sink, crashed_sink);
        assert!(
            viz_rx
                .try_iter()
                .any(|m| matches!(m, VizMsg::RegisterFrameSinkId(s, _, _) if s == next_sink))
        );
        contents.shutdown(&mut hosts);
    }

    /// What Viz tells the browser of a sink goes to the tab whose sink it
    /// is; of the browser's own sink, or process, to no one; hit-test
    /// regions, copies and its GPU (the `GpuHost`'s), and a renderer
    /// process's bad message, to the embedder.
    #[test]
    fn what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names() {
        let tab = TabId(7);
        let sink = FrameSinkId {
            client_id: frame_sink_client_id(tab),
            sink_id: 3,
        };
        let id = LocalSurfaceId::default();
        assert!(matches!(
            viz_host_event(VizHostMsg::FirstSurfaceActivation(sink)),
            Some((Some(t), ContentsEvent::FirstFrame(s))) if t == tab && s == sink
        ));
        assert!(matches!(
            viz_host_event(VizHostMsg::FrameTokenChanged(sink, 5, id)),
            Some((Some(t), ContentsEvent::FrameTokenChanged(s, 5, i)))
                if t == tab && s == sink && i == id
        ));
        // A renderer process's bad message: the embedder ends it in every
        // tab it is in.
        for (bad, reason) in [
            (
                FrameSinkBadMessage::UnknownFrameSink,
                BadMessageReason::UnknownFrameSink,
            ),
            (
                FrameSinkBadMessage::Invalid(InvalidFrameSinkMsg::EmbedsSurface),
                BadMessageReason::FrameSink(InvalidFrameSinkMsg::EmbedsSurface),
            ),
            (
                FrameSinkBadMessage::SharedImagesPastLimit,
                BadMessageReason::SharedImagesPastLimit,
            ),
            // What the GPU process read on the renderer's channel there.
            (
                FrameSinkBadMessage::Channel,
                BadMessageReason::FrameSinkChannel,
            ),
            (
                FrameSinkBadMessage::NotReading,
                BadMessageReason::NotReadingViz,
            ),
            (
                FrameSinkBadMessage::VideoDecoder,
                BadMessageReason::VideoDecoder,
            ),
        ] {
            assert!(
                matches!(
                    viz_host_event(VizHostMsg::BadMessage(ChildProcessId(3), bad)),
                    Some((None, ContentsEvent::BadMessage { renderer, reason: r }))
                        if renderer == RendererId(3) && r == reason
                ),
                "{bad:?}"
            );
        }
        let regions: Arc<[AggregatedHitTestRegion]> = Arc::from([]);
        assert!(matches!(
            viz_host_event(VizHostMsg::AggregatedHitTestRegionListUpdated(
                protocol::viz::AggregatedHitTestRegions::new(regions).unwrap()
            )),
            Some((None, ContentsEvent::HitTestRegions(_)))
        ));
        let request = protocol::viz::CopyOutputRequestId(4);
        assert!(matches!(
            viz_host_event(VizHostMsg::CopyOutputResult(request, None)),
            Some((None, ContentsEvent::Gpu(GpuHostEvent::CopyOutputResult(r, None)))) if r == request
        ));
        assert!(matches!(
            viz_host_event(VizHostMsg::GpuFailed(protocol::viz::gpu_text("lost"))),
            Some((None, ContentsEvent::Gpu(GpuHostEvent::GpuFailed(e)))) if e == "lost"
        ));
        let info = protocol::viz::GpuInfo {
            device_id: 9,
            ..Default::default()
        };
        assert!(matches!(
            viz_host_event(VizHostMsg::GpuInfo(info.clone())),
            Some((None, ContentsEvent::Gpu(GpuHostEvent::GpuInfo(i)))) if i == info
        ));
        let context = protocol::viz::CaContextId(7);
        assert!(matches!(
            viz_host_event(VizHostMsg::CaLayerParams(context)),
            Some((None, ContentsEvent::Gpu(GpuHostEvent::CaLayerParams(c)))) if c == context
        ));
        for on in [true, false] {
            assert!(matches!(
                viz_host_event(VizHostMsg::NeedsVSync(on)),
                Some((None, ContentsEvent::Gpu(GpuHostEvent::NeedsVSync(o)))) if o == on
            ));
            assert!(matches!(
                viz_host_event(VizHostMsg::DecodesVideos(on)),
                Some((None, ContentsEvent::Gpu(GpuHostEvent::DecodesVideos(o)))) if o == on
            ));
            assert!(matches!(
                viz_host_event(VizHostMsg::OpensWebGl(on)),
                Some((None, ContentsEvent::Gpu(GpuHostEvent::OpensWebGl(o)))) if o == on
            ));
        }
        for page in [None, Some(LocalFrameToken([9; 16]))] {
            let asks = VizHostMsg::AsksForWebGl {
                ask: WebGlAsk(3),
                process: ChildProcessId(4),
                local_root: page,
            };
            assert!(matches!(
                viz_host_event(asks),
                Some((
                    None,
                    ContentsEvent::AsksForWebGl {
                        ask: WebGlAsk(3),
                        renderer: RendererId(4),
                        local_root,
                    }
                )) if local_root == page
            ));
        }
        assert!(matches!(
            viz_host_event(VizHostMsg::WebGlBroke(WebGlAsk(3))),
            Some((
                None,
                ContentsEvent::Gpu(GpuHostEvent::WebGlBroke(WebGlAsk(3)))
            ))
        ));
        assert!(matches!(
            viz_host_event(VizHostMsg::WebGlGone(WebGlAsk(3))),
            Some((
                None,
                ContentsEvent::Gpu(GpuHostEvent::WebGlGone(WebGlAsk(3)))
            ))
        ));
        let browsers = FrameSinkId {
            client_id: 0,
            sink_id: 1,
        };
        for msg in [
            VizHostMsg::FirstSurfaceActivation(browsers),
            VizHostMsg::FrameTokenChanged(browsers, 5, id),
            VizHostMsg::BadMessage(
                ChildProcessId::BROWSER,
                FrameSinkBadMessage::SharedImagesPastLimit,
            ),
        ] {
            assert!(viz_host_event(msg).is_none());
        }
    }

    /// A cross-site swap fallback surface expires after `FALLBACK_SINK_TIMEOUT`
    /// (4 seconds) via `next_fallback_deadline` / `tick_fallback_sink` and
    /// sends `VizMsg::InvalidateFrameSinkId` for the old sink.
    #[test]
    fn fallback_sink_expires_after_four_seconds_and_invalidates_viz_sink() {
        let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            test_flags(),
            RendererLauncher::Detached,
            viz_tx,
            test_partition(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let old_sink = contents.main_frame_sink_id();
        contents.first_frame(old_sink);
        assert_eq!(contents.next_fallback_deadline(), None);

        let before_swap = Instant::now();
        let replaced = contents.replace_renderer(
            &mut hosts,
            &mut Peers::none(),
            None,
            true,
            BrowsingInstanceId::new(),
        );
        if let Some(Some(old)) = replaced {
            old.abandon();
        }
        // Drain registration messages sent during swap.
        let swap_msgs: Vec<VizMsg> = viz_rx.try_iter().collect();
        assert!(
            !swap_msgs
                .iter()
                .any(|m| matches!(m, VizMsg::InvalidateFrameSinkId(s) if *s == old_sink)),
            "old sink stays alive in Viz while fallback is held"
        );
        let deadline = contents
            .next_fallback_deadline()
            .expect("fallback deadline armed");
        assert!(deadline >= before_swap + WebContents::FALLBACK_SINK_TIMEOUT);
        assert_eq!(
            contents.fallback_surface_id().map(|s| s.frame_sink_id),
            Some(old_sink)
        );

        // Before deadline: fallback remains active.
        assert!(!contents.tick_fallback_sink(deadline - Duration::from_millis(1)));
        assert!(contents.fallback_surface_id().is_some());
        assert!(viz_rx.try_recv().is_err());

        // At deadline: fallback clears and invalidates the old sink in Viz.
        assert!(contents.tick_fallback_sink(deadline));
        assert_eq!(contents.fallback_surface_id(), None);
        assert_eq!(contents.next_fallback_deadline(), None);
        assert!(
            viz_rx
                .try_iter()
                .any(|m| matches!(m, VizMsg::InvalidateFrameSinkId(s) if s == old_sink)),
            "expiring fallback must invalidate old sink in Viz"
        );
        contents.shutdown(&mut hosts);
    }
}
