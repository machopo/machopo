//! `Performance` (https://w3c.github.io/hr-time/#sec-performance), its
//! timeline (Performance Timeline's entries and `PerformanceObserver`),
//! User Timing's marks and measures, Resource Timing's
//! `PerformanceResourceTiming` and its buffer, and Navigation Timing's
//! `PerformanceNavigationTiming`, `performance.timing` and
//! `performance.navigation` (Blink's `core/timing`). A window's `performance` is on its timeline: times since its
//! time origin, coarsened (`time_clamper`). Its document's navigation timing is
//! the window's (`dom`'s: its host's, and the document's own marked as
//! its events fire).

use dom::{
    DomString, EventTargetImpl, ExecutionContext, NavigationTiming, NavigationType, NodeRoot,
    PerformanceEntry, PerformanceEntryType, PerformanceObserver, PerformanceObserverEntryList,
    PerformanceObserverMode, PerformanceServerTiming, PerformanceTiming, PerformanceTimingKind,
    ResourceDelivery, ResourceTiming, Window,
};
use elise::{Gc, Persistent};

use crate::interfaces::{PerformanceMarkOptions, PerformanceObserverInit};
use crate::typed::{Callback, JsonMember, MeasureStartParam, OpFront, ScriptHost, StringOrNumber};
use crate::{ApiCx, ApiError, DomException, DomStr, ExceptionName};

/// `performance`: the same object each time, kept by the window, with its
/// document's navigation entry in its buffer from the first time script
/// reaches it.
pub(crate) fn window_performance<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let performance = cx.window_performance(this);
    ensure_navigation_entry(cx, cx.window_context(this), performance);
    Ok(performance)
}

/// A worker's global's `performance` (HR-Time's), the same each time; it
/// has no navigation entry.
pub(crate) fn worker_performance<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.context_performance(cx.worker_global_context(this)))
}

/// HR-Time's "current high resolution time" of `context`: the time since
/// its time origin, coarsened.
pub(crate) fn context_now<'gc>(cx: &ApiCx<'_, 'gc>, context: Gc<'gc, ExecutionContext>) -> f64 {
    crate::time_clamper::coarsen_in(cx, context, cx.now_in(Some(context)))
}

/// `now()`.
pub(crate) fn now<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    Ok(context_now(cx, cx.performance_context(this)))
}

/// `timeOrigin`: the time origin's Unix time, in milliseconds, coarsened.
pub(crate) fn time_origin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    let context = cx.performance_context(this);
    Ok(crate::time_clamper::clamp_time(
        cx.context_unix_time_origin(context),
        cx.context_cross_origin_isolated(context),
    ))
}

// --- Performance Timeline ----------------------------------------------------------

/// The buffer in `startTime` order (a stable sort: entries of the same
/// time in the order they came).
fn entries<'gc>(
    cx: &ApiCx<'_, 'gc>,
    performance: Gc<'gc, EventTargetImpl>,
) -> Vec<Gc<'gc, PerformanceEntry>> {
    let mut entries = cx.performance_entries(performance);
    entries.sort_by(|&a, &b| start_time_of(cx, a).total_cmp(&start_time_of(cx, b)));
    entries
}

fn start_time_of<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, PerformanceEntry>) -> f64 {
    cx.performance_entry_times(entry).0
}

/// `entries` of `entry_type` (none for a type machopo has no entries of),
/// named `name` if given.
fn filter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    mut entries: Vec<Gc<'gc, PerformanceEntry>>,
    name: Option<&str>,
    entry_type: Option<&str>,
) -> Vec<Gc<'gc, PerformanceEntry>> {
    entries.retain(|&entry| {
        name.is_none_or(|name| *cx.performance_entry_name(entry).to_str() == *name)
            && entry_type
                .is_none_or(|entry_type| cx.performance_entry_type(entry).name() == entry_type)
    });
    entries
}

pub(crate) fn get_entries<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(entries(cx, this))
}

pub(crate) fn get_entries_by_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    entry_type: &str,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(filter(cx, entries(cx, this), None, Some(entry_type)))
}

pub(crate) fn get_entries_by_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &str,
    entry_type: Option<&str>,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(filter(cx, entries(cx, this), Some(name), entry_type))
}

pub(crate) fn name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.performance_entry_name(this).clone()))
}

pub(crate) fn entry_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.performance_entry_type(this).name()))
}

pub(crate) fn start_time<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<f64, ApiError> {
    Ok(start_time_of(cx, this))
}

/// `duration`: a navigation entry's grows to its `loadEventEnd`.
pub(crate) fn duration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<f64, ApiError> {
    Ok(match cx.performance_entry_type(this) {
        PerformanceEntryType::Navigation => {
            relative(cx, this, entry_timing(cx, this).load_event_end)
        }
        PerformanceEntryType::Mark
        | PerformanceEntryType::Measure
        | PerformanceEntryType::Resource => cx.performance_entry_times(this).1,
    })
}

pub(crate) fn navigation_id<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<u32, ApiError> {
    Ok(cx.performance_entry_navigation_id(this))
}

/// A mark's or a measure's `detail`: `null`, or its deserialization, the
/// same object each time (`EntryDetail`).
pub(crate) fn detail<'gc>(
    _: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<Gc<'gc, PerformanceEntry>, ApiError> {
    Ok(this)
}

// --- User Timing ----------------------------------------------------------------------

/// The `PerformanceTiming` attributes' names (Navigation Timing Level 1):
/// User Timing takes them as the times they name.
const TIMING_NAMES: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

fn dom_error(name: ExceptionName, message: String) -> ApiError {
    ApiError::Dom(DomException { name, message })
}

