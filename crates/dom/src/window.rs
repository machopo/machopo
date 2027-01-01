//! A document's window (HTML's `Window`, Blink's `LocalDOMWindow`), a
//! realm's global object, and its `Location`. A window is an event target
//! (its listeners its own) and the parent of its document in an event's
//! path; its document knows it (`DocumentData`), and its URL is the
//! document's.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{
    CanvasHost, Cx, DocumentData, DocumentDataInit, DocumentReadyState, DomString, FrameLoad,
    Listener, NameId, NodeId, NodeKind, NodeRef, sites,
};

/// A window: its document, its location once asked for, its listeners and
/// its time origin.
/// The `hashchange`s queued: their URLs before and after.
type HashChanges = Vec<(DomString, DomString)>;

#[derive(GcObject)]
pub struct Window {
    /// Its execution context: what its realm's script runs with that isn't
    /// its document's (its timers, tasks, messages, `fetch()`s).
    pub(crate) context: Member<crate::ExecutionContext>,
    document: Member<crate::Node>,
    location: Member<Location>,
    pub(crate) history: Member<crate::History>,
    /// Its `navigator`, once asked for.
    pub(crate) navigator: Member<crate::Navigator>,
    /// Its `screen`, once asked for.
    pub(crate) screen: Member<crate::Screen>,
    /// Its `visualViewport` event target, once asked for.
    pub(crate) visual_viewport: Member<crate::EventTargetImpl>,
    /// Its legacy `BarProp` visibility reflectors, allocated lazily per slot.
    pub(crate) locationbar: Member<crate::BarProp>,
    pub(crate) menubar: Member<crate::BarProp>,
    pub(crate) personalbar: Member<crate::BarProp>,
    pub(crate) scrollbars: Member<crate::BarProp>,
    pub(crate) statusbar: Member<crate::BarProp>,
    pub(crate) toolbar: Member<crate::BarProp>,
    /// Legacy writable `window.status` string (initially empty, not displayed).
    status: LocalExternal<RefCell<DomString>>,
    /// Its `localStorage` and `sessionStorage`, once it has them
    /// (`storage`), and the `storage` events queued at it, in order.
    pub(crate) local_storage: Member<crate::Storage>,
    pub(crate) session_storage: Member<crate::Storage>,
    pub(crate) storage_events: LocalExternal<Cell<Vec<crate::StorageEventInfo>>>,
    pub(crate) navigation_timing: LocalExternal<Cell<Option<Box<crate::NavigationTiming>>>>,
    /// Its import map and resolved module set (HTML §8.1.6.5), allocated lazily
    /// on first import map registration or module specifier resolution.
    pub(crate) import_map: LocalExternal<RefCell<Option<Box<crate::ImportMap>>>>,
    /// The `hashchange`s queued, their URLs before and after, in order
    /// (`history`'s `queue_hash_change`); taken and put back.
    pub(crate) hash_changes: LocalExternal<Cell<HashChanges>>,
    pub(crate) listeners: Member<HeapVector<Listener>>,
    /// Its intersection observers, weakly, in the order they were made; and
    /// those waiting for the task that delivers their entries, in the
    /// order they got their first (`intersection`).
    pub(crate) intersection_observers: Member<HeapVector<crate::intersection::ObserverRef>>,
    pub(crate) pending_intersection_observers: Member<HeapVector<crate::IntersectionObserver>>,
    /// Its resize observers, weakly, in the order they were made
    /// (`resize`).
    pub(crate) resize_observers: Member<HeapVector<crate::resize::ResizeObserverRef>>,
    /// Its idle callbacks (`idle`), in the order requested, and the last
    /// one's handle (from 1, an `unsigned long`).
    pub(crate) idle_callbacks: Member<HeapVector<crate::IdleCallback>>,
    /// Its document's `<img>`s whose requests wait for their images
    /// (`image`): alive till their image comes, nothing else holding them
    /// (a `new Image()`), as their task holds them after; Blink's
    /// `ImageLoader::HasPendingActivity`.
    pub(crate) pending_images: Member<HeapVector<crate::Node>>,
    pub(crate) last_idle_callback: Cell<u32>,
    /// Whether a focus from script shows a ring (`:focus-visible`): the
    /// host's, which it gives each window.
    focus_visible: Cell<bool>,
    /// Its agent cluster's browsing context group: its page's, kept from
    /// when its document was first a page's (HTML assigns a realm's agent
    /// as it is made, for good: a document that left its frame, whose
    /// script still runs, is of the agent cluster it was). 0 before.
    agent_group: Cell<u64>,
    /// HTML's last activation timestamp (`now_since`'s milliseconds):
    /// positive infinity until user input activates it, negative infinity
    /// once its transient activation is consumed.
    last_activation: Cell<f64>,
    /// Its `customElements`, once asked for.
    pub(crate) custom_elements: Member<crate::CustomElementRegistry>,
    /// HTML's current event (`window.event`): the event whose listener of
    /// its realm runs, set by the engine around the call.
    current_event: Member<crate::Event>,
    /// The global proxy (V8's): the engine's reference, which the DOM never
    /// reads.
    wrapper: JsEdge,
}

/// A timer of a window (HTML's, Blink's `DOMTimer`): when it is due, how
/// it repeats, its nesting level, and its callback and arguments, the JS
/// engine's (a function; an array), which only the engine reads and
/// writes.
#[derive(GcObject)]
pub struct Timer {
    id: Cell<i32>,
    /// When it is due, in milliseconds since its window's time origin.
    due: Cell<f64>,
    /// Its task's number (`tasks`), as it was set or set again.
    number: Cell<u64>,
    /// An interval's milliseconds (`setInterval`); none for a timeout.
    interval: Cell<Option<f64>>,
    nesting: Cell<u8>,
    callback: JsEdge,
    arguments: JsEdge,
}

/// An animation frame callback of a window or dedicated worker
/// (`requestAnimationFrame`'s): its handle (WebIDL `unsigned long`), and its
/// callback, the JS engine's (a function), which only the engine reads and
/// writes.
#[derive(GcObject)]
pub struct AnimationFrame {
    handle: Cell<u32>,
    callback: JsEdge,
}

/// An element task (HTML's "queue an element task"; Blink's `EnqueueEvent`):
/// an event to fire at an element, a text control's `select`; or an
/// `<img>`'s step (`ImageTaskAction`: its `load` or `error`, a `decode()`
/// promise settled), `action` and `data` its kind and word.
#[derive(GcObject)]
pub struct ElementTask {
    /// None for a worker's task of no element (its global has no
    /// document).
    element: Member<crate::Node>,
    /// The event target a task of no element's is of (a `FileReader`'s
    /// read), its element its window's document.
    target: Member<crate::EventTargetImpl>,
    event_type: Cell<NameId>,
    action: Cell<u8>,
    data: Cell<u64>,
    /// When it was queued (the DOM's clock) and its number (`tasks`).
    queued: Cell<f64>,
    number: Cell<u64>,
}

/// `ElementTask::action`'s.
const FIRE: u8 = 0;
const IMAGE_LOAD: u8 = 1;
const IMAGE_ERROR: u8 = 2;
const IMAGE_DECODE: u8 = 3;
const IMAGE_REJECT: u8 = 4;
pub(crate) const CANVAS_BLOB: u8 = 5;
const SCRIPT: u8 = 6;
pub(crate) const HASH_CHANGE: u8 = 7;
pub(crate) const FILE_READ: u8 = 8;
pub(crate) const PERFORMANCE_TIMELINE: u8 = 9;
pub(crate) const GEOLOCATION: u8 = 10;
pub(crate) const WAKE_LOCK: u8 = 11;
const WINDOW_LOAD: u8 = 12;
pub(crate) const BLOB_READ: u8 = 13;
pub(crate) const WORKER_ERROR: u8 = 14;
pub(crate) const STORAGE_EVENT: u8 = 15;
const JAVASCRIPT_URLS: u8 = 16;
pub(crate) const INTERSECTION_OBSERVERS: u8 = 17;
const PARSE_ON: u8 = 18;
pub(crate) const IMAGE_BITMAP: u8 = 19;
const FORM_NAVIGATION: u8 = 20;
const DOCUMENT_END: u8 = 21;
pub(crate) const FONT_LOADING: u8 = 22;
pub(crate) const CRYPTO: u8 = 23;
pub(crate) const WEBSOCKET: u8 = 24;
pub(crate) const EVENT_SOURCE: u8 = 25;
pub(crate) const BROADCAST_CHANNEL: u8 = 26;
pub(crate) const TOGGLE_EVENT: u8 = 27;
pub(crate) const FULLSCREEN_STEPS: u8 = 28;
pub(crate) const FULLSCREEN_REQUEST: u8 = 29;
pub(crate) const FULLSCREEN_EXIT: u8 = 30;
pub(crate) const SECURITY_POLICY_VIOLATION: u8 = 31;
pub(crate) const REPORTING_OBSERVER: u8 = 32;
pub(crate) const MEDIA: u8 = 33;
pub(crate) const SOURCE_BUFFER: u8 = 34;
const TEXT_TRACK: u8 = 35;
pub(crate) const RESOURCE_TIMING_BUFFER_FULL: u8 = 36;
pub(crate) const NOTIFICATION_PERMISSION: u8 = 37;
const WEBGL_LOST: u8 = 38;
pub(crate) const STYLE_LOADS: u8 = 39;
const CANVAS_LOST: u8 = 40;

/// What an element task does (`Cx::take_element_task_numbered`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementTaskKind {
    /// An event of the type fired at the element, or at the task's target if it
    /// has one.
    Fire(NameId),
    Image(crate::ImageTaskAction),
    /// A media element's, of the number (`Cx::take_media_task`).
    Media(u64),
    /// A step of what a `SourceBuffer` (the task's target) does, of the number
    /// (`Cx::run_source_buffer_step`).
    SourceBufferStep(u64),
    /// A media element's or a `<track>`'s, with the event of the type, if any, of the
    /// text track that is the task's target, if any (`Cx::take_text_track_task`).
    TextTrack(NameId),
    /// A canvas hears that its WebGL context is lost.
    WebGlLost,
    /// One hears that its 2D context is.
    CanvasLost,
    /// A canvas's `toBlob` callback called (`Cx::take_canvas_blob`), of the
    /// call the number names.
    CanvasBlob(u64),
    /// A `createImageBitmap()` promise task (`Cx::take_image_bitmap_result`).
    ImageBitmap(u64),
    /// A script element's external script run, its turn come
    /// (`Cx::take_ready_script`).
    Script,
    /// A `hashchange` fired at the window (its document the task's
    /// element), from the first URL to the second.
    HashChange(DomString, DomString),
    /// A `storage` event fired at the window (its document the task's
    /// element).
    Storage(crate::StorageEventInfo),
    /// A `securitypolicyviolation` event fired at the document (the
    /// task's element), or at a worker's global (a task of no element's).
    SecurityPolicyViolation(Box<crate::SecurityPolicyViolationEventValues>),
    /// A step of a `FileReader`'s read (the task's target), of the read the
    /// number names (`Cx::file_reader_reading`).
    FileRead(u64, crate::ReadStep),
    /// The task delivering a window's `performance`'s observers' entries
    /// (the task's target): Performance Timeline's.
    PerformanceTimeline,
    /// `resourcetimingbufferfull` fired at a `performance` (the task's
    /// target), whose buffer was full as an entry came: Resource Timing's.
    ResourceTimingBufferFull,
    /// The coalesced task delivering queued reports to an execution context's
    /// active `ReportingObserver`s.
    ReportingObserver,
    /// The coalesced task firing `loading`, `loadingdone`, and `loadingerror`
    /// events and resolving `document.fonts.ready` on a `FontFaceSet`.
    FontLoading,
    /// A `SubtleCrypto` background job finished and is ready to settle its
    /// promise (`Cx::take_crypto_result`).
    Crypto(u64),
    /// A queued `WebSocket` event (`Cx::pop_websocket_event`) on its target.
    WebSocket,
    /// A queued `EventSource` task (`Cx::pop_event_source_task_event`) on its target.
    EventSource,
    /// A queued `BroadcastChannel` delivery (`Cx::pop_broadcast_channel_delivery`) on its target.
    BroadcastChannel,
    /// A step of the window's `navigator.geolocation`'s.
    Geolocation(crate::GeolocationStep),
    /// The window's `navigator.wakeLock`'s permission asked for the
    /// request whose promise the number names, or its answer.
    WakeLockPermission {
        promise: u64,
        answered: bool,
    },
    /// The answer to the `Notification.requestPermission()` call whose
    /// promise the number names
    /// (`Cx::take_notification_permission_request`).
    NotificationPermission(u64),
    /// `load` fired at each `<style>` of the document, the task's element,
    /// that has one coming (`Cx::take_loaded_styles`).
    StyleLoads,
    /// The document's parser parses on, as it posted when it let other work
    /// run (Blink's `HTMLDocumentParser::SchedulePumpTokenizer`): `dom_api`'s
    /// `document_loader` takes it by its number (`Cx::queue_parse_on`).
    ParseOn,
    /// The window's `load` (HTML's "the end": a task of the DOM
    /// manipulation task source, so the element tasks queued before it
    /// run first), its document the task's element.
    WindowLoad,
    /// The rest of HTML's "the end" of a document no frame shows, the
    /// task's element, whose parser of script's `document.close()` ended
    /// (`Cx::queue_document_end`): its `DOMContentLoaded`, then complete.
    DocumentEnd,
    /// The `javascript:` URLs navigated to in the document, the task's
    /// element, run in order (`Cx::take_javascript_urls`).
    JavaScriptUrls,
    /// The intersection observers of the document's window that have
    /// entries, notified (`Cx::take_pending_intersection_observers`).
    IntersectionObservers,
    /// A blob read's promise, of the number, resolved (`Cx::take_blob_read`).
    BlobRead(u64),
    /// What the worker of the `Worker` (the task's target) threw, fired at
    /// it (`Cx::queue_worker_error`).
    WorkerError(crate::ErrorInfo),
    /// A `<form>` element's planned navigation task (DOM manipulation task
    /// source), tagged with the form's generation counter so superseded
    /// submissions become no-ops.
    FormNavigation(u64),
    /// A coalesced `ToggleEvent("toggle", ...)` task (HTML §6.1.3 / `<dialog>`
    /// & Popover API), tagged with the element's toggle-task generation so
    /// superseded tasks become no-ops.
    Toggle(u64),
    /// WHATWG Fullscreen "run the fullscreen steps": drains a document's
    /// pending `fullscreenchange` / `fullscreenerror` events.
    FullscreenSteps,
    /// Deferred local completion of `Element.requestFullscreen()`, carrying
    /// the returned promise number (task element is the requested element).
    FullscreenRequest(u64),
    /// Deferred local completion of `Document.exitFullscreen()`, carrying
    /// the returned promise number (task element is the document).
    FullscreenExit(u64),
}

