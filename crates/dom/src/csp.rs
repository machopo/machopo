//! Content Security Policy as a document or a worker meets it (Blink's
//! `ContentSecurityPolicy`, an execution context's): the policies a
//! document's `<meta>`s give it, whether its policies let a document or a
//! worker's global ask for a URL (`ContentSecurityPolicy::AllowRequest`,
//! which `BaseFetchContext::CanRequest` asks for every request), and what
//! a refusal tells the page: its console, and a `securitypolicyviolation`
//! event at the document or the worker's global.
//!
//! A request is checked as it is made, in the document that makes it,
//! before anything the documents of this DOM share is looked at (the list
//! of available images is one for all of them): an image another document
//! was allowed isn't one this one is. Its redirects the host follows are
//! checked as each comes, by what the DOM kept of a document's request
//! (`Dom::sent_request`), by what a worker's thread kept of a worker's.

use std::cell::RefCell;
use std::sync::Arc;

use elise::{Gc, GcObject, LocalExternal};
use site::csp::{
    CspViolationReportFields, Delivery, Disposition, FetchMetadata, Policy, RequestDestination,
    SelfSource, Violation,
};
use url::Url;

use crate::{
    ConsoleLevel, ConsoleNote, ConsoleSource, CspDedupKey, Cx, Dom, DomString, Event,
    ExecutionContext, Microtasks, NodeId, NodeRef, ReferrerPolicy, ReportBodyKind,
    WorkerGlobalScope, names, sites,
};

/// Whose policies a request is asked of, and where what they refuse is
/// told (CSP3's violation's global object; Blink's `ExecutionContext`,
/// whose `ExecutionContextCSPDelegate` dispatches the event): a document,
/// or a worker's global. Made of an execution context
/// ([`Cx::csp_context`]), it doesn't give its document out, as the
/// execution context doesn't.
#[derive(Clone, Copy)]
pub struct CspContext<'gc>(CspHolder<'gc>);

#[derive(Clone, Copy)]
enum CspHolder<'gc> {
    Document(NodeRef<'gc>),
    Worker(Gc<'gc, WorkerGlobalScope>),
}

impl<'gc> CspContext<'gc> {
    /// `document`'s.
    #[must_use]
    pub fn document(document: NodeRef<'gc>) -> Self {
        Self(CspHolder::Document(document))
    }

    /// The worker's global `global`'s.
    #[must_use]
    pub fn worker(global: Gc<'gc, WorkerGlobalScope>) -> Self {
        Self(CspHolder::Worker(global))
    }
}

/// The policies a document's `<meta>` gave it, for the host to tell the
/// browser, whose policy container for the document has them too
/// (Chromium's `PolicyContainerHost::AddContentSecurityPolicies`): what
/// the document's frames and workers inherit comes from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedContentSecurityPolicies {
    pub document: NodeId,
    /// Each policy's text, as it was parsed (one policy's: no comma).
    pub texts: Vec<String>,
    /// More than the document carries were given: the policy that refuses
    /// everything stands for what was left out.
    pub and_deny_all: bool,
}

/// A pending network CSP violation report (`report-to` or `report-uri`)
/// queued by DOM CSP enforcement for the renderer host to dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCspReport {
    /// Document that generated the violation (for per-document rate limits).
    pub document: Option<NodeId>,
    /// Document loader handle identifying the reporting source and network
    /// factory (`None` for documents without a host loader).
    pub loader: Option<u64>,
    /// URL against which relative `report-uri` targets resolve: the document's
    /// own HTTP(S) URL (never `<base>`, preventing `<base>` hijacking), falling
    /// back to the document base URL for `about:blank` / `about:srcdoc`.
    pub base_url: Option<String>,
    /// Serialized document origin (`"null"` for opaque origins), used as the
    /// `ResourceRequest::initiator` for `report-uri` POST requests.
    pub origin: String,
    /// Document referrer policy applied to `report-uri` POST requests.
    pub referrer_policy: ReferrerPolicy,
    /// Parsed `report-to` endpoint name, if any (takes precedence over
    /// `report_uris` per CSP3 §5.5.2).
    pub report_to: Option<String>,
    /// Effective `report-uri` URI-references (empty when `report_to` is set).
    pub report_uris: Vec<String>,
    /// Structured violation fields used to serialize the report payload.
    pub fields: CspViolationReportFields,
}

