//! A window's `performance` (Blink's `core/timing/performance.h`): an event
//! target of its own (`EventTargetImpl`'s `performance`), made the first
//! time the window's is read and kept by it; its realm is the window, on
//! whose timeline it is. It keeps its performance entry buffer (the marks,
//! the measures and the document's navigation entry, in the order they
//! came; one GC type for every kind, as Blink's `PerformanceEntry` is a
//! base class), its buffer of `resource` entries, which has a limit
//! (Resource Timing's, with the secondary buffer that has what comes while
//! it is full), the observers registered with it and those with entries to
//! deliver (Performance Timeline's), and its `timing` and `navigation`.
//! The window keeps its document's navigation timing (Navigation
//! Timing's, Blink's `DocumentLoadTiming`): the network's half its host
//! gives it as the document commits, the document's half marked as its
//! events are fired (`mark_navigation`). What they answer is
//! `dom_api`'s.

use std::cell::Cell;
use std::time::Instant;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};
use site::server_timing::Metric;

use crate::{Cx, DomString, EventTargetImpl, ExecutionContext, NodeId, Window, sites};

/// An entry's `entryType`, which its interface goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceEntryType {
    /// `PerformanceMark`.
    Mark,
    /// `PerformanceMeasure`.
    Measure,
    /// `PerformanceNavigationTiming`: a document's own, one in its
    /// window's buffer, whose times are its window's navigation timing's.
    Navigation,
    /// `PerformanceResourceTiming`: a subresource's load, whose times are its
    /// own (`Cx::performance_entry_resource`).
    Resource,
}

impl PerformanceEntryType {
    /// Its `entryType`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mark => "mark",
            Self::Measure => "measure",
            Self::Navigation => "navigation",
            Self::Resource => "resource",
        }
    }

    fn bit(self) -> u8 {
        match self {
            Self::Mark => 1,
            Self::Measure => 2,
            Self::Navigation => 4,
            Self::Resource => 8,
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::Mark,
            2 => Self::Measure,
            8 => Self::Resource,
            _ => Self::Navigation,
        }
    }
}

/// How a document's navigation came about (`PerformanceNavigationTiming.
/// type`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavigationType {
    #[default]
    Navigate,
    Reload,
    BackForward,
}

/// What asked for a resource, as `PerformanceResourceTiming.initiatorType`
/// says it (Fetch's "initiator type", Blink's `FetchInitiatorTypeNames`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResourceInitiator {
    Audio,
    Beacon,
    Body,
    Css,
    Fetch,
    Iframe,
    /// SVG's `<image>`.
    Image,
    Img,
    Input,
    Link,
    /// The document itself: a navigation entry's.
    Navigation,
    /// What has no name of its own (an `EventSource`, SVG's `<use>`).
    #[default]
    Other,
    Script,
    Track,
    Video,
    XmlHttpRequest,
}

impl ResourceInitiator {
    /// Its `initiatorType`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Beacon => "beacon",
            Self::Body => "body",
            Self::Css => "css",
            Self::Fetch => "fetch",
            Self::Iframe => "iframe",
            Self::Image => "image",
            Self::Img => "img",
            Self::Input => "input",
            Self::Link => "link",
            Self::Navigation => "navigation",
            Self::Other => "other",
            Self::Script => "script",
            Self::Track => "track",
            Self::Video => "video",
            Self::XmlHttpRequest => "xmlhttprequest",
        }
    }
}

/// How a response came, which its `transferSize` and `deliveryType` say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResourceDelivery {
    /// Not over the network (a file's), or not told: it is another origin's
    /// that didn't allow it, or the load failed.
    #[default]
    Unknown,
    Network,
    /// From the HTTP cache, no server asked.
    Cache,
    /// From the HTTP cache, once its server said it still holds.
    ValidatedCache,
}

/// What the network did to load a resource, or a document (Blink's
/// `mojom::ResourceTimingInfo`): times in milliseconds since its window's
/// time origin, none for what didn't happen (no redirect, no connection
/// opened) or isn't told (another origin's that didn't allow it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResourceTiming {
    pub initiator: ResourceInitiator,
    /// Whether nothing was rendered until it came.
    pub render_blocking: bool,
    pub redirect_start: Option<f64>,
    pub redirect_end: Option<f64>,
    pub fetch_start: Option<f64>,
    pub domain_lookup_start: Option<f64>,
    pub domain_lookup_end: Option<f64>,
    pub connect_start: Option<f64>,
    pub connect_end: Option<f64>,
    pub secure_connection_start: Option<f64>,
    pub request_start: Option<f64>,
    pub response_start: Option<f64>,
    pub response_end: Option<f64>,
    /// `http/1.1`, `h2`...; empty for none.
    pub next_hop_protocol: String,
    pub delivery: ResourceDelivery,
    /// The body's bytes, before and after `Content-Encoding` was undone.
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
    pub response_status: u32,
    pub content_type: String,
    pub content_encoding: String,
    /// What its server said of where it spent its time (`Server-Timing`).
    pub server_timing: Vec<Metric>,
}

impl ResourceTiming {
    /// It with its times since `origin`, which they are on the clock of.
    pub fn since(mut self, origin: f64) -> Self {
        for time in [
            &mut self.redirect_start,
            &mut self.redirect_end,
            &mut self.fetch_start,
            &mut self.domain_lookup_start,
            &mut self.domain_lookup_end,
            &mut self.connect_start,
            &mut self.connect_end,
            &mut self.secure_connection_start,
            &mut self.request_start,
            &mut self.response_start,
            &mut self.response_end,
        ] {
            *time = time.map(|time| time - origin);
        }
        self
    }
}