/// A timer of the UA's own for an element (Blink's `TaskRunnerTimer`s of
/// an element's frame: a spin button's repeat), or for an event target of
/// no element (`AbortSignal.timeout()`'s: its element the window's
/// document, none in a worker): what it does, a word for it, and when it is due
/// (milliseconds since its window's time origin).
#[derive(GcObject)]
pub struct NativeTimer {
    element: Member<crate::Node>,
    target: Member<crate::EventTargetImpl>,
    action: Cell<u8>,
    data: Cell<u64>,
    due: Cell<f64>,
    /// Its task's number (`tasks`).
    number: Cell<u64>,
}

/// A native timer due, taken out (`Cx::take_native_timer_numbered`).
pub struct DueNativeTimer<'gc> {
    /// Its element; none for a worker's of no element (its global has no
    /// document).
    pub element: Option<NodeRef<'gc>>,
    pub action: NativeAction,
    /// Its word.
    pub data: u64,
    /// The event target it is for, if it is of no element.
    pub target: Option<Gc<'gc, crate::EventTargetImpl>>,
}

/// What a native timer does when it is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeAction {
    /// A number's spin button's repeated step, of the press its data
    /// numbers.
    SpinRepeat,
    /// `AbortSignal.timeout()`'s signal (the timer's target) aborts.
    AbortTimeout,
    /// An iframe's `load`, put off after a navigation within its frame's
    /// document, of the one its data numbers (`Cx::owner_load`).
    OwnerLoad,
    /// An `XMLHttpRequest`'s `timeout` fired (its `data` holds the generation
    /// token `XhrState::timeout_token`).
    XhrTimeout,
    /// An `EventSource`'s reconnection delay elapsed (its `data` holds
    /// `EventSourceState::reconnect_token`).
    EventSourceReconnect,
    /// A media element that loads looks at whether more came, and one that
    /// plays at how far it is (`Cx::media_timer_due`), of the timer its data
    /// numbers.
    MediaProgress,
    MediaTimeUpdate,
    /// Nothing moved over a `<video>` for long: its controls hide. And no
    /// second click came after one on it (`Cx::media_timer_due` too).
    MediaIdle,
    MediaClick,
    /// A canvas whose WebGL context is lost may have another.
    RestoreWebGl,
}

impl NativeAction {
    fn raw(self) -> u8 {
        match self {
            Self::SpinRepeat => 0,
            Self::AbortTimeout => 1,
            Self::OwnerLoad => 2,
            Self::XhrTimeout => 3,
            Self::EventSourceReconnect => 4,
            Self::MediaProgress => 5,
            Self::MediaTimeUpdate => 6,
            Self::MediaIdle => 7,
            Self::MediaClick => 8,
            Self::RestoreWebGl => 9,
        }
    }

    fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::SpinRepeat,
            1 => Self::AbortTimeout,
            2 => Self::OwnerLoad,
            3 => Self::XhrTimeout,
            5 => Self::MediaProgress,
            6 => Self::MediaTimeUpdate,
            7 => Self::MediaIdle,
            8 => Self::MediaClick,
            9 => Self::RestoreWebGl,
            _ => Self::EventSourceReconnect,
        }
    }
}

/// A timer's id, when it is due, its nesting level, its interval, and its
/// task's number (an interval's latest: the token its host's scheduler
/// holds for it, `Cx::take_timer_numbered`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimerState {
    pub id: i32,
    pub due: f64,
    pub nesting: u8,
    pub interval: Option<f64>,
    pub number: u64,
}

/// A window's `Location`: its document's URL, read through the window; or
/// a worker's global's (HTML's `WorkerLocation`): its URL.
#[derive(GcObject)]
pub struct Location {
    window: Member<Window>,
    worker: Member<crate::WorkerGlobalScope>,
    wrapper: JsEdge,
}

/// HTML's transient activation duration, in milliseconds (Blink's
/// `kActivationLifespan`).
const TRANSIENT_ACTIVATION_DURATION: f64 = 5000.0;

/// What a document's `<iframe>`s asked their frames to load, and its
/// `performance` hasn't told of yet, by the element.
pub(crate) type FrameLoads = Vec<(NodeId, FrameLoad)>;

