//! W3C Reporting API (`ReportingObserver`, `Report`, `ReportBody`) on
//! `ExecutionContext` (Blink's `core/frame/reporting_context.cc`,
//! `reporting_observer.cc`, `report.cc`, and `report_body.cc`).
//!
//! Shared across `Window`, `DedicatedWorkerGlobalScope`, and
//! `SharedWorkerGlobalScope`. Reports are buffered in a single global-order
//! vector capped at [`MAX_BUFFERED_REPORTS_PER_TYPE`] per report `type`, so
//! `{ buffered: true }` observers see reports in exact cross-type generation
//! order while enforcing per-type capacity limits.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, DomString, ExecutionContext, sites};

/// Maximum buffered reports retained per report `type` per execution context
/// (W3C Reporting API §4 / Blink's `kMaxReportCount`).
pub const MAX_BUFFERED_REPORTS_PER_TYPE: usize = 100;

/// Maximum distinct CSP network-report deduplication keys retained per
/// execution context (Blink's `ContentSecurityPolicy::violation_reports_sent_`,
/// bounded to avoid unbounded growth on violation-heavy pages).
pub const MAX_CSP_DEDUP_KEYS: usize = 512;

/// Deduplication key for outgoing CSP network reports (`report-uri` and
/// `report-to`) within an [`ExecutionContext`].
///
/// Deduplication applies only to network report dispatch; DOM
/// `securitypolicyviolation` events and `ReportingObserver` notifications are
/// never suppressed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CspDedupKey {
    pub document_url: String,
    pub blocked_url: String,
    pub effective_directive: String,
    pub original_policy: String,
    pub report_only: bool,
    pub source_file: Option<String>,
    pub line_number: Option<u32>,
    pub column_number: Option<u32>,
    /// Inline content's: two refused at the same place (none, or the same
    /// line: the parser's column isn't told) are told apart by their text.
    pub sample: String,
}

/// Typed payload of a [`ReportBody`] (extensible for CSP and COEP bodies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportBodyKind {
    /// W3C Reporting API §6 WebDriver `generate_test_report` (`type: "test"`).
    Test { message: DomString },
    /// W3C CSP3 `CSPViolationReportBody` (`type: "csp-violation"`).
    CspViolation(Box<site::csp::CspViolationReportFields>),
    /// HTML COEP violation `COEPReportBody` (`type: "coep"`).
    Coep(Box<site::reporting::CoepReportFields>),
}

/// A report's `body` object (Blink's `ReportBody` and its subtypes).
#[derive(GcObject)]
pub struct ReportBody {
    data: LocalExternal<ReportBodyKind>,
    wrapper: JsEdge,
}

/// One queued or observed report (Blink's `Report`).
#[derive(GcObject)]
pub struct Report {
    report_type: LocalExternal<DomString>,
    url: LocalExternal<DomString>,
    body: Member<ReportBody>,
    wrapper: JsEdge,
}

/// An observer registered on an [`ExecutionContext`]'s [`ReportingContext`]
/// (Blink's `ReportingObserver`).
#[derive(GcObject)]
pub struct ReportingObserver {
    context: Member<ExecutionContext>,
    /// Callback function stored by the script engine.
    callback: JsEdge,
    /// Optional report-type filter captured in the constructor (`None` or
    /// empty matches all report types).
    types: LocalExternal<Option<Vec<DomString>>>,
    /// Whether the next `observe()` call replays matching buffered reports.
    buffered: Cell<bool>,
    /// Reports queued for this observer awaiting delivery or `takeRecords()`.
    queue: Member<HeapVector<Report>>,
    wrapper: JsEdge,
}