/// The document that an `<iframe>` asked its frame to load, till its own
/// document's `performance` tells of it (`Cx::set_frame_load`; Blink's
/// `HTMLFrameOwnerElement::fallback_timing_info_`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameLoad {
    /// Its host's number for the navigation, by which the browser tells how it
    /// went; none for one that only looks like another document's (one to a
    /// fragment of the document shown).
    pub navigation: Option<u64>,
    /// The URL it asked for, before any redirect.
    pub name: String,
    /// When it asked.
    pub start: Instant,
}

/// A load a document or a worker asked for that is over, for its
/// `performance` to tell of (`dom_api::add_ended_load`).
#[derive(Debug, Clone, PartialEq)]
pub struct EndedLoad {
    /// Who asked; none for a load whose global whoever tells of it knows
    /// (`dom_api::add_ended_load_in`): a worker's own, or its creator's.
    pub document: Option<NodeId>,
    /// The URL it asked for, before any redirect.
    pub name: String,
    /// When it asked.
    pub start: Instant,
    /// Its times in milliseconds since `start`: whoever ends a load has a
    /// clock of its own, and the document's time origin is on another.
    pub timing: ResourceTiming,
}

impl EndedLoad {
    /// Whether `performance` tells of loads of `url` (Fetch's "finalize and
    /// report timing": those of an HTTP(S) scheme).
    pub fn tells_of(url: &str) -> bool {
        ["http:", "https:"].iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        })
    }

    /// The load of `name` for `document`, that `initiator` asked for at
    /// `start`, and that ended at `end` with nothing the page may know of
    /// it.
    pub fn unknown(
        document: impl Into<Option<NodeId>>,
        name: String,
        initiator: ResourceInitiator,
        start: Instant,
        end: Instant,
    ) -> Self {
        let took = end.saturating_duration_since(start);
        Self {
            document: document.into(),
            name,
            start,
            timing: ResourceTiming {
                initiator,
                fetch_start: Some(0.0),
                response_end: Some(took.as_secs_f64() * 1000.0),
                ..ResourceTiming::default()
            },
        }
    }

    /// It, if what the document asked for was found in a cache of the
    /// renderer's, which another document's load had put or was putting
    /// there: with `response`, what a page may know of that load's (none if
    /// it failed). It is told of as one of the HTTP cache's, which Chrome's
    /// documents do get it from.
    #[must_use]
    pub fn found_as(mut self, response: Option<&ResourceTiming>) -> Self {
        let Some(response) = response else {
            return self;
        };
        let (start, end) = (self.timing.fetch_start, self.timing.response_end);
        let mut timing = ResourceTiming {
            initiator: self.timing.initiator,
            render_blocking: self.timing.render_blocking,
            fetch_start: start,
            response_end: end,
            next_hop_protocol: String::new(),
            ..response.clone()
        };
        if response.delivery != ResourceDelivery::Unknown {
            timing.delivery = ResourceDelivery::Cache;
            timing.domain_lookup_start = start;
            timing.domain_lookup_end = start;
            timing.connect_start = start;
            timing.connect_end = start;
            timing.secure_connection_start = start.filter(|_| self.name.starts_with("https:"));
            timing.request_start = start;
            timing.response_start = end;
        }
        self.timing = timing;
        self
    }
}

/// A document's navigation timing (Blink's `DocumentLoadTiming` and the
/// response's): times in milliseconds since its window's time origin,
/// none until they happen. The host gives what came before the document
/// (`resource`, the network's times and the response's sizes and kind); the
/// document's own are marked as they happen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NavigationTiming {
    pub navigation_type: NavigationType,
    /// The redirects followed, when every one was of the document's
    /// origin (0 otherwise, as their times are none).
    pub redirect_count: u32,
    pub resource: ResourceTiming,
    /// The `unload` of the document before it in its frame, if it was of
    /// its origin and no redirect of another came between (HTML's "unload
    /// timing info").
    pub unload_event_start: Option<f64>,
    pub unload_event_end: Option<f64>,
    pub dom_loading: Option<f64>,
    pub dom_interactive: Option<f64>,
    pub dom_content_loaded_event_start: Option<f64>,
    pub dom_content_loaded_event_end: Option<f64>,
    pub dom_complete: Option<f64>,
    pub load_event_start: Option<f64>,
    pub load_event_end: Option<f64>,
    /// `confidence.value`: `high`, or `low`.
    pub confidence_high: bool,
}

/// A moment of a document's own that its navigation timing marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationMilestone {
    DomInteractive,
    DomContentLoadedEventStart,
    DomContentLoadedEventEnd,
    DomComplete,
    LoadEventStart,
    LoadEventEnd,
}

impl NavigationMilestone {
    /// Its name in Navigation Timing (and Chrome's trace).
    pub fn name(self) -> &'static str {
        match self {
            Self::DomInteractive => "domInteractive",
            Self::DomContentLoadedEventStart => "domContentLoadedEventStart",
            Self::DomContentLoadedEventEnd => "domContentLoadedEventEnd",
            Self::DomComplete => "domComplete",
            Self::LoadEventStart => "loadEventStart",
            Self::LoadEventEnd => "loadEventEnd",
        }
    }
}