/// The `PerformanceMark` constructor's steps, for a mark of `context`'s: a
/// timing name is a `SyntaxError` in a window's (a worker has no
/// `performance.timing`); a given `startTime` (not negative) or now.
fn make_mark<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    name: &str,
    options: &PerformanceMarkOptions,
) -> Result<Gc<'gc, PerformanceEntry>, ApiError> {
    if TIMING_NAMES.contains(&name) && cx.context_worker_global(context).is_none() {
        return Err(dom_error(
            ExceptionName::Syntax,
            format!(
                "'{name}' is part of the PerformanceTiming interface, and cannot be used as a mark name."
            ),
        ));
    }
    let start_time = match options.startTime {
        Some(time) if time < 0.0 => {
            return Err(ApiError::type_error("startTime can't be negative"));
        }
        Some(time) => time,
        None => context_now(cx, context),
    };
    let detail = options.detail.as_ref().map(|detail| detail.0.clone());
    Ok(cx.create_performance_entry(
        context,
        PerformanceEntryType::Mark,
        name,
        start_time,
        0.0,
        detail,
    ))
}

/// `new PerformanceMark(markName, markOptions)`: of the realm making it, in
/// no buffer.
pub(crate) fn construct_mark<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    name: &str,
    options: &PerformanceMarkOptions,
) -> Result<Gc<'gc, PerformanceEntry>, ApiError> {
    let context = op
        .current_context(cx)
        .ok_or_else(|| ApiError::type_error("PerformanceMark needs a realm"))?;
    make_mark(cx, context, name, options)
}

/// `mark(markName, markOptions)`: a new mark, queued in the buffer.
pub(crate) fn mark<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &str,
    options: &PerformanceMarkOptions,
) -> Result<Gc<'gc, PerformanceEntry>, ApiError> {
    let mark = make_mark(cx, cx.performance_context(this), name, options)?;
    queue_entry(cx, this, mark);
    Ok(mark)
}

pub(crate) fn clear_marks<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: Option<&str>,
) -> Result<(), ApiError> {
    cx.clear_performance_entries(this, PerformanceEntryType::Mark, name);
    Ok(())
}

pub(crate) fn clear_measures<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: Option<&str>,
) -> Result<(), ApiError> {
    cx.clear_performance_entries(this, PerformanceEntryType::Measure, name);
    Ok(())
}

/// User Timing's "convert a mark to a timestamp": a time as it is (not
/// negative); a timing name `performance.timing`'s time of it, less
/// `navigationStart` (0, not happened yet, an `InvalidAccessError`), or in
/// a worker's (no `performance.timing`) a `TypeError`, even with a mark of
/// that name; else the latest mark of that name, or a `SyntaxError`.
fn mark_time<'gc>(
    cx: &ApiCx<'_, 'gc>,
    performance: Gc<'gc, EventTargetImpl>,
    mark: &StringOrNumber,
) -> Result<f64, ApiError> {
    let name = match mark {
        StringOrNumber::Number(time) if *time < 0.0 => {
            return Err(ApiError::type_error("a time can't be negative"));
        }
        StringOrNumber::Number(time) => return Ok(*time),
        StringOrNumber::String(name) => name.as_str(),
    };
    let context = cx.performance_context(performance);
    if TIMING_NAMES.contains(&name) && cx.context_worker_global(context).is_some() {
        return Err(ApiError::type_error(format!(
            "'{name}' is a PerformanceTiming attribute's name, a window's alone"
        )));
    }
    if name == "navigationStart" {
        return Ok(0.0);
    }
    if TIMING_NAMES.contains(&name) {
        return match (
            legacy_time(cx, context, name),
            legacy_time(cx, context, "navigationStart"),
        ) {
            #[expect(
                clippy::cast_precision_loss,
                reason = "milliseconds since the epoch: far below 2^53"
            )]
            (time, start) if time > 0 => Ok(time.saturating_sub(start) as f64),
            _ => Err(dom_error(
                ExceptionName::InvalidAccess,
                format!(
                    "'{name}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information."
                ),
            )),
        };
    }
    cx.performance_entries(performance)
        .into_iter()
        .rev()
        .find(|&entry| {
            cx.performance_entry_type(entry) == PerformanceEntryType::Mark
                && *cx.performance_entry_name(entry).to_str() == *name
        })
        .map(|entry| start_time_of(cx, entry))
        .ok_or_else(|| {
            dom_error(
                ExceptionName::Syntax,
                format!("The mark '{name}' does not exist"),
            )
        })
}

