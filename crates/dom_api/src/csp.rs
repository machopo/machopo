//! Content Security Policy's part script sees
//! (https://w3c.github.io/webappsec-csp/#violation-events): a
//! `securitypolicyviolation` event, a `SecurityPolicyViolationEvent`, at
//! the document or the worker's global whose policy refused something, in
//! a task of its own (the DOM's `csp` queues it); and the host told of the
//! policies a document's `<meta>`s gave it.

use dom::names;
use dom::{
    DomString, Event, EventFlags, GlobalRoot, NodeRoot, SecurityPolicyViolationEventValues,
    TargetRoot,
};
use elise::{Gc, Persistent};

use crate::interfaces::SecurityPolicyViolationEventInit;
use crate::typed::{OpFront, ScriptHost};
use crate::{ApiCx, ApiError, dispatch};

/// A queued violation's task, run by `global`: a
/// `securitypolicyviolation` of `values` fired at `document`, the task's
/// element (bubbling to its window), or at a worker's global, whose task
/// has none (trusted, composed, not cancelable; Blink's
/// `ExecutionContextCSPDelegate::DispatchViolationEventInternal`, with no
/// element).
pub(crate) fn run_security_policy_violation<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    document: Option<&NodeRoot>,
    values: SecurityPolicyViolationEventValues,
) {
    let target = match (document, global) {
        (Some(document), _) => TargetRoot::Node(document.clone()),
        (None, GlobalRoot::WorkerGlobal(global)) => TargetRoot::WorkerGlobal(global.clone()),
        // A window's is its document's: never queued without it.
        (None, GlobalRoot::Window(_)) => return,
    };
    let event = host.mutate(|cx| {
        let event = cx.create_event(
            names::event::SECURITYPOLICYVIOLATION,
            EventFlags {
                bubbles: true,
                cancelable: false,
                composed: true,
                trusted: true,
            },
            Some(cx.global_context(global.get(cx.gc))),
        );
        cx.set_security_policy_violation_event_data(event, values);
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &target, &event);
}

/// `new SecurityPolicyViolationEvent(type, eventInitDict)`. A
/// `disposition` that isn't `SecurityPolicyViolationEventDisposition`'s
/// is a `TypeError`.
pub(crate) fn construct_violation_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &SecurityPolicyViolationEventInit,
) -> Result<Gc<'gc, Event>, ApiError> {
    let report_only = match init.disposition.as_str() {
        "enforce" => false,
        "report" => true,
        other => {
            return Err(ApiError::type_error(format!(
                "Failed to construct 'SecurityPolicyViolationEvent': The provided value '{other}' is not a valid enum value of type SecurityPolicyViolationEventDisposition."
            )));
        }
    };
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_security_policy_violation_event_data(
        event,
        SecurityPolicyViolationEventValues {
            document_uri: init.documentURI.clone(),
            referrer: init.referrer.clone(),
            blocked_uri: init.blockedURI.clone(),
            effective_directive: init.effectiveDirective.clone(),
            violated_directive: init.violatedDirective.clone(),
            original_policy: init.originalPolicy.clone(),
            source_file: init.sourceFile.clone(),
            sample: init.sample.clone(),
            report_only,
            status_code: init.statusCode,
            line_number: init.lineNumber,
            column_number: init.columnNumber,
        },
    );
    Ok(event)
}

fn values<'gc>(
    cx: &ApiCx<'_, 'gc>,
    event: Gc<'gc, Event>,
) -> &'gc SecurityPolicyViolationEventValues {
    cx.security_policy_violation_event_data(event)
        .expect("the front end's checks: a SecurityPolicyViolationEvent")
}

macro_rules! string_members {
    ($($name:ident: $field:ident;)*) => {$(
        pub(crate) fn $name<'gc>(
            cx: &ApiCx<'_, 'gc>,
            this: Gc<'gc, Event>,
        ) -> Result<DomString, ApiError> {
            Ok(DomString::new(&values(cx, this).$field))
        }
    )*};
}

string_members! {
    document_uri: document_uri;
    referrer: referrer;
    blocked_uri: blocked_uri;
    effective_directive: effective_directive;
    violated_directive: violated_directive;
    original_policy: original_policy;
    source_file: source_file;
    sample: sample;
}

pub(crate) fn disposition<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomString, ApiError> {
    Ok(DomString::new(if values(cx, this).report_only {
        "report"
    } else {
        "enforce"
    }))
}

pub(crate) fn status_code<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Event>) -> Result<u16, ApiError> {
    Ok(values(cx, this).status_code)
}

pub(crate) fn line_number<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Event>) -> Result<u32, ApiError> {
    Ok(values(cx, this).line_number)
}

pub(crate) fn column_number<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<u32, ApiError> {
    Ok(values(cx, this).column_number)
}