/// What the host is yet to take. A `RefCell`: reached through `&Cx` as a
/// `<meta>` connects or a CSP violation is reported, for the length of one
/// push or take.
#[derive(Default)]
pub(crate) struct CspChanges {
    added: RefCell<Vec<AddedContentSecurityPolicies>>,
    reports: RefCell<Vec<PendingCspReport>>,
}

/// A `SecurityPolicyViolationEvent`'s members.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityPolicyViolationEventValues {
    pub document_uri: String,
    pub referrer: String,
    pub blocked_uri: String,
    pub effective_directive: String,
    pub violated_directive: String,
    pub original_policy: String,
    pub source_file: String,
    pub sample: String,
    /// `disposition`: `"report"`, not `"enforce"`.
    pub report_only: bool,
    pub status_code: u16,
    pub line_number: u32,
    pub column_number: u32,
}

/// A `SecurityPolicyViolationEvent`'s data.
#[derive(GcObject)]
pub struct SecurityPolicyViolationEventData {
    values: LocalExternal<SecurityPolicyViolationEventValues>,
}

/// What the DOM kept of a request its host sent (`Dom::sent_request`),
/// for its document's policies to be asked again as a redirect of it
/// comes: whose it is, what for, what it carries, and its URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRequest {
    pub document: NodeId,
    pub destination: RequestDestination,
    pub metadata: FetchMetadata,
    pub url: String,
}