/// `measure(measureName, startOrMeasureOptions, endMark)`: User Timing
/// Level 3's steps. Options with any member exclude `endMark`, need a
/// start or an end, and can't have all of start, duration and end; the end
/// is `endMark`, the options' end, their start plus duration, or now; the
/// start the options' start, their end less duration, the mark named, or 0.
pub(crate) fn measure<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &str,
    start_or_options: MeasureStartParam<'_>,
    end_mark: Option<&str>,
) -> Result<Gc<'gc, PerformanceEntry>, ApiError> {
    let (start_mark, options) = match start_or_options {
        MeasureStartParam::Mark(start) => (Some(start), None),
        MeasureStartParam::Options(options) => (None, Some(options)),
        MeasureStartParam::None => (None, None),
    };
    let options = options.filter(|o| {
        o.start.is_some() || o.end.is_some() || o.duration.is_some() || o.detail.is_some()
    });
    if let Some(options) = options {
        if end_mark.is_some() {
            return Err(ApiError::type_error(
                "options and an end mark can't both be given",
            ));
        }
        if options.start.is_none() && options.end.is_none() {
            return Err(ApiError::type_error("the options need a start or an end"));
        }
        if options.start.is_some() && options.duration.is_some() && options.end.is_some() {
            return Err(ApiError::type_error(
                "the options can't have a start, a duration and an end",
            ));
        }
    }
    let duration = match options.and_then(|o| o.duration) {
        Some(duration) if duration < 0.0 => {
            return Err(ApiError::type_error("a duration can't be negative"));
        }
        other => other,
    };
    let context = cx.performance_context(this);
    let end = if let Some(end_mark) = end_mark {
        mark_time(cx, this, &StringOrNumber::String(end_mark.to_owned()))?
    } else if let Some(end) = options.and_then(|o| o.end.as_ref()) {
        mark_time(cx, this, end)?
    } else if let (Some(start), Some(duration)) = (options.and_then(|o| o.start.as_ref()), duration)
    {
        mark_time(cx, this, start)? + duration
    } else {
        context_now(cx, context)
    };
    let start = if let Some(start) = options.and_then(|o| o.start.as_ref()) {
        mark_time(cx, this, start)?
    } else if let (Some(duration), Some(end)) = (duration, options.and_then(|o| o.end.as_ref())) {
        mark_time(cx, this, end)? - duration
    } else if let Some(start) = start_mark {
        mark_time(cx, this, &StringOrNumber::String(start.to_owned()))?
    } else {
        0.0
    };
    let detail = options
        .and_then(|o| o.detail.as_ref())
        .map(|detail| detail.0.clone());
    let measure = cx.create_performance_entry(
        context,
        PerformanceEntryType::Measure,
        name,
        start,
        end - start,
        detail,
    );
    queue_entry(cx, this, measure);
    Ok(measure)
}

// --- PerformanceObserver --------------------------------------------------------------

/// The entry types machopo makes, in `supportedEntryTypes`' order (sorted).
const SUPPORTED: [(&str, PerformanceEntryType); 4] = [
    ("mark", PerformanceEntryType::Mark),
    ("measure", PerformanceEntryType::Measure),
    ("navigation", PerformanceEntryType::Navigation),
    ("resource", PerformanceEntryType::Resource),
];

fn supported(name: &str) -> Option<PerformanceEntryType> {
    SUPPORTED
        .iter()
        .find(|(supported, _)| *supported == name)
        .map(|&(_, entry_type)| entry_type)
}

/// `name`, an entry type machopo doesn't make, in the page's console as
/// Chrome 152 warns of it (`supported`'s `None`).
fn warn_unsupported(cx: &ApiCx<'_, '_>, document: Option<dom::NodeId>, name: &str) {
    cx.warn_console(
        document,
        format!("The entry type '{name}' does not exist or isn't supported."),
    );
}

/// `new PerformanceObserver(callback)`, in the realm making it.
pub(crate) fn construct_observer<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    callback: Callback<O::Callback>,
) -> Result<Gc<'gc, PerformanceObserver>, ApiError> {
    let context = op.current_context(cx).ok_or_else(|| {
        dom_error(
            ExceptionName::InvalidState,
            "no realm to make the PerformanceObserver in".to_owned(),
        )
    })?;
    let observer = cx.create_performance_observer(context);
    op.store_callback(
        cx,
        cx.performance_observer_callback_edge(observer),
        callback,
    );
    Ok(observer)
}

fn observer_performance<'gc>(
    cx: &ApiCx<'_, 'gc>,
    observer: Gc<'gc, PerformanceObserver>,
) -> Gc<'gc, EventTargetImpl> {
    let context = cx.performance_observer_context(observer);
    let performance = cx.context_performance(context);
    ensure_navigation_entry(cx, context, performance);
    performance
}

fn invalid_modification(message: &str) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidModification,
        message: message.to_owned(),
    })
}

/// `observe(options)`: Performance Timeline's steps, with Chrome 152's
/// messages. `entryTypes` replaces the types observed (a `buffered` with
/// it is warned of in the console, and ignored); `type` adds one, and with
/// `buffered` its entries already in the buffer, in `startTime` order. A
/// type machopo doesn't make is warned of and left out; nothing left, nothing
/// observed. An observer asks one way only: the other is an
/// `InvalidModificationError`.
pub(crate) fn observe<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserver>,
    options: &PerformanceObserverInit,
) -> Result<(), ApiError> {
    let mode = cx.performance_observer_mode(this);
    let (types, buffered) = match (&options.entryTypes, &options.r#type) {
        (None, None) => {
            return Err(ApiError::type_error(
                "An observe() call must include either entryTypes or type arguments.",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(ApiError::type_error(
                "An observe() call must not include both entryTypes and type arguments.",
            ));
        }
        (Some(entry_types), None) => {
            if mode == PerformanceObserverMode::Single {
                return Err(invalid_modification(
                    "This PerformanceObserver has performed observe({type:...}, therefore it cannot perform observe({entryTypes:...})",
                ));
            }
            cx.set_performance_observer_mode(this, PerformanceObserverMode::Multiple);
            let document = cx.context_document_id(cx.performance_observer_context(this));
            let mut types = Vec::new();
            for name in entry_types {
                match supported(name) {
                    Some(entry_type) => types.push(entry_type),
                    None => warn_unsupported(cx, document, name),
                }
            }
            if options.buffered == Some(true) {
                cx.warn_console(
                    document,
                    "The PerformanceObserver does not support buffered flag with the entryTypes \
                     argument."
                        .to_owned(),
                );
            }
            (types, false)
        }
        (None, Some(entry_type)) => {
            if mode == PerformanceObserverMode::Multiple {
                return Err(invalid_modification(
                    "This observer has performed observe({entryTypes:...}, therefore it cannot perform observe({type:...})",
                ));
            }
            cx.set_performance_observer_mode(this, PerformanceObserverMode::Single);
            match supported(entry_type) {
                Some(entry_type) => (vec![entry_type], options.buffered == Some(true)),
                None => {
                    let document = cx.context_document_id(cx.performance_observer_context(this));
                    warn_unsupported(cx, document, entry_type);
                    (Vec::new(), false)
                }
            }
        }
    };
    if types.is_empty() {
        return Ok(());
    }
    let performance = observer_performance(cx, this);
    cx.observe_performance(performance, this, &types);
    if buffered {
        let mut buffered = entries(cx, performance);
        buffered.retain(|&entry| types.contains(&cx.performance_entry_type(entry)));
        if !buffered.is_empty() {
            for entry in buffered {
                cx.queue_performance_observer_entry(performance, this, entry);
            }
            cx.queue_performance_observer_task(performance);
        }
    }
    Ok(())
}

/// `disconnect()`.
pub(crate) fn disconnect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserver>,
) -> Result<(), ApiError> {
    let performance = observer_performance(cx, this);
    cx.disconnect_performance_observer(performance, this);
    Ok(())
}

/// `takeRecords()`: the buffer as it came, emptied.
pub(crate) fn take_records<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserver>,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(cx.take_performance_observer_entries(this))
}