/// How many `resource` entries a `performance` keeps unless the page asks
/// otherwise (Resource Timing's; Blink's `kDefaultResourceTimingBufferSize`).
const RESOURCE_BUFFER_SIZE: usize = 250;

#[derive(GcObject)]
pub struct PerformanceData {
    /// The execution context whose `performance` it is.
    context: Member<ExecutionContext>,
    /// Its buffer, the oldest first.
    entries: Member<HeapVector<PerformanceEntry>>,
    /// Its `resource` entries, the first loaded first, which the marks and
    /// measures take no room of; and those that came with it full, until
    /// the page has been told (Resource Timing's secondary buffer).
    resources: Member<HeapVector<PerformanceEntry>>,
    excess_resources: Member<HeapVector<PerformanceEntry>>,
    /// How many `resources` has room for.
    resource_limit: Cell<usize>,
    /// Whether the task telling the page they are full is queued, or runs.
    buffer_full_pending: Cell<bool>,
    /// Its entries' `navigationId`.
    navigation_id: Cell<u32>,
    /// How many entries came with it full, kept in the end or not (Blink's
    /// `dropped_entries_count_map_`).
    dropped_resources: Cell<u32>,
    /// The observers registered with it, in the order they first observed;
    /// those with entries to deliver, in the order each got its first
    /// since the last delivery (Blink's `active_observers_`).
    observers: Member<HeapVector<PerformanceObserver>>,
    active: Member<HeapVector<PerformanceObserver>>,
    /// Whether the task delivering its observers' entries is queued.
    task_queued: Cell<bool>,
    /// Its `timing` and `navigation`, once asked for.
    timing: Member<PerformanceTiming>,
    navigation: Member<PerformanceTiming>,
    /// Whether its buffer has its document's navigation entry.
    navigation_entry: Cell<bool>,
}

/// A performance entry. What it says never changes after it is made (a
/// navigation entry's times are its window's navigation timing's).
#[derive(GcObject)]
pub struct PerformanceEntry {
    /// Its relevant global's execution context: that whose `performance`
    /// made it, or the realm's that constructed it.
    context: Member<ExecutionContext>,
    entry_type: Cell<u8>,
    name: LocalExternal<DomString>,
    start_time: Cell<f64>,
    duration: Cell<f64>,
    /// A mark's or a measure's `detail`, serialized (none: `null`), and its
    /// deserialization, the engine's (the same object each time, made at
    /// the first read: `fresh`).
    detail: LocalExternal<Option<crate::StoredSerializedValue>>,
    /// A `resource` entry's times and sizes.
    resource: LocalExternal<Option<Box<ResourceTiming>>>,
    /// Its `serverTiming`, once script has read it.
    server_timing: Member<HeapVector<PerformanceServerTiming>>,
    detail_value: JsEdge,
    fresh: Cell<bool>,
    wrapper: JsEdge,
}

/// One of an entry's `serverTiming`, the same object each time.
#[derive(GcObject)]
pub struct PerformanceServerTiming {
    /// The entry's.
    context: Member<ExecutionContext>,
    metric: LocalExternal<Metric>,
    wrapper: JsEdge,
}

/// `PerformanceObserver.observe()`'s way of asking, which can't change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceObserverMode {
    None,
    /// `entryTypes`.
    Multiple,
    /// `type`.
    Single,
}

#[derive(GcObject)]
pub struct PerformanceObserver {
    context: Member<ExecutionContext>,
    /// Its callback, the engine's to set (`performance_observer_callback_edge`).
    callback: JsEdge,
    mode: Cell<u8>,
    /// The entry types it observes, a bit each.
    types: Cell<u8>,
    /// Whether its next callback has `droppedEntriesCount` (the first after
    /// an `observe()`).
    requires_dropped: Cell<bool>,
    /// Its buffer, as the entries came.
    buffer: Member<HeapVector<PerformanceEntry>>,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct PerformanceObserverEntryList {
    entries: Member<HeapVector<PerformanceEntry>>,
    wrapper: JsEdge,
}

/// Which of the legacy objects a `PerformanceTiming` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceTimingKind {
    /// `performance.timing`.
    Timing,
    /// `performance.navigation`.
    Navigation,
    /// A navigation entry's `confidence`, high or not.
    Confidence(bool),
}

#[derive(GcObject)]
pub struct PerformanceTiming {
    window: Member<Window>,
    kind: Cell<u8>,
    wrapper: JsEdge,
}