impl<'gc> Cx<'_, 'gc> {
    /// A new window of `document` (which has none), its time origin now.
    ///
    /// # Panics
    ///
    /// If `document` isn't a document, or has a window already.
    pub fn create_window(&self, document: NodeRef<'gc>) -> Gc<'gc, Window> {
        assert_eq!(
            self.kind(document),
            NodeKind::Document,
            "a window's document"
        );
        let data = self.ensure_document_data(document);
        assert!(
            data.window.get(self.gc).is_none(),
            "a document has one window"
        );
        let context = self.create_execution_context();
        let window = self.gc.alloc_in(
            &sites::OTHER,
            WindowInit {
                context: Some(context),
                document: Some(document),
                location: None,
                history: None,
                navigator: None,
                screen: None,
                visual_viewport: None,
                locationbar: None,
                menubar: None,
                personalbar: None,
                scrollbars: None,
                statusbar: None,
                toolbar: None,
                status: LocalExternal::new(RefCell::new(DomString::from(""))),
                local_storage: None,
                session_storage: None,
                storage_events: LocalExternal::new(Cell::new(Vec::new())),
                navigation_timing: LocalExternal::new(Cell::new(None)),
                import_map: LocalExternal::new(RefCell::new(None)),
                hash_changes: LocalExternal::new(Cell::new(Vec::new())),
                listeners: None,
                intersection_observers: None,
                pending_intersection_observers: None,
                resize_observers: None,
                idle_callbacks: None,
                pending_images: None,
                last_idle_callback: Cell::new(0),
                focus_visible: Cell::new(true),
                agent_group: Cell::new(0),
                last_activation: Cell::new(f64::INFINITY),
                custom_elements: None,
                current_event: None,
                wrapper: (),
            },
        );
        data.window.set(self.gc, Some(window));
        self.note_agent_group(document);
        self.set_context_global(context, window);
        window
    }

    /// `window.status` (HTML legacy writable string, initially empty).
    pub fn window_status(&self, window: Gc<'gc, Window>) -> DomString {
        window.status.borrow().clone()
    }

    /// Updates `window.status` (stored per window, never rendered in chrome).
    pub fn set_window_status(&self, window: Gc<'gc, Window>, value: &str) {
        *window.status.borrow_mut() = value.into();
    }

    /// HTML's reuse of `window` for `document` (a child frame's initial
    /// `about:blank` navigated to a document of its origin: its window, and
    /// what is on it, stays; Blink's `DocumentLoader` reusing the
    /// `LocalDOMWindow`): the window's document is `document` now, the one
    /// before no window's.
    pub fn reuse_window(&self, window: Gc<'gc, Window>, document: NodeRef<'gc>) {
        let old = self.window_document(window);
        if let Some(data) = self.document_data(old) {
            data.window.set(self.gc, None);
        }
        let data = self.ensure_document_data(document);
        assert!(
            data.window.get(self.gc).is_none(),
            "a document has one window"
        );
        window.document.set(self.gc, Some(document));
        data.window.set(self.gc, Some(window));
        self.note_agent_group(document);
        // The new document's entry has its own state.
        self.set_window_history_state(window, None);
    }

    /// The frame that shows `window`'s document: its browsing context's,
    /// none once its document left it.
    fn window_frame(&self, window: Gc<'gc, Window>) -> Option<Gc<'gc, crate::Frame>> {
        self.frame_of_document(self.window_document(window))
    }

    /// The window of the frame that opened `window`'s browsing context
    /// (`Cx::frame_opener`), as it is now; none for a window whose
    /// document left its frame.
    pub fn window_opener(&self, window: Gc<'gc, Window>) -> Option<crate::DomWindow<'gc>> {
        let opener = self.frame_opener(self.window_frame(window)?)?;
        self.frame_window(opener)
    }

    /// `window`'s browsing context's opener is `opener`'s now (a new
    /// window's; none: HTML's disowning, `opener = null`).
    pub fn set_window_opener(
        &self,
        window: Gc<'gc, Window>,
        opener: Option<crate::DomWindow<'gc>>,
    ) {
        if let Some(frame) = self.window_frame(window) {
            self.set_frame_opener(
                frame,
                opener.and_then(|opener| self.frame_of_window(opener)),
            );
        }
    }

    /// The window of `window`'s browsing context's one permitted sandboxed
    /// navigator (`Cx::frame_permitted_sandboxed_navigator`), if any.
    pub fn window_permitted_sandboxed_navigator(
        &self,
        window: Gc<'gc, Window>,
    ) -> Option<crate::DomWindow<'gc>> {
        let navigator = self.frame_permitted_sandboxed_navigator(self.window_frame(window)?)?;
        self.frame_window(navigator)
    }

    /// Sets `window`'s browsing context's one permitted sandboxed navigator.
    pub fn set_window_permitted_sandboxed_navigator(
        &self,
        window: Gc<'gc, Window>,
        navigator: Option<crate::DomWindow<'gc>>,
    ) {
        if let Some(frame) = self.window_frame(window) {
            self.set_frame_permitted_sandboxed_navigator(
                frame,
                navigator.and_then(|navigator| self.frame_of_window(navigator)),
            );
        }
    }

    /// `window`'s browsing context's name (`window.name`); empty for a
    /// window whose document left its frame.
    pub fn window_name(&self, window: Gc<'gc, Window>) -> String {
        self.window_frame(window)
            .map(|frame| self.frame_name(frame))
            .unwrap_or_default()
    }

    /// `window`'s browsing context's name is `name` now.
    pub fn set_window_name(&self, window: Gc<'gc, Window>, name: String) {
        if let Some(frame) = self.window_frame(window) {
            self.set_frame_name(frame, name);
        }
    }

    /// Whether `window`'s top-level browsing context was made by script.
    pub fn window_opened_by_script(&self, window: Gc<'gc, Window>) -> bool {
        self.window_frame(window)
            .is_some_and(|frame| self.frame_opened_by_script(frame))
    }

    pub fn set_window_opened_by_script(&self, window: Gc<'gc, Window>, opened: bool) {
        if let Some(frame) = self.window_frame(window) {
            self.set_frame_opened_by_script(frame, opened);
        }
    }

    /// Whether `window.close()` has marked `window`'s browsing context as closing.
    pub fn window_closing(&self, window: Gc<'gc, Window>) -> bool {
        self.window_frame(window)
            .is_some_and(|frame| self.frame_closing(frame))
    }

    pub fn set_window_closing(&self, window: Gc<'gc, Window>, closing: bool) {
        if let Some(frame) = self.window_frame(window) {
            self.set_frame_closing(frame, closing);
        }
    }

    /// `window` activated (HTML's activation notification steps, for each
    /// window they reach: `dom_api`'s go through the frame tree): its
    /// last activation is now, by its own clock.
    pub fn notify_activation(&self, window: Gc<'gc, Window>) {
        window.last_activation.set(self.now_since(Some(window)));
        let doc = self.window_document(window);
        self.notify_close_watcher_user_activation(doc);
    }

    /// Whether `window` has transient activation (HTML's: activated less
    /// than the transient activation duration ago, Blink's 5 seconds).
    pub fn has_transient_activation(&self, window: Gc<'gc, Window>) -> bool {
        let last = window.last_activation.get();
        let now = self.now_since(Some(window));
        last <= now && now < last + TRANSIENT_ACTIVATION_DURATION
    }

    /// `window`'s current event (HTML's), if a listener of its realm runs.
    pub fn window_current_event(&self, window: Gc<'gc, Window>) -> Option<Gc<'gc, crate::Event>> {
        window.current_event.get(self.gc)
    }

    /// Sets `window`'s current event (HTML's "inner invoke": around a
    /// listener's call, the one before it again after).
    pub fn set_window_current_event(
        &self,
        window: Gc<'gc, Window>,
        event: Option<Gc<'gc, crate::Event>>,
    ) {
        window.current_event.set(self.gc, event);
    }

    /// Whether `window` has sticky activation (HTML's: user input has
    /// activated it).
    pub fn has_sticky_activation(&self, window: Gc<'gc, Window>) -> bool {
        window.last_activation.get() != f64::INFINITY
    }

    /// `window`'s activation consumed (HTML's "consume user activation",
    /// for each window of the page: `dom_api`'s): unless it was never
    /// activated, its last activation is minus infinity, its sticky
    /// activation kept.
    pub fn consume_activation(&self, window: Gc<'gc, Window>) {
        if window.last_activation.get() != f64::INFINITY {
            window.last_activation.set(f64::NEG_INFINITY);
        }
    }

    /// Whether `window`'s activation was consumed since it was last
    /// activated.
    pub fn activation_consumed(&self, window: Gc<'gc, Window>) -> bool {
        window.last_activation.get() == f64::NEG_INFINITY
    }

    /// `window`'s time origin as a Unix time, in milliseconds (HR-Time's
    /// `timeOrigin`, not coarsened).
    pub fn window_unix_time_origin(&self, window: Gc<'gc, Window>) -> f64 {
        self.context_unix_time_origin(self.window_context(window))
    }

    /// `context`'s time origin as a Unix time, in milliseconds.
    pub fn context_unix_time_origin(&self, context: Gc<'gc, crate::ExecutionContext>) -> f64 {
        self.changes.unix_origin.get() + context.time_origin.get()
    }

    /// Sets `window`'s time origin to `origin` (a navigation's start, the
    /// host's): its events' and timers' times count from it. One before the
    /// DOM was made (a navigation that started before its engine) is
    /// negative: the network's times of its navigation count from it too.
    pub fn set_window_time_origin(&self, window: Gc<'gc, Window>, origin: std::time::Instant) {
        self.set_context_time_origin(self.window_context(window), origin);
    }

    /// Sets `context`'s time origin to `origin` (a worker's: when its page
    /// made it, on another thread; Blink's `WorkerThread` takes the time as
    /// it is made), as `set_window_time_origin` does a window's.
    pub fn set_context_time_origin(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        origin: std::time::Instant,
    ) {
        let ms = match origin.checked_duration_since(self.origin) {
            Some(after) => after.as_secs_f64() * 1000.0,
            None => -self.origin.saturating_duration_since(origin).as_secs_f64() * 1000.0,
        };
        context.time_origin.set(ms);
    }

    /// HTML's "queue an element task" to fire an event of `event_type` at
    /// `element`: in its document's window, which runs it in a task of its
    /// own (`take_element_task_numbered`); none if its document has no window
    /// (Blink's event queue is its execution context's).
    pub fn queue_element_task(&self, element: NodeRef<'gc>, event_type: NameId) {
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        self.push_element_task(window, element, event_type, FIRE, 0);
    }

    /// `queue_element_task` of `canvas`'s `toBlob` callback, of the call
    /// `id` names: whether it was queued (its document has a window).
    pub(crate) fn queue_canvas_blob_task(&self, canvas: NodeRef<'gc>, id: u64) -> bool {
        let Some(window) = self.window_of(self.document_of(canvas)) else {
            return false;
        };
        self.push_element_task(window, canvas, crate::names::event::LOAD, CANVAS_BLOB, id);
        true
    }

    /// A task in which `canvas` hears that its 2D context is lost: whether it was queued
    /// (its document has a window, or it a context).
    pub(crate) fn queue_canvas_lost_task(&self, canvas: CanvasHost<'gc>) -> bool {
        match canvas {
            CanvasHost::Html(canvas) => {
                let Some(window) = self.window_of(self.document_of(canvas)) else {
                    return false;
                };
                let event = crate::names::event::CONTEXTLOST;
                self.push_element_task(window, canvas, event, CANVAS_LOST, 0);
            }
            CanvasHost::Offscreen(canvas) => {
                let Some(context) = self.offscreen_canvas_execution_context(canvas) else {
                    return false;
                };
                self.push_target_task(context, canvas, CANVAS_LOST, 0);
            }
        }
        true
    }

    /// A task in which `canvas` hears that its WebGL context is lost.
    pub(crate) fn queue_webgl_lost_task(&self, canvas: CanvasHost<'gc>) {
        match canvas {
            CanvasHost::Html(canvas) => {
                if let Some(window) = self.window_of(self.document_of(canvas)) {
                    let event = crate::names::event::WEBGLCONTEXTLOST;
                    self.push_element_task(window, canvas, event, WEBGL_LOST, 0);
                }
            }
            CanvasHost::Offscreen(canvas) => {
                if let Some(context) = self.offscreen_canvas_execution_context(canvas) {
                    self.push_target_task(context, canvas, WEBGL_LOST, 0);
                }
            }
        }
    }

    /// `queue_element_task` of a script element's external script, its
    /// turn come, in the window of `document`, the one it was prepared in:
    /// its load event waits for it, wherever the element went (the task
    /// runs nothing then). None without a window: nothing waits.
    pub(crate) fn queue_script_task(&self, element: NodeRef<'gc>, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.push_element_task(window, element, crate::names::event::LOAD, SCRIPT, 0);
    }

    /// Queues a `<form>` element's planned navigation on `document`'s window
    /// (DOM manipulation task source).
    pub fn queue_form_navigation_task(
        &self,
        form: NodeRef<'gc>,
        document: NodeRef<'gc>,
        generation: u64,
    ) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.push_element_task(
            window,
            form,
            crate::names::event::SUBMIT,
            FORM_NAVIGATION,
            generation,
        );
    }

    /// `queue_element_task` of an `<img>`'s step.
    pub(crate) fn queue_element_task_with(
        &self,
        element: NodeRef<'gc>,
        action: crate::ImageTaskAction,
    ) {
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        let (kind, data) = match action {
            crate::ImageTaskAction::Event {
                load: true,
                generation,
            } => (IMAGE_LOAD, generation),
            crate::ImageTaskAction::Event {
                load: false,
                generation,
            } => (IMAGE_ERROR, generation),
            crate::ImageTaskAction::Decode { promise } => (IMAGE_DECODE, promise),
            crate::ImageTaskAction::Reject { promise } => (IMAGE_REJECT, promise),
        };
        self.push_element_task(window, element, crate::names::event::LOAD, kind, data);
    }

    pub(crate) fn push_element_task(
        &self,
        window: Gc<'gc, Window>,
        element: NodeRef<'gc>,
        event_type: NameId,
        action: u8,
        data: u64,
    ) -> u64 {
        let context = self.window_context(window);
        self.push_task(context, Some(element), None, event_type, action, data)
    }

    /// A task of `element`'s for `Cx::take_text_track_task`.
    pub(crate) fn push_text_track_task(
        &self,
        window: Gc<'gc, Window>,
        element: NodeRef<'gc>,
        track: Option<Gc<'gc, crate::EventTargetImpl>>,
        event_type: NameId,
    ) {
        let context = self.window_context(window);
        self.push_task(context, Some(element), track, event_type, TEXT_TRACK, 0);
    }

    /// The element a task or UA timer of no element's is of in `context`:
    /// its window's document; none for a worker's global (Blink's tasks of
    /// an `ExecutionContext`'s task runner, no document needed).
    fn context_element(&self, context: Gc<'gc, crate::ExecutionContext>) -> Option<NodeRef<'gc>> {
        self.context_window(context)
            .map(|window| self.window_document(window))
    }

    /// A task of no element's or target's, in `context`'s queue (its
    /// element the document of the context's window, if a window's): a blob
    /// read's.
    pub(crate) fn push_context_task(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        action: u8,
        data: u64,
    ) {
        let element = self.context_element(context);
        self.push_task(context, element, None, crate::names::NONE, action, data);
    }

    /// A task of `target`'s, of no element, in `context`'s queue (its
    /// element the document of the context's window, if a window's).
    pub(crate) fn push_target_task(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        target: Gc<'gc, crate::EventTargetImpl>,
        action: u8,
        data: u64,
    ) {
        let element = self.context_element(context);
        self.push_task(
            context,
            element,
            Some(target),
            crate::names::NONE,
            action,
            data,
        );
    }

    /// `event_type` fires at `target`, of no element, in a task of `context`'s.
    pub(crate) fn queue_target_event(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        target: Gc<'gc, crate::EventTargetImpl>,
        event_type: NameId,
    ) {
        let element = self.context_element(context);
        self.push_task(context, element, Some(target), event_type, FIRE, 0);
    }

    fn push_task(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        element: Option<NodeRef<'gc>>,
        target: Option<Gc<'gc, crate::EventTargetImpl>>,
        event_type: NameId,
        action: u8,
        data: u64,
    ) -> u64 {
        let (queued, number) = self.stamp_queued_task();
        let task = self.gc.alloc_in(
            &sites::OTHER,
            ElementTaskInit {
                element,
                target,
                event_type: Cell::new(event_type),
                action: Cell::new(action),
                data: Cell::new(data),
                queued: Cell::new(queued),
                number: Cell::new(number),
            },
        );
        let tasks = match context.element_tasks.get(self.gc) {
            Some(tasks) => tasks,
            None => {
                let tasks = HeapVector::new(self.gc, 1);
                context.element_tasks.set(self.gc, Some(tasks));
                tasks
            }
        };
        tasks.push(self.gc, task);
        number
    }

    /// A native timer of `element`'s, doing `action` with `data` in
    /// `delay` milliseconds from `from` (since its window's time origin;
    /// none: now): in its document's window (none without one). One a
    /// native timer adds as it runs counts from the time it ran at, as an
    /// interval does.
    pub fn add_native_timer(
        &self,
        element: NodeRef<'gc>,
        action: NativeAction,
        data: u64,
        delay: f64,
        from: Option<f64>,
    ) {
        let Some(window) = self.window_of(self.document_of(element)) else {
            return;
        };
        self.push_native_timer(
            self.window_context(window),
            Some(element),
            None,
            action,
            data,
            from.unwrap_or_else(|| self.now_since(Some(window))) + delay,
        );
    }

    /// A native timer of `context`'s for `target`, an event target of no
    /// element, doing `action` in `delay` milliseconds from now (its element
    /// the document of the context's window, if a window's).
    pub fn add_target_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        target: Gc<'gc, crate::EventTargetImpl>,
        action: NativeAction,
        delay: f64,
    ) {
        let element = self.context_element(context);
        let due = self.now_in(Some(context)) + delay;
        self.push_native_timer(context, element, Some(target), action, 0, due);
    }

    /// Like [`Self::add_target_timer`], with an explicit `data` tag and
    /// absolute context-clock `due` time (milliseconds since time origin).
    pub fn add_target_timer_at(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        target: Gc<'gc, crate::EventTargetImpl>,
        action: NativeAction,
        data: u64,
        due: f64,
    ) {
        let element = self.context_element(context);
        self.push_native_timer(context, element, Some(target), action, data, due);
    }

    /// Cancels all pending native timers of `context` for `target` with `action`.
    pub fn cancel_target_timers(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        target: Gc<'gc, crate::EventTargetImpl>,
        action: NativeAction,
    ) {
        let Some(timers) = context.native_timers.get(self.gc) else {
            return;
        };
        let raw = action.raw();
        let mut i = 0;
        while let Some(timer) = timers.get(self.gc, i) {
            if timer.action.get() == raw
                && timer
                    .target
                    .get(self.gc)
                    .is_some_and(|t| Gc::ptr_eq(t, target))
            {
                timers.remove(self.gc, i);
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    fn push_native_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        element: Option<NodeRef<'gc>>,
        target: Option<Gc<'gc, crate::EventTargetImpl>>,
        action: NativeAction,
        data: u64,
        due: f64,
    ) {
        let timer = self.gc.alloc_in(
            &sites::OTHER,
            NativeTimerInit {
                element,
                target,
                action: Cell::new(action.raw()),
                data: Cell::new(data),
                due: Cell::new(due),
                number: Cell::new(self.next_task_number()),
            },
        );
        self.wake_for_task(timer.number.get(), Some(context.time_origin.get() + due));
        let timers = match context.native_timers.get(self.gc) {
            Some(timers) => timers,
            None => {
                let timers = HeapVector::new(self.gc, 1);
                context.native_timers.set(self.gc, Some(timers));
                timers
            }
        };
        timers.push(self.gc, timer);
    }

    /// `context`'s UA timer numbered `number`, taken out: the one a token
    /// of the host's scheduler stands for, due by its clock.
    pub fn take_native_timer_numbered(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<DueNativeTimer<'gc>> {
        let (index, timer) = self.find_native_timer(context, number)?;
        self.take_native_timer(context, index, timer)
    }

    fn take_native_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        index: usize,
        timer: Gc<'gc, NativeTimer>,
    ) -> Option<DueNativeTimer<'gc>> {
        context.native_timers.get(self.gc)?.remove(self.gc, index);
        Some(DueNativeTimer {
            element: timer.element.get(self.gc),
            action: NativeAction::from_raw(timer.action.get()),
            data: timer.data.get(),
            target: timer.target.get(self.gc),
        })
    }

    /// Whether `context` has an element task queued.
    pub fn has_element_task(&self, context: Gc<'gc, crate::ExecutionContext>) -> bool {
        context
            .element_tasks
            .get(self.gc)
            .is_some_and(|tasks| !tasks.is_empty())
    }

    /// `context`'s element task numbered `number`, taken out: the one a
    /// token of the host's scheduler stands for, wherever it is in the
    /// queue; its element (none for a worker's of no element), what it
    /// does, and the event target it is of if it is of no element's.
    pub fn take_element_task_numbered(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<(
        Option<NodeRef<'gc>>,
        ElementTaskKind,
        Option<Gc<'gc, crate::EventTargetImpl>>,
    )> {
        let tasks = context.element_tasks.get(self.gc)?;
        let index = self.find_element_task(context, number)?;
        let task = tasks.get(self.gc, index)?;
        tasks.remove(self.gc, index);
        let data = task.data.get();
        let kind = match task.action.get() {
            HASH_CHANGE => {
                let (old, new) = self
                    .context_window(context)
                    .and_then(|window| self.take_hash_change(window))
                    .expect("a hashchange queued with its task: a window's");
                ElementTaskKind::HashChange(old, new)
            }
            IMAGE_LOAD | IMAGE_ERROR => ElementTaskKind::Image(crate::ImageTaskAction::Event {
                load: task.action.get() == IMAGE_LOAD,
                generation: data,
            }),
            IMAGE_DECODE => {
                ElementTaskKind::Image(crate::ImageTaskAction::Decode { promise: data })
            }
            IMAGE_REJECT => {
                ElementTaskKind::Image(crate::ImageTaskAction::Reject { promise: data })
            }
            MEDIA => ElementTaskKind::Media(data),
            SOURCE_BUFFER => ElementTaskKind::SourceBufferStep(data),
            TEXT_TRACK => ElementTaskKind::TextTrack(task.event_type.get()),
            CANVAS_BLOB => ElementTaskKind::CanvasBlob(data),
            WEBGL_LOST => ElementTaskKind::WebGlLost,
            CANVAS_LOST => ElementTaskKind::CanvasLost,
            IMAGE_BITMAP => ElementTaskKind::ImageBitmap(data),
            SCRIPT => ElementTaskKind::Script,
            FILE_READ => ElementTaskKind::FileRead(
                data >> 2,
                match data & 3 {
                    0 => crate::ReadStep::LoadStart,
                    1 => crate::ReadStep::Progress,
                    2 => crate::ReadStep::Load,
                    _ => crate::ReadStep::Error,
                },
            ),
            PERFORMANCE_TIMELINE => ElementTaskKind::PerformanceTimeline,
            RESOURCE_TIMING_BUFFER_FULL => ElementTaskKind::ResourceTimingBufferFull,
            REPORTING_OBSERVER => ElementTaskKind::ReportingObserver,
            FONT_LOADING => ElementTaskKind::FontLoading,
            CRYPTO => ElementTaskKind::Crypto(data),
            WEBSOCKET => ElementTaskKind::WebSocket,
            EVENT_SOURCE => ElementTaskKind::EventSource,
            BROADCAST_CHANNEL => ElementTaskKind::BroadcastChannel,
            GEOLOCATION => ElementTaskKind::Geolocation(match data & 7 {
                0 => {
                    crate::GeolocationStep::Timer(u32::try_from(data >> 3).expect("a request's id"))
                }
                1 => crate::GeolocationStep::Permission { answered: false },
                2 => crate::GeolocationStep::Permission { answered: true },
                3 => crate::GeolocationStep::InsecureContext(
                    u32::try_from(data >> 3).expect("a request's id"),
                ),
                _ => crate::GeolocationStep::PermissionsPolicyDisabled(
                    u32::try_from(data >> 3).expect("a request's id"),
                ),
            }),
            WAKE_LOCK => ElementTaskKind::WakeLockPermission {
                promise: data >> 1,
                answered: data & 1 == 1,
            },
            NOTIFICATION_PERMISSION => ElementTaskKind::NotificationPermission(data),
            WINDOW_LOAD => ElementTaskKind::WindowLoad,
            JAVASCRIPT_URLS => ElementTaskKind::JavaScriptUrls,
            PARSE_ON => ElementTaskKind::ParseOn,
            STYLE_LOADS => ElementTaskKind::StyleLoads,
            DOCUMENT_END => ElementTaskKind::DocumentEnd,
            FORM_NAVIGATION => ElementTaskKind::FormNavigation(data),
            TOGGLE_EVENT => ElementTaskKind::Toggle(data),
            FULLSCREEN_STEPS => ElementTaskKind::FullscreenSteps,
            FULLSCREEN_REQUEST => ElementTaskKind::FullscreenRequest(data),
            FULLSCREEN_EXIT => ElementTaskKind::FullscreenExit(data),
            INTERSECTION_OBSERVERS => ElementTaskKind::IntersectionObservers,
            STORAGE_EVENT => ElementTaskKind::Storage(
                self.context_window(context)
                    .and_then(|window| self.take_storage_event(window))
                    .expect("a storage event queued with its task: a window's"),
            ),
            SECURITY_POLICY_VIOLATION => ElementTaskKind::SecurityPolicyViolation(Box::new(
                self.take_csp_violation(context)
                    .expect("a violation queued with its task"),
            )),
            BLOB_READ => ElementTaskKind::BlobRead(data),
            WORKER_ERROR => ElementTaskKind::WorkerError(
                task.target
                    .get(self.gc)
                    .and_then(|worker| self.take_worker_error(worker))
                    .expect("a worker's error queued with its task"),
            ),
            _ => ElementTaskKind::Fire(task.event_type.get()),
        };
        Some((task.element.get(self.gc), kind, task.target.get(self.gc)))
    }

    /// `document`'s window, if it has one.
    pub fn window_of(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, Window>> {
        self.document_data(document)?.window.get(self.gc)
    }

    /// `document`'s relevant global: its window, or for one of none the
    /// window whose script made it (`set_document_relevant_window`).
    pub fn document_relevant_window(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, Window>> {
        let data = self.document_data(document)?;
        data.window
            .get(self.gc)
            .or_else(|| data.relevant_window.get(self.gc))
    }

    /// `document`, which has no window of its own, made by script of
    /// `window` (or of a document whose relevant global it is).
    pub fn set_document_relevant_window(
        &self,
        document: NodeRef<'gc>,
        window: Option<Gc<'gc, Window>>,
    ) {
        self.ensure_document_data(document)
            .relevant_window
            .set(self.gc, window);
    }

    pub fn window_document(&self, window: Gc<'gc, Window>) -> NodeRef<'gc> {
        window.document.get(self.gc).expect("a window's document")
    }

    /// `window`'s `Location`, made at the first ask (the same after).
    pub fn window_location(&self, window: Gc<'gc, Window>) -> Gc<'gc, Location> {
        if let Some(location) = window.location.get(self.gc) {
            return location;
        }
        let location = self.gc.alloc_in(
            &sites::OTHER,
            LocationInit {
                window: Some(window),
                worker: None,
                wrapper: (),
            },
        );
        window.location.set(self.gc, Some(location));
        location
    }

    /// `global`'s `WorkerLocation`, made at the first ask (the same after).
    pub fn worker_location(&self, global: Gc<'gc, crate::WorkerGlobalScope>) -> Gc<'gc, Location> {
        if let Some(location) = global.location.get(self.gc) {
            return location;
        }
        let location = self.gc.alloc_in(
            &sites::OTHER,
            LocationInit {
                window: None,
                worker: Some(global),
                wrapper: (),
            },
        );
        global.location.set(self.gc, Some(location));
        location
    }

    /// The window whose `Location` `location` is; none for a worker's.
    pub fn location_window(&self, location: Gc<'gc, Location>) -> Option<Gc<'gc, Window>> {
        location.window.get(self.gc)
    }

    /// The worker's global whose `WorkerLocation` `location` is; none for a
    /// window's.
    pub fn location_worker(
        &self,
        location: Gc<'gc, Location>,
    ) -> Option<Gc<'gc, crate::WorkerGlobalScope>> {
        location.worker.get(self.gc)
    }

    /// `window`'s time origin, in milliseconds since the DOM was made.
    pub fn window_time_origin(&self, window: Gc<'gc, Window>) -> f64 {
        self.window_context(window).time_origin.get()
    }

    /// Milliseconds since `window`'s time origin, or since the DOM was made
    /// with none: an event's time (`timeStamp`'s, before it is coarsened).
    pub fn now_since(&self, window: Option<Gc<'gc, Window>>) -> f64 {
        let now = self.origin.elapsed().as_secs_f64() * 1000.0;
        window.map_or(now, |window| {
            now - self.window_context(window).time_origin.get()
        })
    }

    /// `document`'s URL, if it has one (a document a window's: what its
    /// `location` reads).
    pub fn document_url(&self, document: NodeRef<'gc>) -> Option<DomString> {
        let data = self.document_data(document)?;
        let url = data.into_ref().url.get().borrow();
        (!url.text.is_empty()).then(|| url.text.clone())
    }

    /// `f` with `document`'s URL as it parsed when it was set: none for a
    /// document with no URL or one that didn't parse. Lent, no copy made;
    /// `f` sets no document's URL.
    pub fn with_parsed_document_url<R>(
        &self,
        document: NodeRef<'gc>,
        f: impl FnOnce(Option<&::url::Url>) -> R,
    ) -> R {
        match self.document_data(document) {
            Some(data) => f(data.into_ref().url.get().borrow().parsed.as_ref()),
            None => f(None),
        }
    }

    /// A copy of `document`'s URL as it parsed when it was set
    /// (`with_parsed_document_url`'s), for a caller that keeps or changes
    /// it.
    pub fn parsed_document_url(&self, document: NodeRef<'gc>) -> Option<::url::Url> {
        self.with_parsed_document_url(document, |url| url.cloned())
    }

    /// Whether something (an `<img>`'s request) delays `document`'s load
    /// event: its host waits to fire it.
    pub fn load_event_delayed(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.load_delay.get() > 0)
    }

    /// One more (`delays`) or one fewer of what delays `document`'s load
    /// event: one without a window's data delays nothing.
    pub(crate) fn change_load_delay(&self, document: NodeRef<'gc>, delays: bool) {
        let Some(data) = self.document_data(document) else {
            return;
        };
        let count = data.load_delay.get();
        data.load_delay.set(if delays {
            count.checked_add(1).expect("fewer than 2^32 delays")
        } else {
            count.saturating_sub(1)
        });
    }

    /// `request_id`, a request its host fetches for `document`, delays its
    /// load event till it is done (`remove_load_request`).
    pub fn add_load_request(&self, document: NodeRef<'gc>, request_id: u64) {
        let data = self.ensure_document_data(document);
        let mut requests = data.load_requests.take();
        if !requests.contains(&request_id) {
            requests.push(request_id);
        }
        data.load_requests.set(requests);
    }

    /// `request_id`, of `document`'s load requests, done: it delays it no
    /// more. Nothing for one it doesn't have.
    pub fn remove_load_request(&self, document: NodeRef<'gc>, request_id: u64) {
        let Some(data) = self.document_data(document) else {
            return;
        };
        let mut requests = data.load_requests.take();
        requests.retain(|&id| id != request_id);
        data.load_requests.set(requests);
    }

    /// Whether a request its host fetches for `document` delays its load
    /// event (`add_load_request`).
    pub fn has_load_requests(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document).is_some_and(|data| {
            let requests = data.load_requests.take();
            let any = !requests.is_empty();
            data.load_requests.set(requests);
            any
        })
    }

    /// How far `document`'s loading is: from its readiness, whether its
    /// `DOMContentLoaded` fired and its window's `load` task was queued,
    /// and whether its host ended its load. One with no data (none was
    /// loaded) is loaded.
    pub fn load_progress(&self, document: NodeRef<'gc>) -> crate::LoadProgress {
        use crate::LoadProgress;
        let Some(data) = self.document_data(document) else {
            return LoadProgress::Loaded;
        };
        if data.load_ended.get() {
            LoadProgress::Loaded
        } else if data.load_queued.get() {
            LoadProgress::LoadQueued
        } else if data.content_loaded.get() {
            LoadProgress::Parsed
        } else {
            match self.ready_state(document) {
                DocumentReadyState::Loading => LoadProgress::Loading,
                DocumentReadyState::Interactive => LoadProgress::Deferring,
                // Complete with no `load` queued: a child frame's initial
                // `about:blank`, complete as it is made (no one sets it
                // loading), or one its host loads no more.
                DocumentReadyState::Complete => LoadProgress::Loaded,
            }
        }
    }

    /// `url`, a subresource of `document`'s, failed to load or was of no
    /// use (an image that doesn't decode, a script of no JavaScript type,
    /// a sheet that isn't CSS, a `<link>`'s `href` that doesn't parse):
    /// noted by whoever found it, its host hears of them with the
    /// document's load (`take_failed_loads`).
    pub fn note_load_failed(&self, document: NodeRef<'gc>, url: String) {
        let data = self.ensure_document_data(document);
        let mut failed = data.failed_loads.take();
        failed.push(url);
        data.failed_loads.set(failed);
    }

    /// The URLs of `document`'s subresources that failed
    /// (`note_load_failed`), in order, taken.
    pub fn take_failed_loads(&self, document: NodeRef<'gc>) -> Vec<String> {
        self.document_data(document)
            .map(|data| data.failed_loads.take())
            .unwrap_or_default()
    }

    /// Whether `document` isn't to be rendered yet (Blink's
    /// `Document::ShouldScheduleLayout` and `HaveRenderBlockingResourcesLoaded`):
    /// its parser is at work and hasn't made its body, or a `<link>`'s or an
    /// `@import`'s sheet that blocks its rendering is loading. Asked as it is to be
    /// rendered: nothing pushes it.
    pub fn render_blocked(&self, document: NodeRef<'gc>) -> bool {
        (self.load_progress(document) == crate::LoadProgress::Loading
            && self.body(document).is_none())
            || self.render_blocking_sheet_loading(document)
    }

    /// Whether `document`'s `DOMContentLoaded` fired (`set_content_loaded`;
    /// an aborted parser's never does).
    pub fn content_loaded(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.content_loaded.get())
    }

    /// `document`'s `DOMContentLoaded` is to fire: it is parsed
    /// (`load_progress`).
    pub fn set_content_loaded(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document).content_loaded.set(true);
    }

    /// `document`'s host ended its load: its iframe's `load` fired, or its
    /// parser aborted (`load_progress`). It delays its parent's load event
    /// no more.
    pub fn set_load_ended(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document).load_ended.set(true);
    }

    /// Whether `document`'s frame has a navigation on its way, as its host
    /// told (`set_frame_navigating`).
    pub fn frame_navigating(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.frame_navigating.get())
    }

    /// What `owner`, an `<iframe>` of `document`'s, asked its frame to load, in
    /// place of what it asked for before, if that isn't told of yet; none if
    /// `performance` tells of nothing of the kind.
    pub fn set_frame_load(&self, document: NodeRef<'gc>, owner: NodeId, load: Option<FrameLoad>) {
        self.take_frame_load(document, owner);
        if let Some(load) = load {
            let data = self.ensure_document_data(document);
            data.frame_loads.borrow_mut().push((owner, load));
        }
    }

    /// What `owner`, an `<iframe>` of `document`'s, asked its frame to load,
    /// taken: for `document`'s `performance` to tell of, or for nobody, the
    /// frame gone.
    pub fn take_frame_load(&self, document: NodeRef<'gc>, owner: NodeId) -> Option<FrameLoad> {
        self.take_frame_load_if(document, |its, _| its == owner)
    }

    /// [`Self::take_frame_load`] of whichever `<iframe>` of `document`'s asked
    /// for navigation `id`, its host's number; none if it has asked for
    /// another since, or its frame went.
    pub fn take_frame_load_of(&self, document: NodeRef<'gc>, id: u64) -> Option<FrameLoad> {
        self.take_frame_load_if(document, |_, load| load.navigation == Some(id))
    }

    fn take_frame_load_if(
        &self,
        document: NodeRef<'gc>,
        found: impl Fn(NodeId, &FrameLoad) -> bool,
    ) -> Option<FrameLoad> {
        let data = self.document_data(document)?;
        let mut loads = data.frame_loads.borrow_mut();
        let at = loads.iter().position(|(owner, load)| found(*owner, load))?;
        Some(loads.swap_remove(at).1)
    }

    /// The latest of the `load`s `document`'s iframe puts off
    /// (`NativeAction::OwnerLoad`), by number: none (0) yet.
    pub fn owner_load(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.owner_load.get())
    }

    /// Another `load` `document`'s iframe puts off, in place of the one
    /// before: its number.
    pub fn next_owner_load(&self, document: NodeRef<'gc>) -> u64 {
        let data = self.ensure_document_data(document);
        let next = data
            .owner_load
            .get()
            .checked_add(1)
            .expect("fewer than 2^64 loads put off");
        data.owner_load.set(next);
        next
    }

    /// `document`'s frame has a navigation on its way (`navigating`) or
    /// none now, as its host has it: one that commits brings a document
    /// of its own, which has none.
    pub fn set_frame_navigating(&self, document: NodeRef<'gc>, navigating: bool) {
        self.ensure_document_data(document)
            .frame_navigating
            .set(navigating);
    }

    /// `url`, a `javascript:` URL `document`'s frame navigates to, run in
    /// a task of the document's (Blink's `Document::ProcessJavaScriptUrl`:
    /// one task for those navigated to before it runs, bound to the
    /// document: a document discarded meanwhile runs none). Its load
    /// doesn't wait for them: one queued after them runs after them all
    /// the same. Nothing without a window.
    pub fn queue_javascript_url(&self, document: NodeRef<'gc>, url: &str) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let data = self.ensure_document_data(document);
        let mut urls = data.javascript_urls.take();
        urls.push(url.to_owned());
        data.javascript_urls.set(urls);
        if !data.javascript_url_task.replace(true) {
            self.push_element_task(
                window,
                document,
                crate::names::event::LOAD,
                JAVASCRIPT_URLS,
                0,
            );
        }
    }

    /// The `javascript:` URLs `document`'s task is to run, taken
    /// (`ElementTaskKind::JavaScriptUrls`).
    pub fn take_javascript_urls(&self, document: NodeRef<'gc>) -> Vec<String> {
        let Some(data) = self.document_data(document) else {
            return Vec::new();
        };
        data.javascript_url_task.set(false);
        data.javascript_urls.take()
    }

    /// `document`'s `javascript:` URLs not run, its frame navigating on
    /// (Blink's `CancelPendingJavaScriptUrls`): its task runs none.
    pub fn cancel_javascript_urls(&self, document: NodeRef<'gc>) {
        if let Some(data) = self.document_data(document) {
            data.javascript_urls.set(Vec::new());
        }
    }

    /// Current `window.stop()` generation for `document` (starts at `0`).
    pub fn document_stop_generation(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.stop_generation.get())
    }

    /// Advances `document`'s `window.stop()` generation to invalidate queued
    /// `<form>` planned navigations targeting `document`.
    pub fn bump_document_stop_generation(&self, document: NodeRef<'gc>) {
        let data = self.ensure_document_data(document);
        data.stop_generation
            .set(data.stop_generation.get().wrapping_add(1));
    }

    /// Whether `document` is unloading (HTML's unload counter above 0):
    /// its `pagehide` or `unload` is being fired. It makes no child frame
    /// and navigates nowhere meanwhile (Blink's `SubframeLoadingDisabler`
    /// and `FrameNavigationDisabler` as its frame detaches).
    pub fn unloading(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.unload_counter.get() > 0)
    }

    /// `document`'s unload counter one more (`unloading`), or one fewer.
    pub fn change_unload_counter(&self, document: NodeRef<'gc>, unloading: bool) {
        let data = self.ensure_document_data(document);
        let count = data.unload_counter.get();
        data.unload_counter.set(if unloading {
            count
                .checked_add(1)
                .expect("fewer than 2^32 unloads nested")
        } else {
            count.saturating_sub(1)
        });
    }

    /// `event` (`pagehide` or `unload`) is being dispatched to `document`'s
    /// window, or none is any more (Blink's `load_event_progress_`, as
    /// `Document::PageDismissalEventBeingDispatched` reads it).
    pub fn set_dismissal_event(&self, document: NodeRef<'gc>, event: Option<crate::NameId>) {
        self.ensure_document_data(document)
            .dismissal_event
            .set(event);
    }

    /// Whether `document.write()`, `open()` and `close()` throw in
    /// `document` now (HTML's throw-on-dynamic-markup-insertion counter
    /// above 0): its parser is constructing a custom element, whose
    /// constructor and reactions must leave the parser's input alone
    /// (Blink's `ThrowOnDynamicMarkupInsertionCountIncrementer`).
    pub fn throws_on_dynamic_markup_insertion(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.throw_on_dynamic_markup_insertion.get() > 0)
    }

    /// `document`'s throw-on-dynamic-markup-insertion counter one more
    /// (`throws_on_dynamic_markup_insertion`), or one fewer.
    pub fn change_throw_on_dynamic_markup_insertion(&self, document: NodeRef<'gc>, entering: bool) {
        let data = self.ensure_document_data(document);
        let count = data.throw_on_dynamic_markup_insertion.get();
        data.throw_on_dynamic_markup_insertion.set(if entering {
            count
                .checked_add(1)
                .expect("fewer than 2^32 constructions nested")
        } else {
            count.saturating_sub(1)
        });
    }

    /// Whether `document.write()` with no insertion point does nothing in
    /// `document` now, rather than open it (HTML's
    /// ignore-destructive-writes counter above 0): one of its external or
    /// module scripts is running (Blink's
    /// `IgnoreDestructiveWriteCountIncrementer`).
    pub fn ignores_destructive_writes(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.ignore_destructive_writes.get() > 0)
    }

    /// `document`'s ignore-destructive-writes counter one more
    /// (`ignores_destructive_writes`), or one fewer.
    pub fn change_ignore_destructive_writes(&self, document: NodeRef<'gc>, entering: bool) {
        let data = self.ensure_document_data(document);
        let count = data.ignore_destructive_writes.get();
        data.ignore_destructive_writes.set(if entering {
            count
                .checked_add(1)
                .expect("fewer than 2^32 scripts nested")
        } else {
            count.saturating_sub(1)
        });
    }

    /// HTML's "active parser was aborted" of `document`: its parser
    /// stopped short of its input's end (`set_active_parser_aborted`), and
    /// `document.open()` and `write()` do nothing in it since (Blink's
    /// `ignore_opens_and_writes_for_abort_`: written just after a
    /// navigation started, they would cancel it otherwise).
    pub fn active_parser_aborted(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.active_parser_aborted.get())
    }

    /// `document`'s parser was aborted (`active_parser_aborted`).
    pub fn set_active_parser_aborted(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document)
            .active_parser_aborted
            .set(true);
    }

    /// HTML's "iframe load event steps" begin for `document`, its iframe's
    /// content document: whether its iframe is to fire `load` at all (not
    /// if `document.open()` was called in it while an earlier one was
    /// fired: its "mute iframe load", which keeps a `load` listener that
    /// writes the document anew from being called for ever); its "iframe
    /// load in progress" is set then, till `end_iframe_load`.
    pub fn start_iframe_load(&self, document: NodeRef<'gc>) -> bool {
        let data = self.ensure_document_data(document);
        if data.mute_iframe_load.get() {
            return false;
        }
        data.iframe_load_in_progress.set(true);
        true
    }

    /// `document`'s iframe fired its `load` (`start_iframe_load`).
    pub fn end_iframe_load(&self, document: NodeRef<'gc>) {
        if let Some(data) = self.document_data(document) {
            data.iframe_load_in_progress.set(false);
        }
    }

    /// HTML's "document open steps" as far as `document`'s own state goes
    /// (Blink's `Document::open` and `ImplicitOpen`): its readiness is
    /// loading again, with none of "the end" done (its `DOMContentLoaded`,
    /// its window's `load` queued or fired, its load ended: all to come
    /// once more, after `document.close()`); it is no initial `about:blank`
    /// any more (its subresources go through the loader they did), and in
    /// no-quirks mode till its new parser says otherwise. A `load` task
    /// queued before is dropped as it comes (`window_load_queued`).
    pub fn open_document(&self, document: NodeRef<'gc>) {
        // A child frame's initial `about:blank` is found its creator's
        // loader by being one (`document_loader`): its subresources go
        // through that one still, so it is the document's own from now.
        let loader = self.document_loader(document);
        let data = self.ensure_document_data(document);
        if data.loader.get().is_none() {
            data.loader.set(loader.map(|found| found.loader));
        }
        data.ready_state
            .set(ready_state_bits(DocumentReadyState::Loading));
        data.content_loaded.set(false);
        data.load_queued.set(false);
        data.load_ended.set(false);
        data.initial_about_blank.set(false);
        // Opened as its iframe's `load` is fired: the iframe fires none
        // for it again.
        if data.iframe_load_in_progress.get() {
            data.mute_iframe_load.set(true);
        }
        self.set_quirks_mode(document, crate::QuirksMode::NoQuirks);
    }

    /// Whether `document`'s window's `load` task is queued, or ran with
    /// its load yet to end (`queue_window_load`): not once the document
    /// was opened since (`open_document`), whose task does nothing.
    pub fn window_load_queued(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.load_queued.get())
    }

    /// A `document.write()` call into `document`'s parser begins, one
    /// deeper than those it is nested in (a written script that writes):
    /// whether it may write. Past `MAX_WRITE_DEPTH` it may not, nor may
    /// any after it until the outermost returned (Blink's
    /// `Document::write`: `write_recursion_is_too_deep_` stays set as the
    /// calls unwind). `leave_document_write` as it ends, either way.
    pub fn enter_document_write(&self, document: NodeRef<'gc>) -> bool {
        let data = self.ensure_document_data(document);
        let depth = data.write_depth.get().saturating_add(1);
        data.write_depth.set(depth);
        if depth == 1 {
            data.write_too_deep.set(false);
        } else if depth > MAX_WRITE_DEPTH {
            data.write_too_deep.set(true);
        }
        !data.write_too_deep.get()
    }

    /// The `document.write()` call last entered (`enter_document_write`)
    /// ended.
    pub fn leave_document_write(&self, document: NodeRef<'gc>) {
        let data = self.ensure_document_data(document);
        data.write_depth
            .set(data.write_depth.get().saturating_sub(1));
    }

    /// `document`'s readiness: complete if it has no data (none was set).
    pub fn ready_state(&self, document: NodeRef<'gc>) -> DocumentReadyState {
        match self
            .document_data(document)
            .map(|data| data.ready_state.get())
        {
            Some(0) => DocumentReadyState::Loading,
            Some(1) => DocumentReadyState::Interactive,
            _ => DocumentReadyState::Complete,
        }
    }

    pub fn set_ready_state(&self, document: NodeRef<'gc>, state: DocumentReadyState) {
        self.ensure_document_data(document)
            .ready_state
            .set(ready_state_bits(state));
    }

    /// Sets `document`'s URL: as it is made, before its origin is decided
    /// (`commit_document_origin`, which sets it), and after that to one of
    /// the same origin alone (a fragment's or `history`'s change,
    /// `document.open()`'s): its origin stays as decided.
    pub fn set_document_url(&self, document: NodeRef<'gc>, url: &str) {
        let data = self.ensure_document_data(document);
        let parsed = ::url::Url::parse(url).ok();
        debug_assert!(
            data.origin.get(self.gc).is_none_or(|origin| {
                // One decided from this document's URL: a tuple origin's
                // document goes to no other origin's URL; `about:blank`
                // and `about:srcdoc` name none (those of a child frame
                // of its origin whose script opened it).
                match (&*origin.into_ref().origin, &parsed) {
                    (Some(decided @ ::url::Origin::Tuple(..)), Some(parsed))
                        if !origin.sandboxed
                            && origin
                                .document
                                .get(self.gc)
                                .is_some_and(|of| Gc::ptr_eq(of, document)) =>
                    {
                        *decided == parsed.origin() || parsed.scheme() == "about"
                    }
                    _ => true,
                }
            }),
            "a document's URL changes to one of its origin"
        );
        // Parsed here, once: its origin, its scheme and its `location`'s
        // parts are asked for far more often than it is set.
        *data.into_ref().url.get().borrow_mut() = crate::DocumentUrl {
            text: DomString::new(url),
            parsed,
        };
        self.bump_web_font_context_version(data);
        self.base_url_stale(document);
    }

    /// `document`'s content type (`contentType`): what its host gave, else
    /// `text/html` for an HTML document and `application/xml` for another
    /// (DOM's default for one script makes).
    pub fn document_content_type(&self, document: NodeRef<'gc>) -> DomString {
        let given = self
            .document_data(document)
            .map(|data| data.into_ref().content_type.get().borrow().clone())
            .filter(|given| !given.is_empty());
        given.unwrap_or_else(|| {
            DomString::new(if self.is_html_document(document) {
                "text/html"
            } else {
                "application/xml"
            })
        })
    }

    pub fn set_document_content_type(&self, document: NodeRef<'gc>, content_type: &str) {
        let data = self.ensure_document_data(document);
        *data.into_ref().content_type.get().borrow_mut() = DomString::new(content_type);
    }

    /// `document`'s character encoding: what its host decoded it as, else
    /// `UTF-8`.
    pub fn document_encoding(&self, document: NodeRef<'gc>) -> &'static encoding_rs::Encoding {
        self.document_data(document)
            .map_or(encoding_rs::UTF_8, |data| {
                data.into_ref().encoding.get().get()
            })
    }

    /// Sets `document`'s character encoding (invalidating any cached base URL
    /// because `<base href>` resolves using the document's encoding).
    pub fn set_document_encoding(
        &self,
        document: NodeRef<'gc>,
        encoding: &'static encoding_rs::Encoding,
    ) {
        let data = self.ensure_document_data(document);
        let cell = data.into_ref().encoding.get();
        if cell.get() != encoding {
            cell.set(encoding);
            self.base_url_stale(document);
        }
    }

    /// `document`'s character encoding's name (`characterSet`): what its
    /// host decoded it as, else `UTF-8`.
    pub fn document_character_set(&self, document: NodeRef<'gc>) -> DomString {
        DomString::new(self.document_encoding(document).name())
    }

    /// `document.referrer` (HTML's `Document::referrer`), empty string when
    /// none.
    pub fn document_referrer(&self, document: NodeRef<'gc>) -> DomString {
        self.document_data(document).map_or_else(
            || DomString::new(""),
            |data| DomString::new(data.into_ref().referrer.get().borrow().as_ref()),
        )
    }

    /// Sets `document.referrer` (called on commit and for renderer-committed
    /// `javascript:` URL replacements).
    pub fn set_document_referrer(&self, document: NodeRef<'gc>, referrer: &str) {
        let data = self.ensure_document_data(document);
        *data.into_ref().referrer.get().borrow_mut() = Box::from(referrer);
    }

    /// `document`'s policy container referrer policy (`Default` when none).
    pub fn document_referrer_policy(&self, document: NodeRef<'gc>) -> crate::ReferrerPolicy {
        self.document_data(document)
            .map_or(crate::ReferrerPolicy::Default, |data| {
                data.into_ref().referrer_policy.get().get()
            })
    }

    /// Sets `document`'s policy container referrer policy.
    pub fn set_document_referrer_policy(
        &self,
        document: NodeRef<'gc>,
        policy: crate::ReferrerPolicy,
    ) {
        let data = self.ensure_document_data(document);
        data.into_ref().referrer_policy.get().set(policy);
    }

    /// `document`'s evaluated Permissions Policy (defaults to a top-level
    /// policy with no header restrictions for `document`'s origin).
    pub fn document_permissions_policy(&self, document: NodeRef<'gc>) -> site::PermissionsPolicy {
        if let Some(policy) = self
            .document_data(document)
            .and_then(|data| data.into_ref().permissions_policy.get().borrow().clone())
        {
            return policy;
        }
        let origin = self
            .document_origin(document)
            .unwrap_or_else(url::Origin::new_opaque);
        site::PermissionsPolicy::create_from_parent(None, &[], Vec::new(), origin)
    }

    /// Sets `document`'s evaluated Permissions Policy.
    pub fn set_document_permissions_policy(
        &self,
        document: NodeRef<'gc>,
        policy: site::PermissionsPolicy,
    ) {
        let data = self.ensure_document_data(document);
        *data.into_ref().permissions_policy.get().borrow_mut() = Some(policy);
    }

    /// `document`'s Content Security Policies (none for one that was given
    /// none).
    pub fn document_content_security_policies(
        &self,
        document: NodeRef<'gc>,
    ) -> Arc<[site::csp::Policy]> {
        self.document_data(document)
            .map_or_else(Arc::default, |data| {
                Arc::clone(&data.into_ref().content_security_policies.get().borrow())
            })
    }

    /// Whether `document` has a Content Security Policy: what most don't,
    /// asked before anything is made to ask them.
    pub fn has_content_security_policies(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document).is_some_and(|data| {
            !data
                .into_ref()
                .content_security_policies
                .get()
                .borrow()
                .is_empty()
        })
    }

    /// Sets `document`'s Content Security Policies: if they refuse strings
    /// compiled as script now and didn't, or the other way, its realm is to
    /// be told (`Cx::take_code_generation_changes`).
    pub fn set_document_content_security_policies(
        &self,
        document: NodeRef<'gc>,
        policies: Arc<[site::csp::Policy]>,
    ) {
        let refuses = |policies: &[site::csp::Policy]| {
            site::csp::refuses_eval(policies, site::csp::EvalKind::Script)
        };
        let data = self.ensure_document_data(document);
        let changed = {
            let mut current = data.into_ref().content_security_policies.get().borrow_mut();
            let refused = refuses(&current);
            *current = policies;
            refuses(&current) != refused
        };
        if changed {
            self.code_generation_changed(document);
        }
        self.bump_web_font_context_version(data);
    }

    /// Whether `document` prohibits mixed security contexts (Mixed Content
    /// Level 2 §3.1).
    pub fn document_prohibits_mixed_security_contexts(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.prohibits_mixed_security_contexts.get())
    }

    /// Sets whether `document` prohibits mixed security contexts.
    pub fn set_document_prohibits_mixed_security_contexts(
        &self,
        document: NodeRef<'gc>,
        prohibits: bool,
    ) {
        let data = self.ensure_document_data(document);
        if data.prohibits_mixed_security_contexts.get() != prohibits {
            data.prohibits_mixed_security_contexts.set(prohibits);
            self.bump_web_font_context_version(data);
        }
    }

    /// `document`'s effective `InsecureRequestPolicy` (`block-all-mixed-content`
    /// and `upgrade-insecure-requests`).
    pub fn document_insecure_requests_policy(
        &self,
        document: NodeRef<'gc>,
    ) -> site::mixed_content::InsecureRequestPolicy {
        self.document_data(document).map_or(
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            |data| data.into_ref().insecure_requests_policy.get().get(),
        )
    }

    /// Sets `document`'s effective `InsecureRequestPolicy`.
    pub fn set_document_insecure_requests_policy(
        &self,
        document: NodeRef<'gc>,
        policy: site::mixed_content::InsecureRequestPolicy,
    ) {
        let data = self.ensure_document_data(document);
        let cell = data.into_ref().insecure_requests_policy.get();
        if cell.get() != policy {
            cell.set(policy);
            self.bump_web_font_context_version(data);
        }
    }

    /// Version counter that changes whenever `document`'s URL, origin, CSP,
    /// mixed-content flag, or insecure-requests policy changes.
    #[inline]
    pub fn document_web_font_context_version(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.web_font_context_version.get())
    }

    #[inline]
    pub(crate) fn bump_web_font_context_version(&self, data: Gc<'gc, crate::DocumentData>) {
        data.web_font_context_version
            .set(data.web_font_context_version.get().wrapping_add(1));
    }

    /// Whether `feature` is enabled in `document`'s Permissions Policy without
    /// cloning the policy structure.
    pub fn document_allows_feature(
        &self,
        document: NodeRef<'gc>,
        feature: site::PermissionsPolicyFeature,
    ) -> bool {
        if let Some(data) = self.document_data(document)
            && let Some(policy) = data.into_ref().permissions_policy.get().borrow().as_ref()
        {
            return policy.is_feature_enabled(feature);
        }
        true
    }

    /// `document.currentScript`.
    pub fn current_script(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.current_script.get(self.gc)
    }

    /// `document`'s currently executing script is `script` now (HTML's
    /// "execute the script element": a script in a shadow tree is none);
    /// the one before, to put back after.
    pub fn set_current_script(
        &self,
        document: NodeRef<'gc>,
        script: Option<NodeRef<'gc>>,
    ) -> Option<NodeRef<'gc>> {
        let data = self.ensure_document_data(document);
        let before = data.current_script.get(self.gc);
        data.current_script.set(self.gc, script);
        before
    }

    /// `document`'s data, made if it has none.
    pub(crate) fn ensure_document_data(&self, document: NodeRef<'gc>) -> Gc<'gc, DocumentData> {
        if let Some(data) = self.document_data(document) {
            return data;
        }
        let data = self
            .gc
            .alloc_beside(document, &sites::OTHER, new_document_data());
        document.data.set(self.gc, Some(data.erase()));
        data
    }

    /// A new timer of `context`, due `timeout` milliseconds from now (HTML's
    /// timer initialization steps: a negative timeout is 0; made by a
    /// timer nested deeper than 5, at least 4 ms), repeating every
    /// `timeout` if `repeat`, its nesting level one more than the timer
    /// running now. Its callback and arguments are the engine's to set.
    pub fn add_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        timeout: f64,
        repeat: bool,
    ) -> Gc<'gc, Timer> {
        let running = context.nesting.get();
        let timeout = clamp_timeout(timeout, running);
        let id = context
            .last_timer_id
            .get()
            .checked_add(1)
            .expect("fewer than 2^31 timers a window");
        context.last_timer_id.set(id);
        let timer = self.gc.alloc_in(
            &sites::OTHER,
            TimerInit {
                id: Cell::new(id),
                due: Cell::new(self.now_in(Some(context)) + timeout),
                number: Cell::new(self.next_task_number()),
                interval: Cell::new(repeat.then_some(timeout)),
                nesting: Cell::new(running.saturating_add(1)),
                callback: (),
                arguments: (),
            },
        );
        let timers = match context.timers.get(self.gc) {
            Some(timers) => timers,
            None => {
                let timers = HeapVector::new(self.gc, 1);
                context.timers.set(self.gc, Some(timers));
                timers
            }
        };
        timers.push(self.gc, timer);
        self.wake_for_task(
            timer.number.get(),
            Some(context.time_origin.get() + timer.due.get()),
        );
        timer
    }

    /// A new animation frame callback of `context` (`requestAnimationFrame`),
    /// its handle one more than the last; its callback is the engine's to
    /// set.
    pub fn add_animation_frame(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
    ) -> Gc<'gc, AnimationFrame> {
        self.add_frame(&context.animation_frames, &context.last_animation_frame)
    }

    /// A new callback in `frames`, its handle one more than the `last` one's.
    pub(crate) fn add_frame(
        &self,
        list: &Member<HeapVector<AnimationFrame>>,
        last: &Cell<u32>,
    ) -> Gc<'gc, AnimationFrame> {
        let handle = last
            .get()
            .checked_add(1)
            .expect("fewer than 2^32 callbacks of a context's or a video's");
        last.set(handle);
        let frame = self.gc.alloc_in(
            &sites::OTHER,
            AnimationFrameInit {
                handle: Cell::new(handle),
                callback: (),
            },
        );
        let frames = match list.get(self.gc) {
            Some(frames) => frames,
            None => {
                let frames = HeapVector::new(self.gc, 1);
                list.set(self.gc, Some(frames));
                frames
            }
        };
        frames.push(self.gc, frame);
        frame
    }

    pub fn animation_frame_handle(&self, frame: Gc<'gc, AnimationFrame>) -> u32 {
        frame.handle.get()
    }

    /// `frame`'s reference to its callback, which only the JS engine reads
    /// and writes.
    pub fn animation_frame_callback_edge(&self, frame: Gc<'gc, AnimationFrame>) -> &'gc JsEdge {
        &frame.into_ref().callback
    }

    /// The handles of `context`'s animation frame callbacks, in the order
    /// requested: what a frame runs (HTML's "getting the keys" of the map:
    /// one requested meanwhile waits for the next frame).
    pub fn animation_frame_handles(&self, context: Gc<'gc, crate::ExecutionContext>) -> Vec<u32> {
        self.frame_handles(&context.animation_frames)
    }

    /// The handles of the callbacks in `list`, in order.
    pub(crate) fn frame_handles(&self, list: &Member<HeapVector<AnimationFrame>>) -> Vec<u32> {
        list.get(self.gc).map_or_else(Vec::new, |frames| {
            (0..frames.len())
                .filter_map(|index| frames.get(self.gc, index))
                .map(|frame| frame.handle.get())
                .collect()
        })
    }

    /// Whether `context` has an animation frame callback: what asks for a
    /// frame.
    pub fn has_animation_frames(&self, context: Gc<'gc, crate::ExecutionContext>) -> bool {
        context
            .animation_frames
            .get(self.gc)
            .is_some_and(|frames| !frames.is_empty())
    }

    /// `context`'s animation frame callback `handle` taken out, if it has it
    /// (`cancelAnimationFrame`, and a frame running it).
    pub fn take_animation_frame(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        handle: u32,
    ) -> Option<Gc<'gc, AnimationFrame>> {
        self.take_frame(&context.animation_frames, handle)
    }

    /// The callback `handle` taken out of `list`, if it has it.
    pub(crate) fn take_frame(
        &self,
        list: &Member<HeapVector<AnimationFrame>>,
        handle: u32,
    ) -> Option<Gc<'gc, AnimationFrame>> {
        let frames = list.get(self.gc)?;
        let index = (0..frames.len()).find(|&index| {
            frames
                .get(self.gc, index)
                .is_some_and(|frame| frame.handle.get() == handle)
        })?;
        let frame = frames.get(self.gc, index);
        frames.remove(self.gc, index);
        frame
    }

    /// `document`'s window's agent cluster is of its page's browsing
    /// context group, from now on: called as a document gets a page or a
    /// window, whichever is last.
    pub(crate) fn note_agent_group(&self, document: NodeRef<'gc>) {
        if let (Some(window), Some(page)) = (self.window_of(document), self.document_page(document))
        {
            window.agent_group.set(self.page_group(page));
        }
    }

    /// The browsing context group `window`'s agent cluster is of (0: its
    /// document was never a page's).
    pub(crate) fn window_agent_group(&self, window: Gc<'gc, Window>) -> u64 {
        window.agent_group.get()
    }

    /// Whether a focus from script shows a ring (until the mouse gives
    /// one).
    pub fn focus_visible(&self, window: Gc<'gc, Window>) -> bool {
        window.focus_visible.get()
    }

    pub fn set_focus_visible(&self, window: Gc<'gc, Window>, visible: bool) {
        window.focus_visible.set(visible);
    }

    /// `at` in milliseconds since `context`'s time origin.
    pub fn time_at(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        at: std::time::Instant,
    ) -> f64 {
        let since = at.saturating_duration_since(self.origin);
        since.as_secs_f64() * 1000.0 - context.time_origin.get()
    }

    /// `clearTimeout`, `clearInterval`: `context`'s timer `id` removed, if it
    /// has one.
    pub fn remove_timer(&self, context: Gc<'gc, crate::ExecutionContext>, id: i32) {
        let Some(timers) = context.timers.get(self.gc) else {
            return;
        };
        let found = (0..timers.len()).find(|&index| {
            timers
                .get(self.gc, index)
                .is_some_and(|timer| timer.id.get() == id)
        });
        if let Some(index) = found {
            timers.remove(self.gc, index);
        }
    }

    /// When `context`'s next timer is due, in milliseconds since its time
    /// origin; none with no timer.
    pub fn next_due(&self, context: Gc<'gc, crate::ExecutionContext>) -> Option<f64> {
        // The UA's own timers too (`add_native_timer`), and the idle
        // callbacks' timeouts (`idle`), which run as timers do.
        let native = context.native_timers.get(self.gc).and_then(|timers| {
            (0..timers.len())
                .filter_map(|index| timers.get(self.gc, index))
                .map(|timer| timer.due.get())
                .reduce(f64::min)
        });
        [
            self.next_script_timer_due(context),
            native,
            self.context_window(context)
                .and_then(|window| self.next_idle_timeout(window)),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min)
    }

    /// When `context`'s next script timer (`setTimeout`'s, `setInterval`'s)
    /// is due, in milliseconds since its time origin; none with none.
    pub fn next_script_timer_due(&self, context: Gc<'gc, crate::ExecutionContext>) -> Option<f64> {
        context.timers.get(self.gc).and_then(|timers| {
            (0..timers.len())
                .filter_map(|index| timers.get(self.gc, index))
                .map(|timer| timer.due.get())
                .reduce(f64::min)
        })
    }

    /// `context`'s timer numbered `number`, taken: the one a token of the
    /// host's scheduler stands for, due by its clock; and the nesting level
    /// it runs at. A timeout is taken out; an interval stays, due again an
    /// interval after `now` (milliseconds since its time origin), one level
    /// deeper (HTML's timer task, which initializes it again at its level,
    /// Blink's `DOMTimer::Fired`: past 5, at least 4 ms), numbered anew.
    pub fn take_timer_numbered(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
        now: f64,
    ) -> Option<(Gc<'gc, Timer>, u8)> {
        let (index, timer) = self.find_timer(context, number)?;
        self.take_timer(context, index, timer, now)
    }

    fn take_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        index: usize,
        timer: Gc<'gc, Timer>,
        now: f64,
    ) -> Option<(Gc<'gc, Timer>, u8)> {
        let timers = context.timers.get(self.gc)?;
        let running = timer.nesting.get();
        match timer.interval.get() {
            Some(interval) => {
                let interval = clamp_timeout(interval, running);
                timer.nesting.set(running.saturating_add(1));
                timer.interval.set(Some(interval));
                timer.due.set(now + interval);
                // Set again: a task numbered after those queued meanwhile.
                timer.number.set(self.next_task_number());
                self.wake_for_task(
                    timer.number.get(),
                    Some(context.time_origin.get() + now + interval),
                );
            }
            None => {
                timers.remove(self.gc, index);
            }
        }
        Some((timer, running))
    }

    /// `context`'s timer numbered `number` (an interval's number is its
    /// latest), and where it is.
    pub(crate) fn find_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<(usize, Gc<'gc, Timer>)> {
        let timers = context.timers.get(self.gc)?;
        (0..timers.len())
            .filter_map(|index| Some((index, timers.get(self.gc, index)?)))
            .find(|(_, timer)| timer.number.get() == number)
    }

    /// The same of `context`'s UA timers.
    pub(crate) fn find_native_timer(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<(usize, Gc<'gc, NativeTimer>)> {
        let timers = context.native_timers.get(self.gc)?;
        (0..timers.len())
            .filter_map(|index| Some((index, timers.get(self.gc, index)?)))
            .find(|(_, timer)| timer.number.get() == number)
    }

    /// Whether one of `context`'s script timers is due by `by` (the DOM's
    /// clock), and one of its UA timers (`Cx::has_task_due_by`).
    pub(crate) fn has_timer_due_by(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        by: f64,
    ) -> bool {
        let origin = context.time_origin.get();
        context.timers.get(self.gc).is_some_and(|timers| {
            (0..timers.len())
                .filter_map(|index| timers.get(self.gc, index))
                .any(|timer| origin + timer.due.get() <= by)
        })
    }

    pub(crate) fn has_native_timer_due_by(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        by: f64,
    ) -> bool {
        let origin = context.time_origin.get();
        context.native_timers.get(self.gc).is_some_and(|timers| {
            (0..timers.len())
                .filter_map(|index| timers.get(self.gc, index))
                .any(|timer| origin + timer.due.get() <= by)
        })
    }

    /// Whether one of `context`'s element tasks was queued by `by` (the
    /// DOM's clock).
    pub(crate) fn has_element_task_by(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        by: f64,
    ) -> bool {
        context.element_tasks.get(self.gc).is_some_and(|tasks| {
            (0..tasks.len())
                .filter_map(|index| tasks.get(self.gc, index))
                .any(|task| task.queued.get() <= by)
        })
    }

    /// Where `context`'s element task numbered `number` is.
    pub(crate) fn find_element_task(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        number: u64,
    ) -> Option<usize> {
        let tasks = context.element_tasks.get(self.gc)?;
        (0..tasks.len()).find(|&index| {
            tasks
                .get(self.gc, index)
                .is_some_and(|task| task.number.get() == number)
        })
    }

    /// HTML's "the end"'s window `load`: a task of the DOM manipulation
    /// task source queued in `document`'s window, after the element tasks
    /// queued so far (`ElementTaskKind::WindowLoad`); none without one.
    /// A task for `document`'s parser to parse on in (`ElementTaskKind::
    /// ParseOn`), as it lets other work run: its number, none without a
    /// window.
    pub fn queue_parse_on(&self, document: NodeRef<'gc>) -> Option<u64> {
        let window = self.window_of(document)?;
        Some(self.push_element_task(window, document, crate::names::NONE, PARSE_ON, 0))
    }

    /// A task for the rest of HTML's "the end" of `document`, one no
    /// frame shows (`ElementTaskKind::DocumentEnd`), queued in its
    /// relevant window, the one whose script made it; whether it has one.
    pub fn queue_document_end(&self, document: NodeRef<'gc>) -> bool {
        let Some(window) = self.document_relevant_window(document) else {
            return false;
        };
        self.push_element_task(window, document, crate::names::NONE, DOCUMENT_END, 0);
        true
    }

    pub fn queue_window_load(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        self.ensure_document_data(document).load_queued.set(true);
        self.push_element_task(window, document, crate::names::event::LOAD, WINDOW_LOAD, 0);
    }

    pub fn timer_state(&self, timer: Gc<'gc, Timer>) -> TimerState {
        TimerState {
            id: timer.id.get(),
            due: timer.due.get(),
            nesting: timer.nesting.get(),
            interval: timer.interval.get(),
            number: timer.number.get(),
        }
    }

    /// `timer`'s reference to its callback, and to its arguments' array,
    /// which only the JS engine reads and writes.
    pub fn timer_callback_edge(&self, timer: Gc<'gc, Timer>) -> &'gc JsEdge {
        &timer.into_ref().callback
    }

    pub fn timer_arguments_edge(&self, timer: Gc<'gc, Timer>) -> &'gc JsEdge {
        &timer.into_ref().arguments
    }

    /// The nesting level of the timer whose callback runs in `context` (0
    /// out of one); set as one runs and back after.
    pub fn timer_nesting(&self, context: Gc<'gc, crate::ExecutionContext>) -> u8 {
        context.nesting.get()
    }

    pub fn set_timer_nesting(&self, context: Gc<'gc, crate::ExecutionContext>, nesting: u8) {
        context.nesting.set(nesting);
    }

    /// Whether `context` reports an exception now (HTML's "in error
    /// reporting mode").
    pub fn reporting(&self, context: Gc<'gc, crate::ExecutionContext>) -> bool {
        context.reporting.get()
    }

    pub fn set_reporting(&self, context: Gc<'gc, crate::ExecutionContext>, reporting: bool) {
        context.reporting.set(reporting);
    }

    pub(crate) fn window_wrapper_edge(&self, window: Gc<'gc, Window>) -> &'gc JsEdge {
        &window.into_ref().wrapper
    }

    pub(crate) fn location_wrapper_edge(&self, location: Gc<'gc, Location>) -> &'gc JsEdge {
        &location.into_ref().wrapper
    }
}

/// A timer's timeout, made by a timer of nesting level `running` (0 out
/// of one): not negative, nor NaN; at least 4 ms past a level of 5.
fn clamp_timeout(timeout: f64, running: u8) -> f64 {
    let timeout = if timeout > 0.0 { timeout } else { 0.0 };
    if running > 5 {
        timeout.max(4.0)
    } else {
        timeout
    }
}

/// How deep `document.write()` calls nest before they write nothing
/// (Blink's and WebKit's `kCMaxWriteRecursionDepth`; Gecko's is 20).
pub const MAX_WRITE_DEPTH: u32 = 21;

/// A document's data with nothing in it yet.
pub(crate) fn new_document_data<'gc>() -> DocumentDataInit<'gc> {
    DocumentDataInit {
        template_document: None,
        rare: None,
        window: None,
        relevant_window: None,
        url: LocalExternal::new(RefCell::new(crate::DocumentUrl {
            text: DomString::new(""),
            parsed: None,
        })),
        content_type: LocalExternal::new(RefCell::new(DomString::new(""))),
        encoding: LocalExternal::new(Cell::new(encoding_rs::UTF_8)),
        referrer: LocalExternal::new(RefCell::new(Box::from(""))),
        referrer_policy: LocalExternal::new(Cell::new(crate::ReferrerPolicy::Default)),
        permissions_policy: LocalExternal::new(RefCell::new(None)),
        content_security_policies: LocalExternal::new(RefCell::new(Arc::default())),
        prohibits_mixed_security_contexts: Cell::new(false),
        insecure_requests_policy: LocalExternal::new(Cell::new(
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
        )),
        web_font_context_version: Cell::new(1),
        version: Cell::new(0),
        permissions_policy_object: None,
        current_script: None,
        ready_state: Cell::new(ready_state_bits(DocumentReadyState::Complete)),
        frame: None,
        ids: elise::External::new(std::cell::Cell::new(None)),
        hover: None,
        active: None,
        focused: None,
        sequential_focus_starting_point: None,
        implementation: None,
        style_names: None,
        style_recalc_root: None,
        adopted: None,
        sheet_changed_roots: None,
        changed_sheets: None,
        forms: None,
        load_delay: Cell::new(0),
        load_requests: elise::External::new(Cell::new(Vec::new())),
        content_loaded: Cell::new(false),
        load_queued: Cell::new(false),
        load_ended: Cell::new(false),
        frame_navigating: Cell::new(false),
        frame_loads: elise::External::new(RefCell::new(Vec::new())),
        owner_load: Cell::new(0),
        unload_counter: Cell::new(0),
        dismissal_event: Cell::new(None),
        throw_on_dynamic_markup_insertion: Cell::new(0),
        write_depth: Cell::new(0),
        write_too_deep: Cell::new(false),
        ignore_destructive_writes: Cell::new(0),
        active_parser_aborted: Cell::new(false),
        iframe_load_in_progress: Cell::new(false),
        mute_iframe_load: Cell::new(false),
        javascript_urls: elise::External::new(Cell::new(Vec::new())),
        javascript_url_task: Cell::new(false),
        responsive_images: None,
        lazy_load_observer: None,
        autoplay_observer: None,
        auto_sizes_observer: None,
        media_controls_observer: None,
        canvas_fonts: elise::External::new(Cell::new(None)),
        origin: None,
        discarded: Cell::new(false),
        sandbox_flags: Cell::new(0),
        origin_agent_cluster: Cell::new(true),
        scripts_sandboxed: Cell::new(false),
        focused_frame: None,
        focused_frame_kind: Cell::new(crate::frame::FOCUSED_FRAME_LOCAL),
        live_ranges: None,
        node_iterators: None,
        selection: None,
        in_order_scripts: None,
        pending_sheet_owners: None,
        sheets_to_load: None,
        render_blocking_owners: None,
        loaded_styles: None,
        pi_sheets: None,
        failed_loads: elise::External::new(Cell::new(Vec::new())),
        style_sheets: None,
        sheet_texts: elise::External::new(Cell::new(None)),
        loaded_sheets: elise::External::new(Cell::new(None)),
        imported_sheets: elise::External::new(Cell::new(None)),
        media_query_lists: None,
        kept_media_query_lists: None,
        media_environment: elise::External::new(Cell::new(None)),
        animation_time: Cell::new(None),
        animated: None,
        animation_events: elise::External::new(RefCell::new(Vec::new())),
        animation_objects: None,
        kept_animation_objects: None,
        effect_objects: None,
        kept_effect_objects: None,
        timeline: None,
        font_face_set: None,
        detached_animations: elise::External::new(RefCell::new(Vec::new())),
        target_element: None,
        completely_loaded: Cell::new(false),
        initial_about_blank: Cell::new(false),
        loader: Cell::new(None),
        loader_navigation: Cell::new(None),
        reloaded_past_cache: Cell::new(false),
        base_url: LocalExternal::new(RefCell::new(None)),
        about_base_url: LocalExternal::new(RefCell::new(None)),
        refused_base_href: LocalExternal::new(RefCell::new(None)),
        content_language: LocalExternal::new(RefCell::new(None)),
        autofocus_candidates: elise::External::new(Cell::new(Vec::new())),
        autofocus_processed: Cell::new(false),
        pointer_capture: None,
        stop_generation: Cell::new(0),
        top_layer: None,
        top_layer_version: Cell::new(0),
        modal_dialog: None,
        auto_popover_list: None,
        popover_hide_depth: Cell::new(0),
        registered_properties: LocalExternal::new(RefCell::new(None)),
        registered_properties_version: Cell::new(0),
        close_watchers: LocalExternal::new(
            RefCell::new(crate::top_layer::CloseWatcherStack::new()),
        ),
        fullscreen_scroll_restore: LocalExternal::new(Cell::new(None)),
        pending_fullscreen_events: LocalExternal::new(RefCell::new(Vec::new())),
        pending_fullscreen_promises: LocalExternal::new(RefCell::new(Vec::new())),
        dom_undo: None,
        dom_composition: None,
    }
}

fn ready_state_bits(state: DocumentReadyState) -> u8 {
    match state {
        DocumentReadyState::Loading => 0,
        DocumentReadyState::Interactive => 1,
        DocumentReadyState::Complete => 2,
    }
}