/// `supportedEntryTypes`: the types machopo makes, sorted.
pub(crate) fn supported_entry_types<'gc>(_: &ApiCx<'_, 'gc>) -> Result<Vec<DomString>, ApiError> {
    Ok(SUPPORTED
        .iter()
        .map(|&(name, _)| DomString::new(name))
        .collect())
}

/// Performance Timeline's "queue a PerformanceEntry" (a mark's or a
/// measure's: one that goes in the buffer): the observers have it, then
/// the buffer.
fn queue_entry<'gc>(
    cx: &ApiCx<'_, 'gc>,
    performance: Gc<'gc, EventTargetImpl>,
    entry: Gc<'gc, PerformanceEntry>,
) {
    queue_to_observers(cx, performance, entry);
    cx.add_performance_entry(performance, entry);
    trace_entry(cx, performance, entry);
}

/// A mark or a measure queued, in machopo's trace (target `blink.user_timing`,
/// which `shell`'s trace writes as Chrome's has it): at the entry's times,
/// given as how long before now (ns; negative is after), so that whoever
/// writes it needn't share the window's clock. Blink's `UserTiming` writes
/// the trace event as it adds the entry. Nothing is computed unless the
/// trace takes the event.
fn trace_entry<'gc>(
    cx: &ApiCx<'_, 'gc>,
    performance: Gc<'gc, EventTargetImpl>,
    entry: Gc<'gc, PerformanceEntry>,
) {
    if !tracing::enabled!(target: "blink.user_timing", tracing::Level::TRACE) {
        return;
    }
    let now = cx.now_in(Some(cx.performance_context(performance)));
    let ago = |time: f64| base::numerics::saturated_cast::<i64, _>((now - time) * 1e6);
    let (start, duration) = cx.performance_entry_times(entry);
    let name = cx.performance_entry_name(entry).to_str();
    match cx.performance_entry_type(entry) {
        PerformanceEntryType::Mark => {
            tracing::trace!(target: "blink.user_timing", mark = &*name, ago_ns = ago(start));
        }
        PerformanceEntryType::Measure => tracing::trace!(
            target: "blink.user_timing",
            measure = &*name,
            start_ago_ns = ago(start),
            end_ago_ns = ago(start + duration),
        ),
        // Its times are marked as they happen (`Cx::mark_navigation`).
        PerformanceEntryType::Navigation => {}
        // A trace has the requests themselves.
        PerformanceEntryType::Resource => {}
    }
}

/// Each observer registered with `performance` that observes `entry`'s
/// type has it, and the task delivering them is queued if it isn't.
fn queue_to_observers<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    performance: Gc<'gc, EventTargetImpl>,
    entry: Gc<'gc, PerformanceEntry>,
) {
    let entry_type = cx.performance_entry_type(entry);
    let mut observed = false;
    for observer in cx.performance_observers(performance) {
        if cx.performance_observer_observes(observer, entry_type) {
            cx.queue_performance_observer_entry(performance, observer, entry);
            observed = true;
        }
    }
    if observed {
        cx.queue_performance_observer_task(performance);
    }
}

/// The task (`ElementTaskKind::PerformanceTimeline`): each observer with
/// entries to deliver, in the order it got its first (one emptied by
/// `takeRecords()` since is skipped), is called back with them as an entry
/// list in `startTime` order, itself, and the options:
/// `droppedEntriesCount` (of the `resource` entries, the only ones a full
/// buffer keeps out) the first time after an `observe()`. What a callback throws is reported, and the next called.
pub(crate) fn notify<H: ScriptHost>(host: &mut H, performance: &Persistent<EventTargetImpl>) {
    let observers: Vec<Persistent<PerformanceObserver>> = host.mutate(|cx| {
        cx.take_active_performance_observers(performance.get(cx.gc))
            .into_iter()
            .map(|observer| Persistent::new(cx.gc, observer))
            .collect()
    });
    for observer in observers {
        let call = host.mutate(|cx| {
            let observer = observer.get(cx.gc);
            let mut entries = cx.take_performance_observer_entries(observer);
            if entries.is_empty() {
                return None;
            }
            entries.sort_by(|&a, &b| start_time_of(cx, a).total_cmp(&start_time_of(cx, b)));
            let list = cx.create_performance_observer_entry_list(&entries);
            let dropped = cx
                .take_performance_observer_requires_dropped(observer)
                .then(|| cx.dropped_performance_entries(performance.get(cx.gc), observer));
            Some((Persistent::new(cx.gc, list), dropped))
        });
        if let Some((list, dropped)) = call {
            host.call_performance_callback(&observer, &list, dropped);
        }
    }
}