impl PerformanceTimingKind {
    fn bits(self) -> u8 {
        match self {
            Self::Timing => 0,
            Self::Navigation => 1,
            Self::Confidence(true) => 2,
            Self::Confidence(false) => 3,
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits {
            0 => Self::Timing,
            1 => Self::Navigation,
            2 => Self::Confidence(true),
            _ => Self::Confidence(false),
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// `window`'s `performance`, the same each time.
    pub fn window_performance(&self, window: Gc<'gc, Window>) -> Gc<'gc, EventTargetImpl> {
        self.context_performance(self.window_context(window))
    }

    /// `context`'s `performance`, the same each time.
    pub fn context_performance(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, EventTargetImpl> {
        if let Some(performance) = context.performance.get(self.gc) {
            return performance;
        }
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            PerformanceDataInit {
                context: Some(context),
                entries: None,
                resources: None,
                excess_resources: None,
                resource_limit: Cell::new(RESOURCE_BUFFER_SIZE),
                buffer_full_pending: Cell::new(false),
                navigation_id: Cell::new(match self.context_window(context) {
                    Some(_) => random_navigation_id(),
                    None => 0,
                }),
                dropped_resources: Cell::new(0),
                observers: None,
                active: None,
                task_queued: Cell::new(false),
                timing: None,
                navigation: None,
                navigation_entry: Cell::new(false),
            },
        );
        target.performance.set(self.gc, Some(data));
        context.performance.set(self.gc, Some(target));
        target
    }

    pub fn is_performance(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.performance.get(self.gc).is_some()
    }

    fn performance_data(&self, performance: Gc<'gc, EventTargetImpl>) -> Gc<'gc, PerformanceData> {
        performance.performance.get(self.gc).expect("a performance")
    }

    /// The execution context whose `performance` `performance` is.
    pub fn performance_context(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> Gc<'gc, ExecutionContext> {
        self.performance_data(performance)
            .context
            .get(self.gc)
            .expect("a performance's execution context")
    }

    /// The window whose `performance` `performance` is, if its execution
    /// context is a window's.
    pub fn performance_window(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, Window>> {
        self.context_window(self.performance_context(performance))
    }

    /// A new entry of `context`'s, in no buffer.
    pub fn create_performance_entry(
        &self,
        context: Gc<'gc, ExecutionContext>,
        entry_type: PerformanceEntryType,
        name: &str,
        start_time: f64,
        duration: f64,
        detail: Option<crate::StoredSerializedValue>,
    ) -> Gc<'gc, PerformanceEntry> {
        self.new_performance_entry(
            context,
            entry_type,
            name,
            (start_time, duration),
            detail,
            None,
        )
    }

    /// A new `resource` entry of `context`'s, in no buffer: of `name` (the
    /// URL asked for), `times` its start and its duration.
    pub fn create_resource_entry(
        &self,
        context: Gc<'gc, ExecutionContext>,
        name: &str,
        times: (f64, f64),
        timing: ResourceTiming,
    ) -> Gc<'gc, PerformanceEntry> {
        self.new_performance_entry(
            context,
            PerformanceEntryType::Resource,
            name,
            times,
            None,
            Some(Box::new(timing)),
        )
    }

    fn new_performance_entry(
        &self,
        context: Gc<'gc, ExecutionContext>,
        entry_type: PerformanceEntryType,
        name: &str,
        (start_time, duration): (f64, f64),
        detail: Option<crate::StoredSerializedValue>,
        resource: Option<Box<ResourceTiming>>,
    ) -> Gc<'gc, PerformanceEntry> {
        self.gc.alloc_in(
            &sites::OTHER,
            PerformanceEntryInit {
                context: Some(context),
                entry_type: Cell::new(entry_type.bit()),
                name: LocalExternal::new(DomString::new(name)),
                start_time: Cell::new(start_time),
                duration: Cell::new(duration),
                detail: LocalExternal::new(detail),
                resource: LocalExternal::new(resource),
                server_timing: None,
                detail_value: (),
                fresh: Cell::new(false),
                wrapper: (),
            },
        )
    }

    pub fn performance_entry_type(&self, entry: Gc<'gc, PerformanceEntry>) -> PerformanceEntryType {
        PerformanceEntryType::from_bits(entry.entry_type.get())
    }

    pub fn performance_entry_name(&self, entry: Gc<'gc, PerformanceEntry>) -> &'gc DomString {
        entry.into_ref().name.get()
    }

    pub fn performance_entry_times(&self, entry: Gc<'gc, PerformanceEntry>) -> (f64, f64) {
        (entry.start_time.get(), entry.duration.get())
    }

    pub fn performance_entry_context(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> Gc<'gc, ExecutionContext> {
        entry
            .context
            .get(self.gc)
            .expect("an entry's execution context")
    }

    /// The window `entry` is of, if its execution context is a window's.
    pub fn performance_entry_window(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> Option<Gc<'gc, Window>> {
        self.context_window(self.performance_entry_context(entry))
    }

    /// A mark's or a measure's `detail` serialized (none: `null`).
    pub fn performance_entry_detail(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> Option<&'gc crate::StoredSerializedValue> {
        entry.into_ref().detail.get().as_ref()
    }

    /// A `resource` entry's times and sizes; none for the others.
    pub fn performance_entry_resource(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> Option<&'gc ResourceTiming> {
        entry.into_ref().resource.get().as_deref()
    }

    /// `entry`'s `navigationId`: that of its document, which is never put
    /// aside and shown again; 0 for a worker's.
    pub fn performance_entry_navigation_id(&self, entry: Gc<'gc, PerformanceEntry>) -> u32 {
        let performance = self.context_performance(self.performance_entry_context(entry));
        self.performance_data(performance).navigation_id.get()
    }

    /// What the server of `entry`'s response measured, a `resource` entry's or
    /// a navigation entry's.
    pub fn performance_entry_server_timing(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> Vec<Gc<'gc, PerformanceServerTiming>> {
        let list = entry.server_timing.get(self.gc).unwrap_or_else(|| {
            let context = self.performance_entry_context(entry);
            let metrics = match self.performance_entry_resource(entry) {
                Some(resource) => resource.server_timing.clone(),
                None => self
                    .context_navigation_timing(context)
                    .map(|timing| timing.resource.server_timing)
                    .unwrap_or_default(),
            };
            let list = HeapVector::new(self.gc, metrics.len().max(1));
            for metric in metrics {
                list.push(
                    self.gc,
                    self.gc.alloc_in(
                        &sites::OTHER,
                        PerformanceServerTimingInit {
                            context: Some(context),
                            metric: LocalExternal::new(metric),
                            wrapper: (),
                        },
                    ),
                );
            }
            entry.server_timing.set(self.gc, Some(list));
            list
        });
        (0..list.len())
            .filter_map(|at| list.get(self.gc, at))
            .collect()
    }

    pub fn server_timing_metric(&self, timing: Gc<'gc, PerformanceServerTiming>) -> &'gc Metric {
        timing.into_ref().metric.get()
    }

    /// The window whose entry's `timing` is, if it is a window's.
    pub fn server_timing_window(
        &self,
        timing: Gc<'gc, PerformanceServerTiming>,
    ) -> Option<Gc<'gc, Window>> {
        self.context_window(timing.context.get(self.gc)?)
    }

    /// The deserialized `detail`'s edge, and whether the engine made it.
    pub fn performance_entry_detail_edge(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> (&'gc JsEdge, bool) {
        (&entry.into_ref().detail_value, entry.fresh.get())
    }

    pub fn set_performance_entry_detail_fresh(&self, entry: Gc<'gc, PerformanceEntry>) {
        entry.fresh.set(true);
    }

    /// `performance`'s buffer, the oldest first; then its `resource` one.
    pub fn performance_entries(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> Vec<Gc<'gc, PerformanceEntry>> {
        let data = self.performance_data(performance);
        [&data.entries, &data.resources]
            .into_iter()
            .filter_map(|list| list.get(self.gc))
            .flat_map(|list| (0..list.len()).filter_map(move |at| list.get(self.gc, at)))
            .collect()
    }

    /// `entry` at the end of `performance`'s buffer.
    pub fn add_performance_entry(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        entry: Gc<'gc, PerformanceEntry>,
    ) {
        let data = self.performance_data(performance);
        self.push_entry(&data.into_ref().entries, entry);
    }

    /// `entry`, a `resource` one, in `performance`'s buffer of them (Resource
    /// Timing's "add a `PerformanceResourceTiming` entry"). With no room, or
    /// the page not told yet that there was none, it waits in the secondary
    /// buffer, and the task telling the page is queued if it isn't.
    pub fn add_resource_entry(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        entry: Gc<'gc, PerformanceEntry>,
    ) {
        let data = self.performance_data(performance);
        let pending = data.buffer_full_pending.get();
        if !pending && self.resource_buffer_room(data) > 0 {
            self.push_entry(&data.into_ref().resources, entry);
            return;
        }
        self.push_entry(&data.into_ref().excess_resources, entry);
        data.dropped_resources
            .set(data.dropped_resources.get().saturating_add(1));
        if !pending {
            data.buffer_full_pending.set(true);
            if let Some(context) = data.context.get(self.gc) {
                let action = crate::window::RESOURCE_TIMING_BUFFER_FULL;
                self.push_target_task(context, performance, action, 0);
            }
        }
    }

    fn push_entry(
        &self,
        list: &Member<HeapVector<PerformanceEntry>>,
        entry: Gc<'gc, PerformanceEntry>,
    ) {
        let entries = list.get(self.gc).unwrap_or_else(|| {
            let entries = HeapVector::new(self.gc, 4);
            list.set(self.gc, Some(entries));
            entries
        });
        entries.push(self.gc, entry);
    }

    /// How many `resource` entries more `data`'s buffer has room for: none
    /// if the page made its limit less than it has.
    fn resource_buffer_room(&self, data: Gc<'gc, PerformanceData>) -> usize {
        let len = data.resources.get(self.gc).map_or(0, |list| list.len());
        data.resource_limit.get().saturating_sub(len)
    }

    /// `setResourceTimingBufferSize()`: what is over it stays.
    pub fn set_resource_buffer_size(&self, performance: Gc<'gc, EventTargetImpl>, size: usize) {
        self.performance_data(performance).resource_limit.set(size);
    }

    /// Whether `performance`'s `resource` buffer has no room.
    pub fn is_resource_buffer_full(&self, performance: Gc<'gc, EventTargetImpl>) -> bool {
        self.resource_buffer_room(self.performance_data(performance)) == 0
    }

    /// How many `resource` entries wait for room in `performance`'s buffer.
    pub fn excess_resource_entries(&self, performance: Gc<'gc, EventTargetImpl>) -> usize {
        let data = self.performance_data(performance);
        data.excess_resources
            .get(self.gc)
            .map_or(0, |list| list.len())
    }

    /// The `resource` entries that wait, the oldest first, in the buffer as
    /// far as there is room (Resource Timing's "copy secondary buffer").
    pub fn copy_excess_resource_entries(&self, performance: Gc<'gc, EventTargetImpl>) {
        let data = self.performance_data(performance);
        let Some(excess) = data.excess_resources.get(self.gc) else {
            return;
        };
        let moved = self.resource_buffer_room(data).min(excess.len());
        let rest = HeapVector::new(self.gc, excess.len().saturating_sub(moved).max(1));
        for at in 0..excess.len() {
            let Some(entry) = excess.get(self.gc, at) else {
                continue;
            };
            if at < moved {
                self.push_entry(&data.into_ref().resources, entry);
            } else {
                rest.push(self.gc, entry);
            }
        }
        data.excess_resources.set(self.gc, Some(rest));
    }

    /// The page has been told that its `resource` buffer was full: what
    /// still waits is dropped, and what comes goes in the buffer again.
    pub fn end_resource_buffer_full(&self, performance: Gc<'gc, EventTargetImpl>) {
        let data = self.performance_data(performance);
        data.excess_resources.set(self.gc, None);
        data.buffer_full_pending.set(false);
    }

    /// How many entries `observer` may have missed in `performance`'s
    /// buffers (`droppedEntriesCount`): only the `resource` one has a limit.
    pub fn dropped_performance_entries(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> u32 {
        if self.performance_observer_observes(observer, PerformanceEntryType::Resource) {
            self.performance_data(performance).dropped_resources.get()
        } else {
            0
        }
    }

    /// `clearResourceTimings()`: what waits for room stays.
    pub fn clear_resource_entries(&self, performance: Gc<'gc, EventTargetImpl>) {
        self.performance_data(performance)
            .resources
            .set(self.gc, None);
    }

    /// The buffer's entries of `entry_type` (named `name`, if given) gone.
    pub fn clear_performance_entries(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        entry_type: PerformanceEntryType,
        name: Option<&str>,
    ) {
        let Some(entries) = self.performance_data(performance).entries.get(self.gc) else {
            return;
        };
        let mut at = 0;
        while let Some(entry) = entries.get(self.gc, at) {
            if self.performance_entry_type(entry) == entry_type
                && name.is_none_or(|name| *self.performance_entry_name(entry).to_str() == *name)
            {
                entries.remove(self.gc, at);
            } else {
                at = at.saturating_add(1);
            }
        }
    }

    /// Whether `performance`'s buffer has its document's navigation entry
    /// yet; it has from now on.
    pub fn set_performance_navigation_entry_made(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> bool {
        self.performance_data(performance)
            .navigation_entry
            .replace(true)
    }

    /// `performance`'s `timing` or `navigation` (the same each time), or a
    /// new `confidence`.
    pub fn performance_timing_of(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        kind: PerformanceTimingKind,
    ) -> Gc<'gc, PerformanceTiming> {
        let data = self.performance_data(performance);
        let window = data
            .context
            .get(self.gc)
            .and_then(|context| self.context_window(context));
        let make = || {
            self.gc.alloc_in(
                &sites::OTHER,
                PerformanceTimingInit {
                    window,
                    kind: Cell::new(kind.bits()),
                    wrapper: (),
                },
            )
        };
        let kept = match kind {
            PerformanceTimingKind::Timing => &data.into_ref().timing,
            PerformanceTimingKind::Navigation => &data.into_ref().navigation,
            PerformanceTimingKind::Confidence(_) => return make(),
        };
        if let Some(timing) = kept.get(self.gc) {
            return timing;
        }
        let timing = make();
        kept.set(self.gc, Some(timing));
        timing
    }

    pub fn performance_timing_kind(
        &self,
        timing: Gc<'gc, PerformanceTiming>,
    ) -> PerformanceTimingKind {
        PerformanceTimingKind::from_bits(timing.kind.get())
    }

    pub fn performance_timing_window(&self, timing: Gc<'gc, PerformanceTiming>) -> Gc<'gc, Window> {
        timing.window.get(self.gc).expect("a timing's window")
    }

    /// `window`'s document's navigation timing is `timing` (its host's, as
    /// the document commits).
    pub fn set_navigation_timing(&self, window: Gc<'gc, Window>, timing: NavigationTiming) {
        window.navigation_timing.set(Some(Box::new(timing)));
    }

    /// `window`'s document's body has all come: its response ended at
    /// `response_end` (since its time origin), `encoded_body_size` bytes
    /// over the network that were `decoded_body_size` once their
    /// `Content-Encoding` was undone (Blink's `DocumentLoader::
    /// BodyLoadingFinished`). Of a cached one's nothing came over the
    /// network, and its host gave its size with its timing. Nothing if its
    /// host gave it no navigation timing.
    pub fn navigation_body_ended(
        &self,
        window: Gc<'gc, Window>,
        response_end: f64,
        encoded_body_size: u64,
        decoded_body_size: u64,
    ) {
        let cell = &*window.into_ref().navigation_timing;
        let Some(mut timing) = cell.take() else {
            return;
        };
        timing.resource.response_end = Some(response_end);
        if !matches!(
            timing.resource.delivery,
            ResourceDelivery::Cache | ResourceDelivery::ValidatedCache
        ) {
            timing.resource.encoded_body_size = encoded_body_size;
        }
        timing.resource.decoded_body_size = decoded_body_size;
        cell.set(Some(timing));
    }

    /// The navigation timing of `context`'s global's document, if it has
    /// one (a window's, its host gave it one).
    pub fn context_navigation_timing(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<NavigationTiming> {
        self.navigation_timing(self.context_window(context)?)
    }

    /// `window`'s document's navigation timing, if its host gave one.
    pub fn navigation_timing(&self, window: Gc<'gc, Window>) -> Option<NavigationTiming> {
        let cell = &*window.into_ref().navigation_timing;
        let timing = cell.take();
        let copy = timing.as_deref().cloned();
        cell.set(timing);
        copy
    }

    /// `window`'s document reached `milestone` now (if its host gave it a
    /// navigation timing; the first time only).
    pub fn mark_navigation(&self, window: Gc<'gc, Window>, milestone: NavigationMilestone) {
        let cell = &*window.into_ref().navigation_timing;
        let Some(mut timing) = cell.take() else {
            return;
        };
        let now = self.now_since(Some(window));
        // In machopo's trace too, a mark named as Chrome's (its first time,
        // which the timing keeps).
        let trace = |name: &'static str| {
            tracing::trace!(target: "blink.user_timing", mark = name, ago_ns = 0i64);
        };
        let field = match milestone {
            NavigationMilestone::DomInteractive => &mut timing.dom_interactive,
            NavigationMilestone::DomContentLoadedEventStart => {
                &mut timing.dom_content_loaded_event_start
            }
            NavigationMilestone::DomContentLoadedEventEnd => {
                &mut timing.dom_content_loaded_event_end
            }
            NavigationMilestone::DomComplete => &mut timing.dom_complete,
            NavigationMilestone::LoadEventStart => &mut timing.load_event_start,
            NavigationMilestone::LoadEventEnd => &mut timing.load_event_end,
        };
        if field.is_none() {
            trace(milestone.name());
        }
        field.get_or_insert(now);
        cell.set(Some(timing));
    }

    /// A new observer of `context`'s.
    pub fn create_performance_observer(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, PerformanceObserver> {
        self.gc.alloc_in(
            &sites::OTHER,
            PerformanceObserverInit {
                context: Some(context),
                callback: (),
                mode: Cell::new(0),
                types: Cell::new(0),
                requires_dropped: Cell::new(false),
                buffer: None,
                wrapper: (),
            },
        )
    }

    pub fn performance_observer_context(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> Gc<'gc, ExecutionContext> {
        observer
            .context
            .get(self.gc)
            .expect("an observer's execution context")
    }

    pub fn performance_observer_callback_edge(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> &'gc JsEdge {
        &observer.into_ref().callback
    }

    pub fn performance_observer_mode(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> PerformanceObserverMode {
        match observer.mode.get() {
            0 => PerformanceObserverMode::None,
            1 => PerformanceObserverMode::Multiple,
            _ => PerformanceObserverMode::Single,
        }
    }

    pub fn set_performance_observer_mode(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
        mode: PerformanceObserverMode,
    ) {
        observer.mode.set(match mode {
            PerformanceObserverMode::None => 0,
            PerformanceObserverMode::Multiple => 1,
            PerformanceObserverMode::Single => 2,
        });
    }

    /// `observer` registered with `performance` (if it isn't), observing
    /// `types` too (in `Multiple` mode, only them); its next callback has
    /// `droppedEntriesCount`.
    pub fn observe_performance(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        observer: Gc<'gc, PerformanceObserver>,
        types: &[PerformanceEntryType],
    ) {
        let bits = types
            .iter()
            .fold(0, |bits, entry_type| bits | entry_type.bit());
        if self.performance_observer_mode(observer) == PerformanceObserverMode::Multiple {
            observer.types.set(bits);
        } else {
            observer.types.set(observer.types.get() | bits);
        }
        observer.requires_dropped.set(true);
        let data = self.performance_data(performance);
        let observers = match data.observers.get(self.gc) {
            Some(observers) => observers,
            None => {
                let observers = HeapVector::new(self.gc, 1);
                data.observers.set(self.gc, Some(observers));
                observers
            }
        };
        if !contains(self, observers, observer) {
            observers.push(self.gc, observer);
        }
    }

    pub fn performance_observer_observes(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
        entry_type: PerformanceEntryType,
    ) -> bool {
        observer.types.get() & entry_type.bit() != 0
    }

    /// The observers registered with `performance`.
    pub fn performance_observers(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> Vec<Gc<'gc, PerformanceObserver>> {
        let Some(observers) = self.performance_data(performance).observers.get(self.gc) else {
            return Vec::new();
        };
        (0..observers.len())
            .filter_map(|at| observers.get(self.gc, at))
            .collect()
    }

    /// `disconnect()`: `observer` registered no more, its buffer emptied.
    pub fn disconnect_performance_observer(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        observer: Gc<'gc, PerformanceObserver>,
    ) {
        let data = self.performance_data(performance);
        for list in [data.observers.get(self.gc), data.active.get(self.gc)]
            .into_iter()
            .flatten()
        {
            if let Some(at) = (0..list.len()).find(|&at| {
                list.get(self.gc, at)
                    .is_some_and(|other| Gc::ptr_eq(other, observer))
            }) {
                list.remove(self.gc, at);
            }
        }
        if let Some(buffer) = observer.buffer.get(self.gc) {
            buffer.clear(self.gc);
        }
        observer.types.set(0);
    }

    /// `entry` in `observer`'s buffer; `observer` among `performance`'s
    /// active ones if it isn't.
    pub fn queue_performance_observer_entry(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
        observer: Gc<'gc, PerformanceObserver>,
        entry: Gc<'gc, PerformanceEntry>,
    ) {
        let buffer = match observer.buffer.get(self.gc) {
            Some(buffer) => buffer,
            None => {
                let buffer = HeapVector::new(self.gc, 1);
                observer.buffer.set(self.gc, Some(buffer));
                buffer
            }
        };
        buffer.push(self.gc, entry);
        let data = self.performance_data(performance);
        let active = match data.active.get(self.gc) {
            Some(active) => active,
            None => {
                let active = HeapVector::new(self.gc, 1);
                data.active.set(self.gc, Some(active));
                active
            }
        };
        if !contains(self, active, observer) {
            active.push(self.gc, observer);
        }
    }

    /// `observer`'s buffer, taken (`takeRecords()`, a delivery).
    pub fn take_performance_observer_entries(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> Vec<Gc<'gc, PerformanceEntry>> {
        let Some(buffer) = observer.buffer.get(self.gc) else {
            return Vec::new();
        };
        let entries = (0..buffer.len())
            .filter_map(|at| buffer.get(self.gc, at))
            .collect();
        buffer.clear(self.gc);
        entries
    }

    /// Whether `observer`'s callback is to have `droppedEntriesCount`; it
    /// isn't from now on.
    pub fn take_performance_observer_requires_dropped(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> bool {
        observer.requires_dropped.replace(false)
    }

    /// `performance`'s observers with entries to deliver, taken; the task
    /// is no longer queued.
    pub fn take_active_performance_observers(
        &self,
        performance: Gc<'gc, EventTargetImpl>,
    ) -> Vec<Gc<'gc, PerformanceObserver>> {
        let data = self.performance_data(performance);
        data.task_queued.set(false);
        let Some(active) = data.active.get(self.gc) else {
            return Vec::new();
        };
        let observers = (0..active.len())
            .filter_map(|at| active.get(self.gc, at))
            .collect();
        active.clear(self.gc);
        observers
    }

    /// Queues the task delivering `performance`'s observers' entries (a
    /// task of `performance`'s, in its execution context's queue), unless
    /// it is queued.
    pub fn queue_performance_observer_task(&self, performance: Gc<'gc, EventTargetImpl>) {
        let data = self.performance_data(performance);
        if data.task_queued.replace(true) {
            return;
        }
        if let Some(context) = data.context.get(self.gc) {
            self.push_target_task(context, performance, crate::window::PERFORMANCE_TIMELINE, 0);
        }
    }

    /// A new entry list of `entries`.
    pub fn create_performance_observer_entry_list(
        &self,
        entries: &[Gc<'gc, PerformanceEntry>],
    ) -> Gc<'gc, PerformanceObserverEntryList> {
        let list = HeapVector::new(self.gc, entries.len().max(1));
        for &entry in entries {
            list.push(self.gc, entry);
        }
        self.gc.alloc_in(
            &sites::OTHER,
            PerformanceObserverEntryListInit {
                entries: Some(list),
                wrapper: (),
            },
        )
    }

    pub fn performance_observer_entry_list_entries(
        &self,
        list: Gc<'gc, PerformanceObserverEntryList>,
    ) -> Vec<Gc<'gc, PerformanceEntry>> {
        let Some(entries) = list.entries.get(self.gc) else {
            return Vec::new();
        };
        (0..entries.len())
            .filter_map(|at| entries.get(self.gc, at))
            .collect()
    }

    pub(crate) fn performance_entry_wrapper_edge(
        &self,
        entry: Gc<'gc, PerformanceEntry>,
    ) -> &'gc JsEdge {
        &entry.into_ref().wrapper
    }

    pub(crate) fn performance_observer_wrapper_edge(
        &self,
        observer: Gc<'gc, PerformanceObserver>,
    ) -> &'gc JsEdge {
        &observer.into_ref().wrapper
    }

    pub(crate) fn entry_list_wrapper_edge(
        &self,
        list: Gc<'gc, PerformanceObserverEntryList>,
    ) -> &'gc JsEdge {
        &list.into_ref().wrapper
    }

    pub(crate) fn server_timing_wrapper_edge(
        &self,
        timing: Gc<'gc, PerformanceServerTiming>,
    ) -> &'gc JsEdge {
        &timing.into_ref().wrapper
    }

    pub(crate) fn performance_timing_wrapper_edge(
        &self,
        timing: Gc<'gc, PerformanceTiming>,
    ) -> &'gc JsEdge {
        &timing.into_ref().wrapper
    }
}

/// A document's first `navigationId`: from 100 to 10,000 (Performance
/// Timeline's; Blink's `GenerateNavigationId`), so that a page doesn't take it
/// for how many there have been.
fn random_navigation_id() -> u32 {
    let mut bytes = [0; 4];
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    navigation_id(u32::from_le_bytes(bytes))
}

fn navigation_id(random: u32) -> u32 {
    const LEAST: u32 = 100;
    const VALUES: u32 = 9_901;
    LEAST.saturating_add(random % VALUES)
}

fn contains<'gc>(
    cx: &Cx<'_, 'gc>,
    list: Gc<'gc, HeapVector<PerformanceObserver>>,
    observer: Gc<'gc, PerformanceObserver>,
) -> bool {
    (0..list.len()).any(|at| {
        list.get(cx.gc, at)
            .is_some_and(|other| Gc::ptr_eq(other, observer))
    })
}

#[cfg(test)]
mod tests {
    use super::navigation_id;

    #[test]
    fn a_navigations_first_id() {
        assert_eq!([0, 9_900, 9_901].map(navigation_id), [100, 10_000, 100]);
    }
}
