//! W3C Reporting API (`ReportingObserver`, `Report`, `ReportBody`,
//! `TestReportBody`) algorithms (Blink's `core/frame/reporting_observer.cc`,
//! `report.cc`, `report_body.cc`).

use dom::{
    DomString, ExecutionContext, GlobalRoot, Report, ReportBody, ReportBodyKind, ReportingObserver,
};
use elise::{Gc, Persistent};
use protocol::reporting::{WireDeliveredReport, WireReportBody};

use crate::ApiCx;
use crate::exception::{ApiError, DomException, ExceptionName};
use crate::interfaces::ReportingObserverOptions;
use crate::typed::{Callback, DictValue, OpFront, ScriptHost};

fn dom_error(name: ExceptionName, message: String) -> ApiError {
    ApiError::Dom(DomException { name, message })
}

/// `new ReportingObserver(callback, options = {})` (W3C Reporting API §4.2).
pub(crate) fn construct_observer<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    callback: Callback<O::Callback>,
    options: &ReportingObserverOptions,
) -> Result<Gc<'gc, ReportingObserver>, ApiError> {
    let context = op.current_context(cx).ok_or_else(|| {
        dom_error(
            ExceptionName::InvalidState,
            "no realm to make the ReportingObserver in".to_owned(),
        )
    })?;
    let types = options
        .types
        .as_ref()
        .map(|list| list.iter().map(|s| DomString::new(s)).collect());
    let observer = cx.create_reporting_observer(context, types, options.buffered);
    op.store_callback(cx, cx.reporting_observer_callback_edge(observer), callback);
    Ok(observer)
}

/// `ReportingObserver.prototype.observe()`.
pub(crate) fn observe<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportingObserver>,
) -> Result<(), ApiError> {
    cx.observe_reports(this);
    Ok(())
}

/// `ReportingObserver.prototype.disconnect()`.
pub(crate) fn disconnect<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportingObserver>,
) -> Result<(), ApiError> {
    cx.disconnect_reporting_observer(this);
    Ok(())
}

/// `ReportingObserver.prototype.takeRecords()`.
pub(crate) fn take_records<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportingObserver>,
) -> Result<Vec<Gc<'gc, Report>>, ApiError> {
    Ok(cx.take_reporting_observer_records(this))
}

/// `Report.prototype.type`.
pub(crate) fn report_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Report>,
) -> Result<DomString, ApiError> {
    Ok(cx.report_type(this))
}

/// `Report.prototype.url`.
pub(crate) fn report_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Report>,
) -> Result<DomString, ApiError> {
    Ok(cx.report_url(this))
}

/// `Report.prototype.body`.
pub(crate) fn report_body<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Report>,
) -> Result<Option<Gc<'gc, ReportBody>>, ApiError> {
    Ok(cx.report_body(this))
}

fn body_dict_members(kind: &ReportBodyKind) -> Vec<(&'static str, DictValue)> {
    match kind {
        ReportBodyKind::Test { message } => {
            vec![("message", DictValue::String(message.to_str().into_owned()))]
        }
    }
}

/// `Report.prototype.toJSON()`.
pub(crate) fn report_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Report>,
) -> Result<Vec<(&'static str, DictValue)>, ApiError> {
    let body = match cx.report_body(this) {
        Some(body) => DictValue::Object(body_dict_members(cx.report_body_kind(body))),
        None => DictValue::Null,
    };
    Ok(vec![
        (
            "type",
            DictValue::String(cx.report_type(this).to_str().into_owned()),
        ),
        (
            "url",
            DictValue::String(cx.report_url(this).to_str().into_owned()),
        ),
        ("body", body),
    ])
}

/// `ReportBody.prototype.toJSON()`.
pub(crate) fn report_body_to_json<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Vec<(&'static str, DictValue)>, ApiError> {
    Ok(body_dict_members(cx.report_body_kind(this)))
}

/// `TestReportBody.prototype.message`.
pub(crate) fn test_report_body_message<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    match cx.report_body_kind(this) {
        ReportBodyKind::Test { message } => Ok(message.clone()),
    }
}

/// Runs the coalesced `ElementTaskKind::ReportingObserver` delivery task on
/// `global`'s execution context (W3C Reporting API §4.3).
pub(crate) fn notify<H: ScriptHost>(host: &mut H, global: &GlobalRoot) {
    let observers: Vec<Persistent<ReportingObserver>> = host.mutate(|cx| {
        let context = cx.global_context(global.get(cx.gc));
        cx.take_active_reporting_observers(context)
            .into_iter()
            .map(|observer| Persistent::new(cx.gc, observer))
            .collect()
    });
    for observer in observers {
        let reports: Vec<Persistent<Report>> = host.mutate(|cx| {
            cx.take_reporting_observer_records(observer.get(cx.gc))
                .into_iter()
                .map(|report| Persistent::new(cx.gc, report))
                .collect()
        });
        if !reports.is_empty() {
            host.call_reporting_callback(&observer, &reports);
        }
    }
}

/// Converts a browser-delivered [`WireDeliveredReport`] into a DOM [`Report`]
/// on `context` (buffering it and queuing notifications for matching
/// `ReportingObserver`s).
pub fn deliver_report_to_context<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    report: &WireDeliveredReport,
) {
    let body_kind = match &report.body {
        WireReportBody::Test { message } => ReportBodyKind::Test {
            message: DomString::new(message.as_str()),
        },
    };
    let _ = cx.queue_report(
        context,
        DomString::new(report.report_type.as_str()),
        DomString::new(report.url.as_str()),
        body_kind,
    );
}