/// `getEntries()` of an entry list.
pub(crate) fn list_entries<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserverEntryList>,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(cx.performance_observer_entry_list_entries(this))
}

pub(crate) fn list_entries_by_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserverEntryList>,
    entry_type: &str,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(filter(
        cx,
        cx.performance_observer_entry_list_entries(this),
        None,
        Some(entry_type),
    ))
}

pub(crate) fn list_entries_by_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceObserverEntryList>,
    name: &str,
    entry_type: Option<&str>,
) -> Result<Vec<Gc<'gc, PerformanceEntry>>, ApiError> {
    Ok(filter(
        cx,
        cx.performance_observer_entry_list_entries(this),
        Some(name),
        entry_type,
    ))
}

// --- Resource Timing -------------------------------------------------------------------

/// A subresource `name` (the URL asked for) of `context`'s that was asked for
/// at `start` is over, as `timing` has it (its times since the context's
/// time origin): a `resource` entry, for its observers and in the buffer
/// (Resource Timing's "mark resource timing"; Blink's
/// `Performance::AddResourceTiming`). Its `performance` is made if script
/// hasn't read it, since it may read of the load later. To be called before
/// whoever asked for the resource hears of its end, whose `load` listener
/// finds the entry.
pub fn add_resource_timing<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    name: &str,
    start: f64,
    timing: ResourceTiming,
) {
    let coarse = |time| crate::time_clamper::coarsen_in(cx, context, time).max(0.0);
    let start_time = coarse(start);
    let duration = timing
        .response_end
        .map_or(0.0, |end| (coarse(end) - start_time).max(0.0));
    let performance = cx.context_performance(context);
    let entry = cx.create_resource_entry(context, name, (start_time, duration), timing);
    queue_to_observers(cx, performance, entry);
    cx.add_resource_entry(performance, entry);
}

/// [`add_resource_timing`] for `load`, in the window of the document that
/// asked for it, which script may still have though its frame is gone (as in
/// Chrome).
pub fn add_ended_load(cx: &dom::Cx<'_, '_>, load: dom::EndedLoad) {
    let document = load.document.and_then(|document| cx.node_by_id(document));
    if let Some(window) = document.and_then(|document| cx.window_of(document)) {
        add_ended_load_in(cx, cx.window_context(window), load);
    }
}

/// [`add_resource_timing`] for `load`, which `context` asked for: a worker's
/// own, or, of a worker's script, whoever's made the worker.
pub fn add_ended_load_in<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    load: dom::EndedLoad,
) {
    let start = cx.time_at(context, load.start);
    add_resource_timing(cx, context, &load.name, start, load.timing.since(-start));
}

pub(crate) fn clear_resource_timings<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    cx.clear_resource_entries(this);
    Ok(())
}

pub(crate) fn set_resource_timing_buffer_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    size: u32,
) -> Result<(), ApiError> {
    cx.set_resource_buffer_size(this, usize::try_from(size).unwrap_or(usize::MAX));
    Ok(())
}

/// The task (`ElementTaskKind::ResourceTimingBufferFull`): Resource Timing's
/// "fire a buffer full event" (Blink's `Performance::
/// FireResourceTimingBufferFull`). The page is told the buffer is full, and
/// may clear it or make it larger, as often as that makes room for some of
/// the entries that wait; what still waits then is dropped. It ends: each
/// turn has fewer waiting than the one before, or is the last.
pub(crate) fn fire_buffer_full<H: ScriptHost>(
    host: &mut H,
    performance: &Persistent<EventTargetImpl>,
) {
    loop {
        let (before, is_full) = host.mutate(|cx| {
            let performance = performance.get(cx.gc);
            (
                cx.excess_resource_entries(performance),
                cx.is_resource_buffer_full(performance),
            )
        });
        if before == 0 {
            break;
        }
        if is_full {
            crate::event_target::fire_event(
                host,
                &dom::TargetRoot::EventTarget(performance.clone()),
                dom::names::event::RESOURCETIMINGBUFFERFULL,
                false,
                false,
            );
        }
        let after = host.mutate(|cx| {
            let performance = performance.get(cx.gc);
            cx.copy_excess_resource_entries(performance);
            cx.excess_resource_entries(performance)
        });
        if after >= before {
            break;
        }
    }
    host.mutate(|cx| cx.end_resource_buffer_full(performance.get(cx.gc)));
}

/// `read` of what the network did for `entry`: a `resource` entry's own, a
/// navigation entry's its document's.
fn read_network<'gc, R>(
    cx: &ApiCx<'_, 'gc>,
    entry: Gc<'gc, PerformanceEntry>,
    read: impl FnOnce(&ResourceTiming) -> R,
) -> R {
    match cx.performance_entry_resource(entry) {
        Some(timing) => read(timing),
        None => read(&entry_timing(cx, entry).resource),
    }
}

// --- Navigation Timing -----------------------------------------------------------------

/// Blink's `PerformanceResourceTiming` counts a response's head as this
/// many bytes, whatever it took, so as not to tell its size.
const HEADER_SIZE: u64 = 300;

/// `confidence.randomizedTriggerRate`: Chrome 152's.
pub const RANDOMIZED_TRIGGER_RATE: f64 = 0.4994798;

/// The navigation entry of the document of `performance`'s execution
/// context's window, made and put in the buffer the first time (when
/// script first reaches `performance`), named its URL, at 0, if its host
/// gave the window a navigation timing (none for a context of no document).
fn ensure_navigation_entry<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    performance: Gc<'gc, EventTargetImpl>,
) {
    if cx.context_navigation_timing(context).is_none()
        || cx.set_performance_navigation_entry_made(performance)
    {
        return;
    }
    let url = cx
        .context_url(context)
        .map(|url| url.to_str().into_owned())
        .unwrap_or_default();
    let entry = cx.create_performance_entry(
        context,
        PerformanceEntryType::Navigation,
        &url,
        0.0,
        0.0,
        None,
    );
    cx.add_performance_entry(performance, entry);
}