/// Per-[`ExecutionContext`] reporting buffer, registered observers, and
/// coalesced delivery state (Blink's `ReportingContext`).
#[derive(GcObject)]
pub struct ReportingContext {
    context: Member<ExecutionContext>,
    /// All buffered reports in exact global generation order, capped at
    /// [`MAX_BUFFERED_REPORTS_PER_TYPE`] per `type`.
    buffer: Member<HeapVector<Report>>,
    /// Currently registered observers (`observe()` adds, `disconnect()`
    /// removes).
    observers: Member<HeapVector<ReportingObserver>>,
    /// Observers with queued reports awaiting the delivery task (kept even if
    /// `disconnect()` runs after a report was already queued).
    active: Member<HeapVector<ReportingObserver>>,
    /// Whether a `REPORTING_OBSERVER` context task is already queued.
    task_queued: Cell<bool>,
    /// Lazily allocated set of CSP violation tuples already sent over the
    /// network from this execution context, capped at [`MAX_CSP_DEDUP_KEYS`].
    csp_sent: LocalExternal<RefCell<Option<HashSet<CspDedupKey>>>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// Lazily allocates and returns `context`'s [`ReportingContext`].
    fn reporting_context(&self, context: Gc<'gc, ExecutionContext>) -> Gc<'gc, ReportingContext> {
        if let Some(existing) = context.reporting_context.get(self.gc) {
            return existing;
        }
        let created = self.gc.alloc_in(
            &sites::OTHER,
            ReportingContextInit {
                context: Some(context),
                buffer: None,
                observers: None,
                active: None,
                task_queued: Cell::new(false),
                csp_sent: LocalExternal::new(RefCell::new(None)),
            },
        );
        context.reporting_context.set(self.gc, Some(created));
        created
    }

    /// Records `key` in `context`'s bounded per-execution-context CSP network
    /// report deduplication set (Blink's `ContentSecurityPolicy::ShouldSendViolationReport`).
    ///
    /// Returns `true` if `key` has not yet been recorded in this context (and
    /// stores it while below [`MAX_CSP_DEDUP_KEYS`]), or `false` if it is a
    /// duplicate that should not be re-sent over the network.
    pub fn record_csp_network_report(
        &self,
        context: Gc<'gc, ExecutionContext>,
        key: CspDedupKey,
    ) -> bool {
        let data = self.reporting_context(context);
        let mut guard = data.csp_sent.borrow_mut();
        let set = guard.get_or_insert_with(HashSet::new);
        if set.contains(&key) {
            return false;
        }
        if set.len() < MAX_CSP_DEDUP_KEYS {
            set.insert(key);
        }
        true
    }

    /// Creates a new [`ReportingObserver`] owned by `context` with constructor
    /// options `types` and `buffered`.
    pub fn create_reporting_observer(
        &self,
        context: Gc<'gc, ExecutionContext>,
        types: Option<Vec<DomString>>,
        buffered: bool,
    ) -> Gc<'gc, ReportingObserver> {
        self.gc.alloc_in(
            &sites::OTHER,
            ReportingObserverInit {
                context: Some(context),
                callback: (),
                types: LocalExternal::new(types),
                buffered: Cell::new(buffered),
                queue: None,
                wrapper: (),
            },
        )
    }

