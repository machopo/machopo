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
        ReportBodyKind::CspViolation(fields) => vec![
            (
                "documentURL",
                DictValue::String(fields.document_url.clone()),
            ),
            ("referrer", DictValue::String(fields.referrer.clone())),
            ("blockedURL", DictValue::String(fields.blocked_url.clone())),
            (
                "effectiveDirective",
                DictValue::String(fields.effective_directive.clone()),
            ),
            (
                "originalPolicy",
                DictValue::String(fields.original_policy.clone()),
            ),
            (
                "sourceFile",
                fields
                    .source_file
                    .as_ref()
                    .map_or(DictValue::Null, |file| DictValue::String(file.clone())),
            ),
            ("sample", DictValue::String(fields.sample.clone())),
            (
                "disposition",
                DictValue::String(
                    match fields.disposition {
                        site::csp::Disposition::Enforce => "enforce",
                        site::csp::Disposition::Report => "report",
                    }
                    .to_owned(),
                ),
            ),
            (
                "statusCode",
                DictValue::Number(f64::from(fields.status_code)),
            ),
            (
                "lineNumber",
                fields
                    .line_number
                    .map_or(DictValue::Null, |line| DictValue::Number(f64::from(line))),
            ),
            (
                "columnNumber",
                fields
                    .column_number
                    .map_or(DictValue::Null, |col| DictValue::Number(f64::from(col))),
            ),
        ],
        ReportBodyKind::Coep(fields) => {
            let mut members = Vec::with_capacity(4);
            members.push((
                "type",
                DictValue::String(fields.report_type.as_str().to_owned()),
            ));
            members.push(("blockedURL", DictValue::String(fields.blocked_url.clone())));
            if let Some(destination) = &fields.destination {
                members.push(("destination", DictValue::String(destination.clone())));
            }
            members.push((
                "disposition",
                DictValue::String(fields.disposition.as_str().to_owned()),
            ));
            members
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
        ReportBodyKind::CspViolation(_) | ReportBodyKind::Coep(_) => {
            Err(ApiError::Type("Illegal invocation".to_owned()))
        }
    }
}

fn csp_fields<'a, 'gc: 'a>(
    cx: &'a ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<&'a site::csp::CspViolationReportFields, ApiError> {
    match cx.report_body_kind(this) {
        ReportBodyKind::CspViolation(fields) => Ok(fields),
        ReportBodyKind::Test { .. } | ReportBodyKind::Coep(_) => {
            Err(ApiError::Type("Illegal invocation".to_owned()))
        }
    }
}

fn coep_fields<'a, 'gc: 'a>(
    cx: &'a ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<&'a site::reporting::CoepReportFields, ApiError> {
    match cx.report_body_kind(this) {
        ReportBodyKind::Coep(fields) => Ok(fields),
        ReportBodyKind::Test { .. } | ReportBodyKind::CspViolation(_) => {
            Err(ApiError::Type("Illegal invocation".to_owned()))
        }
    }
}

/// `CSPViolationReportBody.prototype.documentURL`.
pub(crate) fn csp_document_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&csp_fields(cx, this)?.document_url))
}

/// `CSPViolationReportBody.prototype.referrer`.
pub(crate) fn csp_referrer<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<DomString>, ApiError> {
    Ok(Some(DomString::new(&csp_fields(cx, this)?.referrer)))
}

/// `CSPViolationReportBody.prototype.blockedURL`.
pub(crate) fn csp_blocked_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<DomString>, ApiError> {
    Ok(Some(DomString::new(&csp_fields(cx, this)?.blocked_url)))
}

/// `CSPViolationReportBody.prototype.effectiveDirective`.
pub(crate) fn csp_effective_directive<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&csp_fields(cx, this)?.effective_directive))
}

/// `CSPViolationReportBody.prototype.originalPolicy`.
pub(crate) fn csp_original_policy<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&csp_fields(cx, this)?.original_policy))
}

/// `CSPViolationReportBody.prototype.sourceFile`.
pub(crate) fn csp_source_file<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<DomString>, ApiError> {
    Ok(csp_fields(cx, this)?
        .source_file
        .as_deref()
        .map(DomString::new))
}

/// `CSPViolationReportBody.prototype.sample`.
pub(crate) fn csp_sample<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<DomString>, ApiError> {
    Ok(Some(DomString::new(&csp_fields(cx, this)?.sample)))
}

/// `CSPViolationReportBody.prototype.disposition`.
pub(crate) fn csp_disposition<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(match csp_fields(cx, this)?.disposition {
        site::csp::Disposition::Enforce => "enforce",
        site::csp::Disposition::Report => "report",
    }))
}

/// `CSPViolationReportBody.prototype.statusCode`.
pub(crate) fn csp_status_code<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<u16, ApiError> {
    Ok(csp_fields(cx, this)?.status_code)
}

/// `CSPViolationReportBody.prototype.lineNumber`.
pub(crate) fn csp_line_number<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<u32>, ApiError> {
    Ok(csp_fields(cx, this)?.line_number)
}

/// `CSPViolationReportBody.prototype.columnNumber`.
pub(crate) fn csp_column_number<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<u32>, ApiError> {
    Ok(csp_fields(cx, this)?.column_number)
}

/// `COEPReportBody.prototype.type`.
pub(crate) fn coep_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(coep_fields(cx, this)?.report_type.as_str()))
}

/// `COEPReportBody.prototype.blockedURL`.
pub(crate) fn coep_blocked_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(&coep_fields(cx, this)?.blocked_url))
}

/// `COEPReportBody.prototype.destination`.
pub(crate) fn coep_destination<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<Option<DomString>, ApiError> {
    Ok(coep_fields(cx, this)?
        .destination
        .as_deref()
        .map(DomString::new))
}

/// `COEPReportBody.prototype.disposition`.
pub(crate) fn coep_disposition<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, ReportBody>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(coep_fields(cx, this)?.disposition.as_str()))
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
        WireReportBody::CspViolation(body) => {
            ReportBodyKind::CspViolation(Box::new(body.to_fields()))
        }
        WireReportBody::Coep(body) => ReportBodyKind::Coep(Box::new(body.to_fields())),
    };
    let _ = cx.queue_report(
        context,
        DomString::new(report.report_type.as_str()),
        DomString::new(report.url.as_str()),
        body_kind,
    );
}