/// The document's `load` has ended (Navigation Timing's "queue the
/// navigation timing entry"): its observers get it, in a task, as Chrome
/// gives it them after `loadEventEnd`.
pub(crate) fn load_ended<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    host.mutate(|cx| {
        let Some(window) = cx.window_of(document.get(cx.gc)) else {
            return;
        };
        if cx.navigation_timing(window).is_none() {
            return;
        }
        let performance = cx.window_performance(window);
        ensure_navigation_entry(cx, cx.window_context(window), performance);
        let entry = cx
            .performance_entries(performance)
            .into_iter()
            .find(|&entry| cx.performance_entry_type(entry) == PerformanceEntryType::Navigation);
        if let Some(entry) = entry {
            queue_to_observers(cx, performance, entry);
        }
    });
}

fn entry_timing<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, PerformanceEntry>) -> NavigationTiming {
    cx.context_navigation_timing(cx.performance_entry_context(entry))
        .unwrap_or_default()
}

/// A time on the timeline of `entry`'s document (0 for none), coarsened
/// for its realm.
fn relative<'gc>(cx: &ApiCx<'_, 'gc>, entry: Gc<'gc, PerformanceEntry>, time: Option<f64>) -> f64 {
    let context = cx.performance_entry_context(entry);
    time.map_or(0.0, |time| {
        crate::time_clamper::coarsen_in(cx, context, time).max(0.0)
    })
}

macro_rules! times {
    ($read:expr; $($(#[$meta:meta])* $name:ident => $field:ident;)*) => {$(
        $(#[$meta])*
        pub(crate) fn $name<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, PerformanceEntry>) -> Result<f64, ApiError> {
            Ok(relative(cx, this, $read(cx, this, |timing| timing.$field)))
        }
    )*};
}

times! {
    read_network;
    redirect_start => redirect_start;
    redirect_end => redirect_end;
    fetch_start => fetch_start;
    domain_lookup_start => domain_lookup_start;
    domain_lookup_end => domain_lookup_end;
    connect_start => connect_start;
    connect_end => connect_end;
    secure_connection_start => secure_connection_start;
    request_start => request_start;
    response_start => response_start;
    /// `finalResponseHeadersStart`: the final response's head (machopo has no
    /// interim ones), as `responseStart`.
    final_response_headers_start => response_start;
    response_end => response_end;
}

/// `read` of `entry`'s document's own times, a navigation entry's.
fn read_document<'gc, R>(
    cx: &ApiCx<'_, 'gc>,
    entry: Gc<'gc, PerformanceEntry>,
    read: impl FnOnce(&NavigationTiming) -> R,
) -> R {
    read(&entry_timing(cx, entry))
}

times! {
    read_document;
    unload_event_start => unload_event_start;
    unload_event_end => unload_event_end;
    dom_interactive => dom_interactive;
    dom_content_loaded_event_start => dom_content_loaded_event_start;
    dom_content_loaded_event_end => dom_content_loaded_event_end;
    dom_complete => dom_complete;
    load_event_start => load_event_start;
    load_event_end => load_event_end;
}

/// The attributes that are always 0 in machopo: no service worker, no interim
/// response, no prerendering, no Client Hints restart.
pub(crate) fn zero<'gc>(_: &ApiCx<'_, 'gc>, _: Gc<'gc, PerformanceEntry>) -> Result<f64, ApiError> {
    Ok(0.0)
}

fn string<'gc>(text: impl Into<std::borrow::Cow<'static, str>>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(text))
}

pub(crate) fn initiator_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(match cx.performance_entry_resource(this) {
        Some(timing) => timing.initiator.name(),
        None => dom::ResourceInitiator::Navigation.name(),
    })
}

/// `deliveryType`: `cache` for a response of the HTTP cache's, though its
/// server was asked; machopo prefetches nothing.
pub(crate) fn delivery_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(match read_network(cx, this, |timing| timing.delivery) {
        ResourceDelivery::Cache | ResourceDelivery::ValidatedCache => "cache",
        ResourceDelivery::Network | ResourceDelivery::Unknown => "",
    })
}

/// The attributes that are always the empty string in machopo: the service
/// worker's.
pub(crate) fn empty<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string("")
}

pub(crate) fn next_hop_protocol<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(read_network(cx, this, |timing| {
        timing.next_hop_protocol.clone()
    }))
}

/// `renderBlockingStatus`: a document is never `blocking`.
pub(crate) fn render_blocking_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(if read_network(cx, this, |timing| timing.render_blocking) {
        "blocking"
    } else {
        "non-blocking"
    })
}

pub(crate) fn content_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(read_network(cx, this, |timing| timing.content_type.clone()))
}

pub(crate) fn content_encoding<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(read_network(cx, this, |timing| {
        timing.content_encoding.clone()
    }))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a response's bytes: far below 2^53"
)]
fn bytes(n: u64) -> f64 {
    n as f64
}

/// `transferSize`: the body's encoded bytes and Blink's fixed size of a
/// head, for a response that came over the network; that size alone for one
/// of the cache's that its server said still holds; 0 otherwise.
pub(crate) fn transfer_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<f64, ApiError> {
    Ok(bytes(read_network(cx, this, |timing| {
        match timing.delivery {
            ResourceDelivery::Network => timing.encoded_body_size.saturating_add(HEADER_SIZE),
            ResourceDelivery::ValidatedCache => HEADER_SIZE,
            ResourceDelivery::Cache | ResourceDelivery::Unknown => 0,
        }
    })))
}