    pub fn reporting_observer_context(
        &self,
        observer: Gc<'gc, ReportingObserver>,
    ) -> Gc<'gc, ExecutionContext> {
        observer
            .context
            .get(self.gc)
            .expect("a reporting observer's execution context")
    }

    pub fn reporting_observer_callback_edge(
        &self,
        observer: Gc<'gc, ReportingObserver>,
    ) -> &'gc JsEdge {
        &observer.into_ref().callback
    }

    /// Whether `observer` observes reports of `report_type` (W3C Reporting API
    /// §4.3: omitted or empty `types` observes all types).
    pub fn reporting_observer_matches(
        &self,
        observer: Gc<'gc, ReportingObserver>,
        report_type: &str,
    ) -> bool {
        match observer.types.as_ref() {
            None => true,
            Some(list) if list.is_empty() => true,
            Some(list) => list
                .iter()
                .any(|entry| entry.to_str().as_ref() == report_type),
        }
    }

    /// Registers `observer` on its execution context and, if its `buffered`
    /// flag is still `true`, clears that flag and queues matching buffered
    /// reports in generation order (W3C Reporting API §4.3 `observe()`).
    pub fn observe_reports(&self, observer: Gc<'gc, ReportingObserver>) {
        let context = self.reporting_observer_context(observer);
        let data = self.reporting_context(context);
        let observers = match data.observers.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 1);
                data.observers.set(self.gc, Some(list));
                list
            }
        };
        if !contains_observer(self, observers, observer) {
            observers.push(self.gc, observer);
        }
        if observer.buffered.replace(false)
            && let Some(buffer) = data.buffer.get(self.gc)
        {
            let mut queued_any = false;
            for idx in 0..buffer.len() {
                if let Some(report) = buffer.get(self.gc, idx)
                    && self
                        .reporting_observer_matches(observer, report.report_type.to_str().as_ref())
                {
                    self.push_observer_report(data, observer, report);
                    queued_any = true;
                }
            }
            if queued_any {
                self.queue_reporting_task(context, data);
            }
        }
    }

    /// Unregisters `observer` from receiving future reports without clearing
    /// reports already queued for delivery (W3C Reporting API §4.3
    /// `disconnect()`).
    pub fn disconnect_reporting_observer(&self, observer: Gc<'gc, ReportingObserver>) {
        let context = self.reporting_observer_context(observer);
        let Some(data) = context.reporting_context.get(self.gc) else {
            return;
        };
        if let Some(observers) = data.observers.get(self.gc)
            && let Some(at) = (0..observers.len()).find(|&idx| {
                observers
                    .get(self.gc, idx)
                    .is_some_and(|other| Gc::ptr_eq(other, observer))
            })
        {
            observers.remove(self.gc, at);
        }
    }

    /// Drains and returns `observer`'s pending report queue (`takeRecords()`
    /// and task delivery).
    pub fn take_reporting_observer_records(
        &self,
        observer: Gc<'gc, ReportingObserver>,
    ) -> Vec<Gc<'gc, Report>> {
        let Some(queue) = observer.queue.get(self.gc) else {
            return Vec::new();
        };
        let reports = (0..queue.len())
            .filter_map(|idx| queue.get(self.gc, idx))
            .collect();
        queue.clear(self.gc);
        reports
    }

    /// Buffers a new report on `context` (enforcing
    /// [`MAX_BUFFERED_REPORTS_PER_TYPE`] per report type while preserving
    /// cross-type generation order) and notifies all matching registered
    /// observers.
    pub fn queue_report(
        &self,
        context: Gc<'gc, ExecutionContext>,
        report_type: DomString,
        url: DomString,
        body_kind: ReportBodyKind,
    ) -> Gc<'gc, Report> {
        let body = self.gc.alloc_in(
            &sites::OTHER,
            ReportBodyInit {
                data: LocalExternal::new(body_kind),
                wrapper: (),
            },
        );
        let report = self.gc.alloc_in(
            &sites::OTHER,
            ReportInit {
                report_type: LocalExternal::new(report_type),
                url: LocalExternal::new(url),
                body: Some(body),
                wrapper: (),
            },
        );
        let data = self.reporting_context(context);
        let buffer = match data.buffer.get(self.gc) {
            Some(buffer) => buffer,
            None => {
                let buffer = HeapVector::new(self.gc, 4);
                data.buffer.set(self.gc, Some(buffer));
                buffer
            }
        };
        let type_str = report.report_type.to_str();
        let mut count_of_type: usize = 0;
        let mut oldest_of_type: Option<usize> = None;
        for idx in 0..buffer.len() {
            if let Some(existing) = buffer.get(self.gc, idx)
                && existing.report_type.to_str().as_ref() == type_str.as_ref()
            {
                if oldest_of_type.is_none() {
                    oldest_of_type = Some(idx);
                }
                count_of_type = count_of_type.saturating_add(1);
            }
        }
        if count_of_type >= MAX_BUFFERED_REPORTS_PER_TYPE
            && let Some(evict) = oldest_of_type
        {
            buffer.remove(self.gc, evict);
        }
        buffer.push(self.gc, report);

        let mut queued_any = false;
        if let Some(observers) = data.observers.get(self.gc) {
            for idx in 0..observers.len() {
                if let Some(observer) = observers.get(self.gc, idx)
                    && self.reporting_observer_matches(observer, type_str.as_ref())
                {
                    self.push_observer_report(data, observer, report);
                    queued_any = true;
                }
            }
        }
        if queued_any {
            self.queue_reporting_task(context, data);
        }
        report
    }

    /// Drains observers queued for delivery on `context` and clears the
    /// coalesced task flag so nested reports schedule a fresh delivery task.
    pub fn take_active_reporting_observers(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Vec<Gc<'gc, ReportingObserver>> {
        let Some(data) = context.reporting_context.get(self.gc) else {
            return Vec::new();
        };
        data.task_queued.set(false);
        let Some(active) = data.active.get(self.gc) else {
            return Vec::new();
        };
        let observers = (0..active.len())
            .filter_map(|idx| active.get(self.gc, idx))
            .collect();
        active.clear(self.gc);
        observers
    }

    pub fn report_type(&self, report: Gc<'gc, Report>) -> DomString {
        report.report_type.clone()
    }

    pub fn report_url(&self, report: Gc<'gc, Report>) -> DomString {
        report.url.clone()
    }

    pub fn report_body(&self, report: Gc<'gc, Report>) -> Option<Gc<'gc, ReportBody>> {
        report.body.get(self.gc)
    }

    pub fn report_body_kind<'a>(&'a self, body: Gc<'gc, ReportBody>) -> &'a ReportBodyKind
    where
        'gc: 'a,
    {
        &body.into_ref().data
    }

    fn push_observer_report(
        &self,
        data: Gc<'gc, ReportingContext>,
        observer: Gc<'gc, ReportingObserver>,
        report: Gc<'gc, Report>,
    ) {
        let queue = match observer.queue.get(self.gc) {
            Some(queue) => queue,
            None => {
                let queue = HeapVector::new(self.gc, 1);
                observer.queue.set(self.gc, Some(queue));
                queue
            }
        };
        queue.push(self.gc, report);
        let active = match data.active.get(self.gc) {
            Some(active) => active,
            None => {
                let active = HeapVector::new(self.gc, 1);
                data.active.set(self.gc, Some(active));
                active
            }
        };
        if !contains_observer(self, active, observer) {
            active.push(self.gc, observer);
        }
    }

    fn queue_reporting_task(
        &self,
        context: Gc<'gc, ExecutionContext>,
        data: Gc<'gc, ReportingContext>,
    ) {
        if data.task_queued.replace(true) {
            return;
        }
        self.push_context_task(context, crate::window::REPORTING_OBSERVER, 0);
    }

    pub(crate) fn reporting_observer_wrapper_edge(
        &self,
        observer: Gc<'gc, ReportingObserver>,
    ) -> &'gc JsEdge {
        &observer.into_ref().wrapper
    }

    pub(crate) fn report_wrapper_edge(&self, report: Gc<'gc, Report>) -> &'gc JsEdge {
        &report.into_ref().wrapper
    }

    pub(crate) fn report_body_wrapper_edge(&self, body: Gc<'gc, ReportBody>) -> &'gc JsEdge {
        &body.into_ref().wrapper
    }
}

fn contains_observer<'gc>(
    cx: &Cx<'_, 'gc>,
    list: Gc<'gc, HeapVector<ReportingObserver>>,
    observer: Gc<'gc, ReportingObserver>,
) -> bool {
    (0..list.len()).any(|idx| {
        list.get(cx.gc, idx)
            .is_some_and(|other| Gc::ptr_eq(other, observer))
    })
}