impl crate::Dom {
    /// The request numbered `request_id` the host sent for this DOM, if
    /// it is one a fetch directive governs and is on its way: an image's,
    /// a script's, a `<link>`'s sheet's or a `fetch()`'s (an XHR's, a
    /// beacon's).
    pub fn sent_request(&self, request_id: u64) -> Option<SentRequest> {
        if let Some(image) = self.sent_image(request_id) {
            return Some(SentRequest {
                document: image.document,
                destination: RequestDestination::Image,
                metadata: FetchMetadata::default(),
                url: image.key.url,
            });
        }
        if let Some(script) = self.sent_script(request_id) {
            return Some(SentRequest {
                document: script.document,
                destination: RequestDestination::Script,
                metadata: script.metadata,
                url: script.url,
            });
        }
        if let Some(sheet) = self.sent_sheet(request_id) {
            return Some(SentRequest {
                document: sheet.document,
                destination: RequestDestination::Style,
                metadata: sheet.metadata,
                url: sheet.url,
            });
        }
        let fetch = self.sent_fetch(request_id)?;
        Some(SentRequest {
            document: fetch.document,
            destination: RequestDestination::Empty,
            metadata: FetchMetadata::default(),
            url: fetch.url,
        })
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// `context`'s: its window's document's, or its worker's global's;
    /// none for one of neither.
    pub fn csp_context(&self, context: Gc<'gc, ExecutionContext>) -> Option<CspContext<'gc>> {
        if let Some(global) = self.context_worker_global(context) {
            return Some(CspContext::worker(global));
        }
        self.context_document(context).map(CspContext::document)
    }

    /// `at`'s policies (CSP3's CSP list of the global object): a
    /// document's, which its `<meta>`s add to, or a worker's, which its
    /// script's response gave it.
    fn csp_policies(&self, at: CspContext<'gc>) -> Arc<[Policy]> {
        match at.0 {
            CspHolder::Document(document) => self.document_content_security_policies(document),
            CspHolder::Worker(global) => self.worker_global_content_security_policies(global),
        }
    }

    /// Whether `at`'s policies let it ask for `url`, a `destination`'s
    /// carrying `metadata`. Each policy that refuses it is told to the
    /// console, an enforced one's refusal the request's. A URL that
    /// doesn't parse is let through: its load fails by itself.
    pub fn csp_allows_request(
        &self,
        at: CspContext<'gc>,
        destination: RequestDestination,
        metadata: &FetchMetadata,
        url: &str,
    ) -> bool {
        let policies = self.csp_policies(at);
        // Most documents have none: nothing to parse the URL for.
        if policies.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        self.csp_check(at, &policies, destination, metadata, &url, &url, false)
    }

    /// Whether `document`'s policies let a form of it send its data to
    /// `url`, which goes to no browser's check (a `javascript:` URL's:
    /// Blink's `HTMLFormElement::ScheduleFormSubmission`), each policy
    /// that refuses it told as [`Self::csp_allows_request`] tells. A URL
    /// that doesn't parse is let through: it navigates nowhere anyway.
    pub fn csp_allows_form_action(&self, document: NodeRef<'gc>, url: &str) -> bool {
        let at = CspContext::document(document);
        let policies = self.csp_policies(at);
        if policies.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        let violations = site::csp::violations_of_form_action(&policies, &url);
        let allowed = !violations.iter().any(Violation::blocks);
        self.report_csp_violations(at, violations);
        allowed
    }

    /// Whether `at`'s policies let its request for `asked`, a
    /// `destination`'s carrying `metadata`, follow a redirect to `url`
    /// (CSP3's "should response to request be blocked", which Blink asks
    /// as the redirect comes: `ResourceLoader::WillFollowRedirect`). Told
    /// as [`Self::csp_allows_request`] tells, of `asked`: where the
    /// redirect led isn't the page's to know.
    pub fn csp_allows_redirect(
        &self,
        at: CspContext<'gc>,
        destination: RequestDestination,
        metadata: &FetchMetadata,
        asked: &str,
        url: &str,
    ) -> bool {
        let policies = self.csp_policies(at);
        if policies.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        // What was asked for parsed as it was sent; were it not to, the
        // redirect's own URL stands for it.
        let asked = Url::parse(asked).unwrap_or_else(|_| url.clone());
        self.csp_check(at, &policies, destination, metadata, &url, &asked, true)
    }

    /// `violations` of `at`'s policies, found where no `Cx` was at hand
    /// (as a font's face is matched in layout, or by the browser, which
    /// follows some loads' redirects itself), told as
    /// [`Self::csp_allows_request`] would have told them.
    pub fn report_csp_violations(&self, at: CspContext<'gc>, violations: Vec<Violation>) {
        for violation in violations {
            self.report_csp_violation(at, violation);
        }
    }

    /// Whether [`Self::csp_allows_request`] would let the request be,
    /// with nothing told: for what only chooses how a request is made,
    /// the request itself checked (and told of) where it is made.
    pub fn csp_would_allow_request(
        &self,
        document: NodeRef<'gc>,
        destination: RequestDestination,
        url: &str,
    ) -> bool {
        let policies = self.document_content_security_policies(document);
        if policies.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        !site::csp::violations_of_request(
            &policies,
            destination,
            &FetchMetadata::default(),
            &url,
            &url,
            false,
        )
        .iter()
        .any(Violation::blocks)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "CSP3's request check: each is the request's or its context's"
    )]
    fn csp_check(
        &self,
        at: CspContext<'gc>,
        policies: &[Policy],
        destination: RequestDestination,
        metadata: &FetchMetadata,
        url: &Url,
        before_redirects: &Url,
        redirected: bool,
    ) -> bool {
        let violations = site::csp::violations_of_request(
            policies,
            destination,
            metadata,
            url,
            before_redirects,
            redirected,
        );
        let allowed = !violations.iter().any(Violation::blocks);
        for violation in violations {
            self.report_csp_violation(at, violation);
        }
        allowed
    }

    /// `violation`, of `at`'s policies, told to the page (CSP3's "report
    /// a violation"): to its console, as Chromium words it, an error if it
    /// blocked and a note if its policy only reports; and by a
    /// `securitypolicyviolation` event at the document or the worker's
    /// global, in a task of its own.
    fn report_csp_violation(&self, at: CspContext<'gc>, violation: Violation) {
        let directive = violation.effective_directive.name();
        let origin = match at.0 {
            CspHolder::Document(document) => self.document_origin(document),
            CspHolder::Worker(global) => Some(self.worker_global_origin(global).clone()),
        };
        let mut values = SecurityPolicyViolationEventValues {
            document_uri: String::new(),
            referrer: String::new(),
            blocked_uri: site::csp::strip_blocked_url_for_report(
                &violation.blocked_url,
                violation.effective_directive,
                origin.as_ref(),
            ),
            effective_directive: directive.to_owned(),
            violated_directive: directive.to_owned(),
            original_policy: violation.original_policy,
            // No script runs as a request is made (an element's is made in
            // a microtask, a background's as style is), so there is no
            // place to tell: Blink's is as empty then.
            source_file: String::new(),
            sample: String::new(),
            report_only: violation.disposition == Disposition::Report,
            status_code: 0,
            line_number: 0,
            column_number: 0,
        };
        let level = if values.report_only {
            ConsoleLevel::Info
        } else {
            ConsoleLevel::Error
        };
        let (context, doc_id, loader, base_url, origin, referrer_policy) = match at.0 {
            CspHolder::Document(document) => {
                values.document_uri = self.with_parsed_document_url(document, |url| {
                    url.map(site::csp::strip_url_for_report).unwrap_or_default()
                });
                values.referrer = self.document_referrer(document).to_string();
                // Its response's, as its navigation's timing has it
                // (Blink's document loader's response's); 0 for one with
                // none.
                values.status_code = self
                    .window_of(document)
                    .and_then(|window| self.navigation_timing(window))
                    .and_then(|timing| u16::try_from(timing.response_status).ok())
                    .unwrap_or(0);
                self.add_console_note(ConsoleNote {
                    document: Some(self.node_id(document)),
                    source: ConsoleSource::Security,
                    level,
                    text: violation.message,
                    url: self
                        .document_url(document)
                        .map(|url| url.to_string())
                        .unwrap_or_default(),
                    line: None,
                });
                // A document no window shows has no one to hear of it.
                let Some(window) = self.window_of(document) else {
                    return;
                };
                let context = self.window_context(window);
                self.push_element_task(
                    window,
                    document,
                    names::event::SECURITYPOLICYVIOLATION,
                    crate::window::SECURITY_POLICY_VIOLATION,
                    0,
                );
                let base_url = self
                    .with_parsed_document_url(document, |url| {
                        url.filter(|u| matches!(u.scheme(), "http" | "https"))
                            .map(|u| u.as_str().to_owned())
                    })
                    .or_else(|| {
                        self.document_base_url(document)
                            .map(|u| u.as_str().to_owned())
                    });
                let origin = self
                    .document_origin(document)
                    .map(|o| o.ascii_serialization())
                    .unwrap_or_else(|| "null".to_owned());
                (
                    context,
                    Some(self.node_id(document)),
                    self.document_loader(document).map(|dl| dl.loader),
                    base_url,
                    origin,
                    self.document_referrer_policy(document),
                )
            }
            // Its URL, as a document's is; no referrer, and no status
            // (Blink's `ExecutionContextCSPDelegate` has a document's
            // only).
            CspHolder::Worker(global) => {
                let url = self.worker_global_url(global);
                values.document_uri = site::csp::strip_url_for_report(url);
                self.add_console_note(ConsoleNote {
                    document: None,
                    source: ConsoleSource::Security,
                    level,
                    text: violation.message,
                    url: url.to_string(),
                    line: None,
                });
                let context = self.worker_global_context(global);
                self.push_context_task(context, crate::window::SECURITY_POLICY_VIOLATION, 0);
                let base_url =
                    matches!(url.scheme(), "http" | "https").then(|| url.as_str().to_owned());
                let origin = self.worker_global_origin(global).ascii_serialization();
                (
                    context,
                    None,
                    None,
                    base_url,
                    origin,
                    self.worker_global_referrer_policy(global),
                )
            }
        };
        let fields = CspViolationReportFields {
            document_url: values.document_uri.clone(),
            referrer: values.referrer.clone(),
            blocked_url: values.blocked_uri.clone(),
            effective_directive: values.effective_directive.clone(),
            original_policy: values.original_policy.clone(),
            source_file: (!values.source_file.is_empty()).then(|| values.source_file.clone()),
            sample: values.sample.clone(),
            disposition: violation.disposition,
            status_code: values.status_code,
            line_number: (values.line_number != 0).then_some(values.line_number),
            column_number: (values.column_number != 0).then_some(values.column_number),
        };
        self.queue_csp_violation(context, values);
        // Deliver to ReportingObserver unconditionally (no network dedup).
        let _ = self.queue_report(
            context,
            DomString::new("csp-violation"),
            DomString::new(&fields.document_url),
            ReportBodyKind::CspViolation(Box::new(fields.clone())),
        );
        // Queue network reporting (`report-to` or `report-uri`) if configured
        // and not already sent for this violation tuple in this context.
        if violation.report_to.is_some() || !violation.report_uris.is_empty() {
            let dedup_key = CspDedupKey {
                document_url: fields.document_url.clone(),
                blocked_url: fields.blocked_url.clone(),
                effective_directive: fields.effective_directive.clone(),
                original_policy: fields.original_policy.clone(),
                report_only: fields.disposition == Disposition::Report,
                source_file: fields.source_file.clone(),
                line_number: fields.line_number,
                column_number: fields.column_number,
            };
            if self.record_csp_network_report(context, dedup_key) {
                self.changes
                    .csp
                    .reports
                    .borrow_mut()
                    .push(PendingCspReport {
                        document: doc_id,
                        loader,
                        base_url,
                        origin,
                        referrer_policy,
                        report_to: violation.report_to,
                        report_uris: violation.report_uris,
                        fields,
                    });
            }
        }
    }

    /// `values` queued in `context`, for its task to take.
    fn queue_csp_violation(
        &self,
        context: Gc<'gc, ExecutionContext>,
        values: SecurityPolicyViolationEventValues,
    ) {
        let cell = context.into_ref().csp_violations.get();
        let mut queued = cell.take();
        queued.push(values);
        cell.set(queued);
    }

    /// The first violation queued in `context` (its task runs).
    pub(crate) fn take_csp_violation(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<SecurityPolicyViolationEventValues> {
        let cell = context.into_ref().csp_violations.get();
        let mut queued = cell.take();
        let first = (!queued.is_empty()).then(|| queued.remove(0));
        cell.set(queued);
        first
    }

    /// Makes `event` a `SecurityPolicyViolationEvent` of `values`.
    pub fn set_security_policy_violation_event_data(
        &self,
        event: Gc<'gc, Event>,
        values: SecurityPolicyViolationEventValues,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            SecurityPolicyViolationEventDataInit {
                values: LocalExternal::new(values),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `event`'s members, if it is a `SecurityPolicyViolationEvent`.
    pub fn security_policy_violation_event_data(
        &self,
        event: Gc<'gc, Event>,
    ) -> Option<&'gc SecurityPolicyViolationEventValues> {
        let data = event
            .data
            .get(self.gc)?
            .downcast::<SecurityPolicyViolationEventData>()?;
        Some(data.into_ref().values.get())
    }

    /// What `document`'s policies' `'self'` is, for the ones its `<meta>`s
    /// give it.
    fn document_self_source(&self, document: NodeRef<'gc>) -> SelfSource {
        let origin = self
            .document_origin(document)
            .unwrap_or_else(url::Origin::new_opaque);
        self.with_parsed_document_url(document, |url| match url {
            Some(url) => SelfSource::of_document(url, &origin),
            None => SelfSource::of_origin(&origin),
        })
    }

    /// `meta`, an HTML `<meta>` whose `http-equiv` is a Content Security
    /// Policy's (`report_only`: the report-only header's name), connected,
    /// or its `http-equiv` or `content` changed while it is (HTML's
    /// "content security policy state"; Blink's `HttpEquiv::Process`): its
    /// `content`'s policies are its document's too from now on. Each time,
    /// as a policy is only ever added: a `content` changed adds its new
    /// policies to the ones it gave before.
    pub(crate) fn csp_pragma_connected(&self, meta: NodeRef<'gc>, report_only: bool) {
        // One in a shadow tree isn't in the document's tree.
        if self.containing_shadow_root(meta).is_some() {
            return;
        }
        let document = self.document_of(meta);
        // A document no window shows enforces nothing (one a `DOMParser`
        // made, a `<template>`'s).
        if self.window_of(document).is_none() {
            return;
        }
        let Some(content) = self.attribute_value_by_id(meta, names::CONTENT) else {
            return;
        };
        let content = content.borrow().to_str().into_owned();
        if report_only {
            self.csp_console_error(
                document,
                format!(
                    "The report-only Content Security Policy '{content}' was delivered via a <meta> element, which is disallowed. The policy has been ignored."
                ),
            );
            return;
        }
        // In a `<head>`: script that injects markup into the body doesn't
        // get to set the page's policy.
        let in_head = std::iter::successors(self.parent(meta), |&node| self.parent(node))
            .any(|node| self.is_html_named(node, names::local::HEAD));
        if !in_head {
            self.csp_console_error(
                document,
                format!(
                    "The Content Security Policy '{content}' was delivered via a <meta> element outside the document's <head>, which is disallowed. The policy has been ignored."
                ),
            );
            return;
        }
        let self_source = self.document_self_source(document);
        let given = site::csp::parse(&content, Disposition::Enforce, Delivery::Meta, &self_source);
        if given.is_empty() {
            return;
        }
        let current = self.document_content_security_policies(document);
        // More than a document carries: nothing loads from then on,
        // rather than what the policies left out would have refused.
        let (added, over) = site::csp::added_by_meta(&current, given, &self_source);
        let and_deny_all = over.is_some();
        if let Some(over) = over {
            self.csp_console_error(
                document,
                format!(
                    "The Content Security Policy '{content}' is more than a document carries ({over:?}). Everything is refused in its place."
                ),
            );
        }
        self.note_csp_parse_errors(document, &added);
        let texts = if and_deny_all {
            Vec::new()
        } else {
            added
                .iter()
                .map(|policy| policy.text().to_owned())
                .collect()
        };
        if !added.is_empty() {
            let policies: Arc<[Policy]> = current.iter().cloned().chain(added).collect();
            self.set_document_content_security_policies(document, policies);
        }
        self.changes
            .csp
            .added
            .borrow_mut()
            .push(AddedContentSecurityPolicies {
                document: self.node_id(document),
                texts,
                and_deny_all,
            });
        // The host is told with the operation's other steps, before the
        // navigations they start.
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// What `policies`, given to `document`, had that isn't a policy's
    /// (a name no directive has, a source that doesn't parse), told to its
    /// console as Chromium tells it when a context gets its policies.
    pub fn note_csp_parse_errors(&self, document: NodeRef<'gc>, policies: &[Policy]) {
        for error in policies.iter().flat_map(Policy::errors) {
            self.csp_console_error(document, error.clone());
        }
    }

    fn csp_console_error(&self, document: NodeRef<'gc>, text: String) {
        self.add_console_note(ConsoleNote {
            document: Some(self.node_id(document)),
            source: ConsoleSource::Security,
            level: ConsoleLevel::Error,
            text,
            url: self
                .document_url(document)
                .map(|url| url.to_string())
                .unwrap_or_default(),
            line: None,
        });
    }

    /// The policies `<meta>`s gave documents since the last time, in
    /// order, taken.
    pub fn take_added_content_security_policies(&self) -> Vec<AddedContentSecurityPolicies> {
        std::mem::take(&mut *self.changes.csp.added.borrow_mut())
    }
}

impl Dom {
    /// Pending network CSP violation reports (`report-to` and `report-uri`)
    /// queued since the last drain, in generation order.
    pub fn take_pending_csp_reports(&self) -> Vec<PendingCspReport> {
        std::mem::take(&mut *self.changes.csp.reports.borrow_mut())
    }
}