pub(crate) fn encoded_body_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<f64, ApiError> {
    Ok(bytes(read_network(cx, this, |timing| {
        timing.encoded_body_size
    })))
}

pub(crate) fn decoded_body_size<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<f64, ApiError> {
    Ok(bytes(read_network(cx, this, |timing| {
        timing.decoded_body_size
    })))
}

pub(crate) fn response_status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<u32, ApiError> {
    Ok(read_network(cx, this, |timing| timing.response_status))
}

pub(crate) fn server_timing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<Vec<Gc<'gc, PerformanceServerTiming>>, ApiError> {
    Ok(cx.performance_entry_server_timing(this))
}

pub(crate) fn metric_name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceServerTiming>,
) -> Result<DomStr<'gc>, ApiError> {
    string(cx.server_timing_metric(this).name.clone())
}

pub(crate) fn metric_duration<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceServerTiming>,
) -> Result<f64, ApiError> {
    Ok(cx.server_timing_metric(this).duration)
}

pub(crate) fn metric_description<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceServerTiming>,
) -> Result<DomStr<'gc>, ApiError> {
    string(cx.server_timing_metric(this).description.clone())
}

pub(crate) fn navigation_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<DomStr<'gc>, ApiError> {
    string(match entry_timing(cx, this).navigation_type {
        NavigationType::Navigate => "navigate",
        NavigationType::Reload => "reload",
        NavigationType::BackForward => "back_forward",
    })
}

pub(crate) fn redirect_count<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<u32, ApiError> {
    Ok(entry_timing(cx, this).redirect_count)
}

/// `notRestoredReasons`: `null` (machopo has no back-forward cache).
pub(crate) fn not_restored_reasons<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, PerformanceEntry>,
) -> Result<(), ApiError> {
    Ok(())
}

/// `confidence`: a new object each time, as in Chrome.
pub(crate) fn confidence<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<Gc<'gc, PerformanceTiming>, ApiError> {
    let high = entry_timing(cx, this).confidence_high;
    let performance = cx.context_performance(cx.performance_entry_context(this));
    Ok(cx.performance_timing_of(performance, PerformanceTimingKind::Confidence(high)))
}

pub(crate) fn randomized_trigger_rate<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, PerformanceTiming>,
) -> Result<f64, ApiError> {
    Ok(RANDOMIZED_TRIGGER_RATE)
}

pub(crate) fn confidence_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<DomStr<'gc>, ApiError> {
    string(match cx.performance_timing_kind(this) {
        PerformanceTimingKind::Confidence(true) => "high",
        _ => "low",
    })
}

// --- `performance.timing` and `performance.navigation` ---------------------------------

pub(crate) fn timing<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, PerformanceTiming>, ApiError> {
    Ok(cx.performance_timing_of(this, PerformanceTimingKind::Timing))
}

pub(crate) fn navigation<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, PerformanceTiming>, ApiError> {
    Ok(cx.performance_timing_of(this, PerformanceTimingKind::Navigation))
}

/// `PerformanceTiming`'s attribute `name` of the document of `context`'s
/// window: whole milliseconds since the Unix epoch, 0 for what hasn't
/// happened or a context of no document (User Timing's marks of those
/// names read them too).
fn legacy_time<'gc>(cx: &ApiCx<'_, 'gc>, context: Gc<'gc, ExecutionContext>, name: &str) -> u64 {
    let timing = cx.context_navigation_timing(context).unwrap_or_default();
    let network = &timing.resource;
    let time = match name {
        "navigationStart" => Some(0.0),
        "redirectStart" => network.redirect_start,
        "redirectEnd" => network.redirect_end,
        "fetchStart" => network.fetch_start,
        "domainLookupStart" => network.domain_lookup_start,
        "domainLookupEnd" => network.domain_lookup_end,
        "connectStart" => network.connect_start,
        "connectEnd" => network.connect_end,
        "secureConnectionStart" => network.secure_connection_start,
        "requestStart" => network.request_start,
        "responseStart" => network.response_start,
        "responseEnd" => network.response_end,
        "domLoading" => timing.dom_loading,
        "domInteractive" => timing.dom_interactive,
        "domContentLoadedEventStart" => timing.dom_content_loaded_event_start,
        "domContentLoadedEventEnd" => timing.dom_content_loaded_event_end,
        "domComplete" => timing.dom_complete,
        "loadEventStart" => timing.load_event_start,
        "loadEventEnd" => timing.load_event_end,
        "unloadEventStart" => timing.unload_event_start,
        "unloadEventEnd" => timing.unload_event_end,
        _ => None,
    };
    time.map_or(0, |time| {
        base::numerics::saturated_cast::<u64, _>(
            (cx.context_unix_time_origin(context) + time).floor(),
        )
    })
}

/// `PerformanceTiming`'s attributes, by name.
pub(crate) fn legacy<'gc, const NAME: u8>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<f64, ApiError> {
    Ok(legacy_attribute(cx, this, TIMING_NAMES[usize::from(NAME)]))
}

fn legacy_attribute<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, PerformanceTiming>, name: &str) -> f64 {
    let context = cx.window_context(cx.performance_timing_window(this));
    #[expect(
        clippy::cast_precision_loss,
        reason = "milliseconds since the epoch: far below 2^53"
    )]
    let time = legacy_time(cx, context, name) as f64;
    time
}

/// `performance.navigation.type`: Navigation Timing Level 1's numbers.
pub(crate) fn legacy_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<u32, ApiError> {
    let timing = cx
        .navigation_timing(cx.performance_timing_window(this))
        .unwrap_or_default();
    Ok(match timing.navigation_type {
        NavigationType::Navigate => 0,
        NavigationType::Reload => 1,
        NavigationType::BackForward => 2,
    })
}

pub(crate) fn legacy_redirect_count<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<u32, ApiError> {
    Ok(cx
        .navigation_timing(cx.performance_timing_window(this))
        .unwrap_or_default()
        .redirect_count)
}

// --- `toJSON()` ------------------------------------------------------------------------

type JsonMembers<'gc> = Vec<(&'static str, JsonMember<'gc>)>;

/// The members named, each what its getter gives.
macro_rules! json_members {
    ($cx:expr, $this:expr; $($name:literal => $get:path,)*) => {
        [$(($name, JsonMember::from($get($cx, $this)?))),*]
    };
}

/// `performance.toJSON()`. As every `toJSON()` of these, its members are in
/// Chrome 159's order, which isn't the interface's.
pub(crate) fn to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<JsonMembers<'gc>, ApiError> {
    let mut members = Vec::from(json_members! { cx, this; "timeOrigin" => time_origin, });
    if cx.performance_window(this).is_some() {
        members.extend(json_members! { cx, this;
            "timing" => timing,
            "navigation" => navigation,
        });
    }
    Ok(members)
}

/// `toJSON()` of an entry of any type: whichever interface's it is called as,
/// all that the entry has (Blink's `PerformanceEntry::BuildJSONValue` is
/// virtual). A mark's and a measure's have no `detail`, as in Chrome.
pub(crate) fn entry_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceEntry>,
) -> Result<JsonMembers<'gc>, ApiError> {
    let mut members = Vec::from(json_members! { cx, this;
        "name" => name,
        "entryType" => entry_type,
        "startTime" => start_time,
        "duration" => duration,
        "navigationId" => navigation_id,
    });
    let entry_type = cx.performance_entry_type(this);
    if matches!(
        entry_type,
        PerformanceEntryType::Mark | PerformanceEntryType::Measure
    ) {
        return Ok(members);
    }
    members.extend(json_members! { cx, this;
        "initiatorType" => initiator_type,
        "deliveryType" => delivery_type,
        "nextHopProtocol" => next_hop_protocol,
        "renderBlockingStatus" => render_blocking_status,
        "contentType" => content_type,
        "contentEncoding" => content_encoding,
        "workerStart" => zero,
        "workerRouterEvaluationStart" => zero,
        "workerCacheLookupStart" => zero,
        "workerMatchedRouterSource" => empty,
        "workerFinalRouterSource" => empty,
        "workerMatchedSourceType" => empty,
        "workerFinalSourceType" => empty,
        "redirectStart" => redirect_start,
        "redirectEnd" => redirect_end,
        "fetchStart" => fetch_start,
        "domainLookupStart" => domain_lookup_start,
        "domainLookupEnd" => domain_lookup_end,
        "connectStart" => connect_start,
        "secureConnectionStart" => secure_connection_start,
        "connectEnd" => connect_end,
        "requestStart" => request_start,
        "responseStart" => response_start,
        "firstInterimResponseStart" => zero,
        "finalResponseHeadersStart" => final_response_headers_start,
        "responseEnd" => response_end,
        "transferSize" => transfer_size,
        "encodedBodySize" => encoded_body_size,
        "decodedBodySize" => decoded_body_size,
        "responseStatus" => response_status,
        "serverTiming" => server_timing,
    });
    if entry_type == PerformanceEntryType::Navigation {
        members.extend(json_members! { cx, this;
            "unloadEventStart" => unload_event_start,
            "unloadEventEnd" => unload_event_end,
            "domInteractive" => dom_interactive,
            "domContentLoadedEventStart" => dom_content_loaded_event_start,
            "domContentLoadedEventEnd" => dom_content_loaded_event_end,
            "domComplete" => dom_complete,
            "loadEventStart" => load_event_start,
            "loadEventEnd" => load_event_end,
            "type" => navigation_type,
            "redirectCount" => redirect_count,
            "activationStart" => zero,
            "criticalCHRestart" => zero,
            "notRestoredReasons" => not_restored_reasons,
            "confidence" => confidence,
        });
    }
    Ok(members)
}

pub(crate) fn metric_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceServerTiming>,
) -> Result<JsonMembers<'gc>, ApiError> {
    Ok(Vec::from(json_members! { cx, this;
        "name" => metric_name,
        "duration" => metric_duration,
        "description" => metric_description,
    }))
}

pub(crate) fn confidence_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<JsonMembers<'gc>, ApiError> {
    Ok(Vec::from(json_members! { cx, this;
        "randomizedTriggerRate" => randomized_trigger_rate,
        "value" => confidence_value,
    }))
}

pub(crate) fn timing_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<JsonMembers<'gc>, ApiError> {
    const NAMES: [&str; TIMING_NAMES.len()] = [
        "connectStart",
        "secureConnectionStart",
        "unloadEventEnd",
        "domainLookupStart",
        "domainLookupEnd",
        "responseStart",
        "connectEnd",
        "responseEnd",
        "requestStart",
        "domLoading",
        "redirectStart",
        "loadEventEnd",
        "domComplete",
        "navigationStart",
        "loadEventStart",
        "domContentLoadedEventEnd",
        "unloadEventStart",
        "redirectEnd",
        "domInteractive",
        "fetchStart",
        "domContentLoadedEventStart",
    ];
    Ok(NAMES
        .into_iter()
        .map(|name| (name, legacy_attribute(cx, this, name).into()))
        .collect())
}

pub(crate) fn navigation_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, PerformanceTiming>,
) -> Result<JsonMembers<'gc>, ApiError> {
    Ok(Vec::from(json_members! { cx, this;
        "type" => legacy_type,
        "redirectCount" => legacy_redirect_count,
    }))
}
