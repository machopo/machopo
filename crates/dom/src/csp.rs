//! Content Security Policy as a document or a worker meets it (Blink's
//! `ContentSecurityPolicy`, an execution context's): the policies a
//! document's `<meta>`s give it, whether its policies let a document or a
//! worker's global ask for a URL (`ContentSecurityPolicy::AllowRequest`,
//! which `BaseFetchContext::CanRequest` asks for every request), and what
//! a refusal tells the page: its console, and a `securitypolicyviolation`
//! event at the document or the worker's global.
//!
//! Inline content (a `<script>`'s or a `<style>`'s text) is checked as
//! the element is about to run or apply it, by its document's policies;
//! what it is refused is told at the element.
//!
//! A request is checked as it is made, in the document that makes it,
//! before anything the documents of this DOM share is looked at (the list
//! of available images is one for all of them): an image another document
//! was allowed isn't one this one is. Its redirects the host follows are
//! checked as each comes, by what the DOM kept of a document's request
//! (`Dom::sent_request`), by what a worker's thread kept of a worker's.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use elise::{External, Gc, GcObject, LocalExternal};
use site::csp::{
    CspViolationReportFields, Delivery, Directive, Disposition, EvalKind, FetchMetadata, Hash,
    HashAlgorithm, InlineCheck, InlineType, Policy, RequestDestination, SelfSource, Violation,
};
use url::Url;

use crate::{
    ConsoleLevel, ConsoleNote, ConsoleSource, CspDedupKey, Cx, Dom, DomString, Event,
    ExecutionContext, Microtasks, NodeId, NodeRef, ReferrerPolicy, ReportBodyKind,
    WorkerGlobalScope, names, sites,
};

/// Why a DOM-side security check refused an outgoing request before it reached
/// the network service, so DevTools reports the exact `blockedReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    /// Refused by Content Security Policy (`blockedReason: "csp"`).
    Csp,
    /// Refused by Mixed Content Level 2 (`blockedReason: "mixed-content"`).
    MixedContent,
}

/// Output of applying W3C Upgrade Insecure Requests §4.1 and Mixed Content
/// Level 2 §4.2 to an outgoing URL before CSP and Mixed Content checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedRequestUrl {
    /// Effective URL to fetch (upgraded to `https:`/`wss:` if applicable).
    pub url: String,
    /// Original pre-upgrade URL when `upgrade-insecure-requests` rewrote the
    /// scheme, evaluated by `Content-Security-Policy-Report-Only` per W3C UIR
    /// §3.4 ("Reporting Upgrades").
    pub pre_upgrade_url: Option<String>,
    /// Whether `ResourceRequest::upgrade_if_insecure` must be set so `net`
    /// upgrades subsequent insecure HTTP redirect hops too.
    pub upgrade_if_insecure: bool,
}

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

/// What an element carries for its document's policies beside its
/// attributes, made as it first has some: HTML's `[[CryptographicNonce]]`
/// (Blink's `ElementRareData` keeps the nonce too), and whether the parser
/// met an attribute twice in its start tag (CSP3's "is element
/// nonceable?"; Blink's `Element::HasDuplicateAttribute`).
#[derive(GcObject)]
pub struct ElementCspData {
    /// None for the empty string. Taken and put back (a move, no borrow).
    nonce: External<Cell<Option<Box<str>>>>,
    duplicate_attributes: Cell<bool>,
    /// Its `style` attribute's value was refused by its document's
    /// policies as it was set: it has no declarations till the attribute
    /// is set again or CSSOM writes them.
    style_attribute_blocked: Cell<bool>,
}

/// Where a violation was (CSP3's violation's source file, line and
/// column; Blink's `SourceLocation`): the script that was running, or
/// where the parser was in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptPlace {
    /// The script's URL as its engine names it (its document's for an
    /// inline script), or the document's.
    pub url: String,
    /// 1-based.
    pub line: u32,
    /// 1-based.
    pub column: u32,
}

/// The element whose inline content a violation is of (none for a
/// `javascript:` URL's, not the frame's owner's, or for a string's), and
/// where it is (CSP3's violation's element, source file, line and
/// column).
struct InlineSite<'gc> {
    element: Option<NodeRef<'gc>>,
    place: SitePlace,
}

/// Where a violation is told to be.
enum SitePlace {
    /// Where the parser was, or the script that asked.
    At(ScriptPlace),
    /// The script running as the operation ends, if one is (Blink captures
    /// it as it reports: a DOM operation can't, as V8 allocates for it):
    /// the engine places it then (`Cx::place_csp_violations`), else its
    /// task tells it of no place.
    Script,
    Nowhere,
}

/// A `securitypolicyviolation` event queued in an execution context, for
/// its task: its members, or the violation they are to be made of once
/// the engine has said where the script running is.
pub(crate) enum QueuedCspViolation {
    Told(SecurityPolicyViolationEventValues),
    Unplaced { serial: u64, violation: Violation },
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
    /// Whether the reporting document or worker prohibits mixed security
    /// contexts (for Mixed Content checks on `report-uri` POSTs).
    pub prohibits_mixed_security_contexts: bool,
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
    /// The violations told at the script running as the operation ends:
    /// each one's document and number (`QueuedCspViolation::Unplaced`).
    unplaced: RefCell<Vec<(NodeId, u64)>>,
    /// The number the next one gets.
    serial: Cell<u64>,
    /// The documents whose policies began or ceased to refuse strings
    /// compiled as script, for the engine to tell their realms.
    code_generation: RefCell<Vec<NodeId>>,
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
    pub resource_kind: site::mixed_content::ResourceKind,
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
                resource_kind: site::mixed_content::ResourceKind::Image,
                metadata: FetchMetadata::default(),
                url: image.key.url,
            });
        }
        if let Some(script) = self.sent_script(request_id) {
            let (destination, resource_kind) = match script.module {
                Some(crate::ModuleType::Json) => (
                    RequestDestination::Empty,
                    site::mixed_content::ResourceKind::Fetch,
                ),
                Some(crate::ModuleType::Css) => (
                    RequestDestination::Style,
                    site::mixed_content::ResourceKind::Style,
                ),
                Some(crate::ModuleType::JavaScript) | None => (
                    RequestDestination::Script,
                    site::mixed_content::ResourceKind::Script,
                ),
            };
            return Some(SentRequest {
                document: script.document,
                destination,
                resource_kind,
                metadata: script.metadata,
                url: script.url,
            });
        }
        if let Some(sheet) = self.sent_sheet(request_id) {
            return Some(SentRequest {
                document: sheet.document,
                destination: RequestDestination::Style,
                resource_kind: site::mixed_content::ResourceKind::Style,
                metadata: sheet.metadata,
                url: sheet.url,
            });
        }
        let fetch = self.sent_fetch(request_id)?;
        let resource_kind = if fetch.is_xhr {
            site::mixed_content::ResourceKind::Xhr
        } else if fetch.is_beacon {
            site::mixed_content::ResourceKind::Beacon
        } else {
            site::mixed_content::ResourceKind::Fetch
        };
        Some(SentRequest {
            document: fetch.document,
            destination: RequestDestination::Empty,
            resource_kind,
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

    fn mixed_content_prohibits(&self, at: CspContext<'gc>) -> bool {
        match at.0 {
            CspHolder::Document(document) => {
                self.document_prohibits_mixed_security_contexts(document)
            }
            CspHolder::Worker(global) => {
                self.worker_global_prohibits_mixed_security_contexts(global)
            }
        }
    }

    fn mixed_content_policy(
        &self,
        at: CspContext<'gc>,
    ) -> site::mixed_content::InsecureRequestPolicy {
        match at.0 {
            CspHolder::Document(document) => self.document_insecure_requests_policy(document),
            CspHolder::Worker(global) => self.worker_global_insecure_requests_policy(global),
        }
    }

    fn mixed_content_context_url(&self, at: CspContext<'gc>) -> (Option<NodeId>, String) {
        match at.0 {
            CspHolder::Document(document) => (
                Some(self.node_id(document)),
                self.document_url(document)
                    .map(|url| url.to_string())
                    .unwrap_or_default(),
            ),
            CspHolder::Worker(global) => (None, self.worker_global_url(global).to_string()),
        }
    }

    /// Applies Fetch §4.1 steps 1–2 (`upgrade-insecure-requests`, then Mixed
    /// Content Level 2 autoupgrade) to `url` before CSP and Mixed Content
    /// blocking checks.
    ///
    /// - When `upgrade-insecure-requests` is active, `upgrade_if_insecure` is
    ///   always `true` (so redirect hops are upgraded even if hop 0 was
    ///   already `https:`), insecure non-trustworthy `http:`/`ws:` URLs are
    ///   rewritten to `https:`/`wss:` with `pre_upgrade_url` preserved for
    ///   `Report-Only` CSP (§3.4), and no Mixed Content warning is logged.
    /// - Otherwise, what is upgradeable (`ResourceKind::is_upgradeable`:
    ///   sound; images, but for `<picture>` / `srcset`) in a mixed-content-prohibiting
    ///   context are autoupgraded with a Security Warning console note
    ///   (W3C Mixed Content Level 2 §4.1).
    pub fn prepare_request_url(
        &self,
        at: CspContext<'gc>,
        kind: site::mixed_content::ResourceKind,
        url: &str,
    ) -> PreparedRequestUrl {
        let policy = self.mixed_content_policy(at);
        let prohibits = self.mixed_content_prohibits(at);
        if !policy.upgrades_insecure_requests() && !prohibits {
            return PreparedRequestUrl {
                url: url.to_owned(),
                pre_upgrade_url: None,
                upgrade_if_insecure: false,
            };
        }
        let Ok(parsed) = Url::parse(url) else {
            return PreparedRequestUrl {
                url: url.to_owned(),
                pre_upgrade_url: None,
                upgrade_if_insecure: policy.upgrades_insecure_requests(),
            };
        };
        if policy.upgrades_insecure_requests() {
            if site::mixed_content::should_upgrade_insecure_request(policy, &parsed)
                && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(&parsed)
            {
                return PreparedRequestUrl {
                    url: upgraded.into(),
                    pre_upgrade_url: Some(url.to_owned()),
                    upgrade_if_insecure: true,
                };
            }
            return PreparedRequestUrl {
                url: url.to_owned(),
                pre_upgrade_url: None,
                upgrade_if_insecure: true,
            };
        }
        if site::mixed_content::should_autoupgrade_mixed_content(prohibits, kind, &parsed)
            && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(&parsed)
        {
            let (document, page_url) = self.mixed_content_context_url(at);
            let text = site::mixed_content::autoupgraded_message(&page_url, kind, &parsed);
            self.add_console_note(ConsoleNote {
                document,
                source: ConsoleSource::Security,
                level: ConsoleLevel::Warning,
                text,
                url: page_url,
                line: None,
            });
            return PreparedRequestUrl {
                url: upgraded.into(),
                pre_upgrade_url: None,
                upgrade_if_insecure: true,
            };
        }
        PreparedRequestUrl {
            url: url.to_owned(),
            pre_upgrade_url: None,
            upgrade_if_insecure: false,
        }
    }

    /// Silent check whether `upgrade-insecure-requests` would rewrite `url`
    /// for `document`, returning the upgraded URL without side effects.
    pub fn would_upgrade_insecure_request(
        &self,
        document: NodeRef<'gc>,
        url: &str,
    ) -> Option<String> {
        let policy = self.document_insecure_requests_policy(document);
        if !policy.upgrades_insecure_requests() {
            return None;
        }
        let parsed = Url::parse(url).ok()?;
        if !site::mixed_content::should_upgrade_insecure_request(policy, &parsed) {
            return None;
        }
        site::mixed_content::upgrade_insecure_url(&parsed).map(String::from)
    }

    /// Silent check whether Mixed Content Level 2 autoupgrade would rewrite
    /// `url` for `document`, returning the upgraded URL without emitting a
    /// console warning.
    pub fn mixed_content_would_autoupgrade(
        &self,
        document: NodeRef<'gc>,
        kind: site::mixed_content::ResourceKind,
        url: &str,
    ) -> Option<String> {
        let prohibits = self.document_prohibits_mixed_security_contexts(document);
        if !prohibits {
            return None;
        }
        let parsed = Url::parse(url).ok()?;
        if !site::mixed_content::should_autoupgrade_mixed_content(prohibits, kind, &parsed) {
            return None;
        }
        site::mixed_content::upgrade_insecure_url(&parsed).map(String::from)
    }

    /// Mixed Content Level 2 §4.3: returns `false`, logs a security console
    /// error, and dispatches `block-all-mixed-content` CSP violation reports
    /// (if present) when `at` prohibits mixed security contexts and `url` is a
    /// blockable mixed content URL. Runs after CSP per Fetch §4.1.
    pub fn mixed_content_allows_request(
        &self,
        at: CspContext<'gc>,
        kind: site::mixed_content::ResourceKind,
        url: &str,
    ) -> bool {
        self.mixed_content_check(at, kind, url, url, false)
    }

    /// Silent check whether [`Self::mixed_content_allows_request`] would allow
    /// `url` in `document`, without emitting a console error.
    pub fn mixed_content_would_allow_request(&self, document: NodeRef<'gc>, url: &str) -> bool {
        if !self.document_prohibits_mixed_security_contexts(document) {
            return true;
        }
        let Ok(parsed) = Url::parse(url) else {
            return true;
        };
        !site::mixed_content::is_blocked_mixed_content(true, &parsed)
    }

    /// Mixed Content Level 2 §4.3 redirect check: runs after
    /// [`Self::csp_allows_redirect`] on a post-upgrade redirect target URL,
    /// reporting `asked` (the pre-redirect URL) for `block-all-mixed-content`.
    pub fn mixed_content_allows_redirect(
        &self,
        at: CspContext<'gc>,
        kind: site::mixed_content::ResourceKind,
        asked: &str,
        new_url: &str,
    ) -> bool {
        self.mixed_content_check(at, kind, new_url, asked, true)
    }

    fn mixed_content_check(
        &self,
        at: CspContext<'gc>,
        kind: site::mixed_content::ResourceKind,
        target_url: &str,
        asked_url: &str,
        redirected: bool,
    ) -> bool {
        if !self.mixed_content_prohibits(at) {
            return true;
        }
        let Ok(parsed) = Url::parse(target_url) else {
            return true;
        };
        if !site::mixed_content::is_blocked_mixed_content(true, &parsed) {
            return true;
        }
        let (document, page_url) = self.mixed_content_context_url(at);
        let text = site::mixed_content::blocked_message(&page_url, kind, &parsed);
        self.add_console_note(ConsoleNote {
            document,
            source: ConsoleSource::Security,
            level: ConsoleLevel::Error,
            text,
            url: page_url,
            line: None,
        });
        let policies = self.csp_policies(at);
        if !policies.is_empty() {
            let before_redirects = Url::parse(asked_url).unwrap_or_else(|_| parsed.clone());
            let origin = match at.0 {
                CspHolder::Document(document) => self.document_origin(document),
                CspHolder::Worker(global) => Some(self.worker_global_origin(global).clone()),
            };
            let violations = site::csp::violations_of_block_all_mixed_content(
                &policies,
                &parsed,
                &before_redirects,
                redirected,
                false,
                origin.as_ref(),
            );
            self.report_csp_violations(at, violations);
        }
        false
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
        self.csp_allows_request_with_pre_upgrade(at, destination, metadata, url, None)
    }

    /// Like [`Self::csp_allows_request`], also evaluating `Report-Only`
    /// policies against `pre_upgrade_url` when `upgrade-insecure-requests`
    /// rewrote the URL (W3C Upgrade Insecure Requests §3.4).
    pub fn csp_allows_request_with_pre_upgrade(
        &self,
        at: CspContext<'gc>,
        destination: RequestDestination,
        metadata: &FetchMetadata,
        url: &str,
        pre_upgrade_url: Option<&str>,
    ) -> bool {
        let policies = self.csp_policies(at);
        // Most documents have none: nothing to parse the URL for.
        if policies.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        let pre_upgrade = pre_upgrade_url.and_then(|raw| Url::parse(raw).ok());
        self.csp_check(
            at,
            &policies,
            destination,
            metadata,
            &url,
            &url,
            pre_upgrade.as_ref(),
            false,
        )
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
        self.csp_allows_redirect_with_pre_upgrade(at, destination, metadata, asked, url, None)
    }

    /// Like [`Self::csp_allows_redirect`], passing `pre_upgrade_url` when
    /// `net::url_loader` upgraded the redirect target for
    /// `upgrade-insecure-requests` (W3C UIR §3.4).
    pub fn csp_allows_redirect_with_pre_upgrade(
        &self,
        at: CspContext<'gc>,
        destination: RequestDestination,
        metadata: &FetchMetadata,
        asked: &str,
        url: &str,
        pre_upgrade_url: Option<&str>,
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
        let pre_upgrade = pre_upgrade_url.and_then(|raw| Url::parse(raw).ok());
        self.csp_check(
            at,
            &policies,
            destination,
            metadata,
            &url,
            &asked,
            pre_upgrade.as_ref(),
            true,
        )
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

    /// Whether `element`'s document's policies let its inline content of
    /// `kind`, `source`, be (CSP3's "should element's inline type behavior
    /// be blocked by Content Security Policy?"; Blink's
    /// `ContentSecurityPolicy::AllowInline`), `parser_inserted` telling
    /// whether the parser inserted a `<script>`. Each policy that refuses it
    /// is told to the console and by a `securitypolicyviolation` event at
    /// the element; an enforced one's refusal is the content's. The
    /// digests are made only of the algorithms the policies' hashes name,
    /// none for a document whose policies have no hash. A `<script>`'s or
    /// a `<style>`'s is told where the parser found it; an attribute's
    /// where the parser was as it set a `style` attribute, nowhere for an
    /// event handler's (Blink's is `BelowRangePosition` then).
    pub fn csp_allows_inline(
        &self,
        element: NodeRef<'gc>,
        kind: InlineType,
        source: &str,
        parser_inserted: bool,
    ) -> bool {
        let document = self.document_of(element);
        let parser_line = Some(self.changes.parser_line.get()).filter(|&line| line != 0);
        // What the parser made is where it was (an event handler's
        // nowhere, as Blink's); what script made, where that script is.
        let line = match kind {
            InlineType::Script | InlineType::Style => self.text_parser_line(element).ok_or(true),
            InlineType::StyleAttribute => parser_line.ok_or(true),
            InlineType::ScriptAttribute | InlineType::Navigation => Err(parser_line.is_none()),
        };
        let site = || InlineSite {
            element: Some(element),
            place: self.site_place(document, line),
        };
        let nonce = || match kind {
            InlineType::Script | InlineType::Style => self.csp_nonce(element),
            _ => String::new(),
        };
        self.csp_allows_inline_in(document, kind, source, parser_inserted, nonce, site)
    }

    /// Where a violation in `document` is told: at `line` of its URL, the
    /// parser's line; else at the script running as the operation ends if
    /// `Err(true)`, nowhere if `Err(false)`.
    fn site_place(&self, document: NodeRef<'gc>, line: Result<u32, bool>) -> SitePlace {
        match line {
            Ok(line) => self
                .with_parsed_document_url(document, |url| url.map(Url::to_string))
                .map_or(SitePlace::Nowhere, |url| {
                    SitePlace::At(ScriptPlace {
                        url,
                        line,
                        // html5ever tells no column.
                        column: 1,
                    })
                }),
            Err(true) => SitePlace::Script,
            Err(false) => SitePlace::Nowhere,
        }
    }

    /// `document`'s first `<base>` with an `href` asked of `base-uri`, as
    /// a `<base>` is connected or disconnected or its `href` changes
    /// (CSP3's "is base allowed for document?", Blink's
    /// `ProcessBaseElement`): one an enforced policy refuses is kept for
    /// the base URL to fall back from, and each policy that refuses it is
    /// told at the document, where the parser is or the script is. Asked
    /// only then: a policy added later leaves a `<base>` there be, as
    /// Blink's does; a refused one is told again each time it is asked, as
    /// Blink's is.
    pub(crate) fn csp_check_base(&self, document: NodeRef<'gc>) {
        let policies = self.document_content_security_policies(document);
        // Most documents' policies have no `base-uri` (it has no
        // fallback): their base URL is left to be worked out as it is
        // asked. Policies are only ever added, so none was refused.
        if !policies
            .iter()
            .any(|policy| policy.governing(Directive::BaseUri).is_some())
        {
            return;
        }
        let Some(data) = self.document_data(document) else {
            return;
        };
        let refused = self.first_base_href(document).filter(|href| {
            let encoding = self.document_encoding(document);
            let Some(url) = self.fallback_base_url(document).and_then(|fallback| {
                crate::encoding::parse_url_with_encoding(Some(&fallback), href, encoding).ok()
            }) else {
                return false;
            };
            // Never a base URL anyway, and not asked (Blink's).
            if matches!(url.scheme(), "data" | "javascript") {
                return false;
            }
            let violations = site::csp::violations_of_base_url(&policies, &url);
            let blocked = violations.iter().any(Violation::blocks);
            let line = Some(self.changes.parser_line.get())
                .filter(|&line| line != 0)
                .ok_or(true);
            for violation in violations {
                let site = InlineSite {
                    element: None,
                    place: self.site_place(document, line),
                };
                self.report_csp_violation_of(CspContext::document(document), violation, Some(site));
            }
            blocked
        });
        *data.into_ref().refused_base_href.borrow_mut() = refused.map(String::into_boxed_str);
    }

    /// Whether `document`'s policies let it run `url`, a `javascript:`
    /// URL, percent-decoded, as a navigation (CSP3's
    /// "should navigation request of type be blocked by Content Security
    /// Policy?" of `script-src-elem`'s inline check; Blink's
    /// `AllowInlineJavascriptUrl` and `CheckAndGetJavascriptUrl`): asked
    /// of the document that navigates as it starts, and of the one
    /// navigated as it runs it. A violation is told at `owner`, the frame
    /// navigated's owner (its document if `owner` isn't in it), or the
    /// document; at the script running as the operation ends if
    /// `by_script` (a navigation script may have started), else nowhere
    /// (one run in its task).
    pub fn csp_allows_javascript_url(
        &self,
        document: NodeRef<'gc>,
        url: &str,
        owner: Option<NodeRef<'gc>>,
        by_script: bool,
    ) -> bool {
        self.csp_allows_inline_in(
            document,
            InlineType::Navigation,
            url,
            false,
            String::new,
            || InlineSite {
                element: owner,
                place: if by_script {
                    SitePlace::Script
                } else {
                    SitePlace::Nowhere
                },
            },
        )
    }

    /// Whether `context`'s policies let a string be compiled as `kind`
    /// (CSP3's "EnsureCSPDoesNotBlockStringCompilation" and
    /// "EnsureCSPDoesNotBlockWasmByteCompilation"; Blink's
    /// `ContentSecurityPolicy::AllowEval` and `AllowWasmCodeGeneration`),
    /// `source` the string (a module's is empty). Each policy that refuses
    /// it is told at the document or the worker's global, at `place`, the
    /// script that asked (none if none was running).
    pub fn csp_allows_string_compilation(
        &self,
        context: Gc<'gc, ExecutionContext>,
        kind: EvalKind,
        source: &str,
        place: Option<ScriptPlace>,
    ) -> bool {
        let Some(at) = self.csp_context(context) else {
            return true;
        };
        let policies = self.csp_policies(at);
        if policies.is_empty() {
            return true;
        }
        let violations = site::csp::violations_of_eval(&policies, kind, source);
        let allowed = !violations.iter().any(Violation::blocks);
        for violation in violations {
            let place = place.clone().map_or(SitePlace::Nowhere, SitePlace::At);
            self.report_csp_violation_of(
                at,
                violation,
                Some(InlineSite {
                    element: None,
                    place,
                }),
            );
        }
        allowed
    }

    /// Whether one of `context`'s policies, a report-only one too, refuses
    /// strings compiled as script: its realm compiles none without asking
    /// ([`Self::csp_allows_string_compilation`]; Blink's
    /// `ContentSecurityPolicy::ApplyPolicySideEffectsToDelegate` disables
    /// eval for either).
    pub fn csp_refuses_string_compilation(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        self.csp_context(context)
            .is_some_and(|at| site::csp::refuses_eval(&self.csp_policies(at), EvalKind::Script))
    }

    /// `document`'s policies began or ceased to refuse strings compiled as
    /// script: the engine is to tell its realm before script runs again
    /// (`Dom::take_code_generation_changes`, with the operation's other
    /// steps).
    pub(crate) fn code_generation_changed(&self, document: NodeRef<'gc>) {
        let id = self.node_id(document);
        let mut changed = self.changes.csp.code_generation.borrow_mut();
        if !changed.contains(&id) {
            changed.push(id);
        }
        // The bit is enough, the parser's `<meta>` too: what runs script
        // after the parser inserts it reports the DOM's bits first (its
        // `<script>`, as the engine runs it; a custom element's
        // constructor, after a microtask checkpoint; a task, after the
        // parser's ends with one).
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// The violations told at the script running as the operation ends are
    /// at `place`, the engine's (none with no script running): their
    /// events' members made now, and their reports.
    pub fn place_csp_violations(&self, place: Option<&ScriptPlace>) {
        let unplaced = std::mem::take(&mut *self.changes.csp.unplaced.borrow_mut());
        for (document, serial) in unplaced {
            let Some(document) = self.node_by_id(document) else {
                continue;
            };
            // Gone with its window, or told already by its task.
            let Some(window) = self.window_of(document) else {
                continue;
            };
            let context = self.window_context(window);
            let cell = context.into_ref().csp_violations.get();
            let mut queued = cell.take();
            let index = queued.iter().position(|queued| {
                matches!(queued, QueuedCspViolation::Unplaced { serial: of, .. } if *of == serial)
            });
            let found = index.and_then(|index| queued.get_mut(index)).map(|queued| {
                std::mem::replace(queued, QueuedCspViolation::Told(Default::default()))
            });
            cell.set(queued);
            let (Some(index), Some(QueuedCspViolation::Unplaced { violation, .. })) =
                (index, found)
            else {
                continue;
            };
            let values = self.deliver_csp_violation(
                CspContext::document(document),
                context,
                violation,
                place,
            );
            // Where it was: making the reports takes nothing from the queue.
            let mut queued = cell.take();
            if let Some(slot) = queued.get_mut(index) {
                *slot = QueuedCspViolation::Told(values);
            }
            cell.set(queued);
        }
    }

    /// [`Self::csp_allows_inline`] of content of `document`'s, the
    /// element's nonce and where it is made only if a policy is there to
    /// ask.
    fn csp_allows_inline_in(
        &self,
        document: NodeRef<'gc>,
        kind: InlineType,
        source: &str,
        parser_inserted: bool,
        nonce: impl FnOnce() -> String,
        site: impl Fn() -> InlineSite<'gc>,
    ) -> bool {
        let policies = self.document_content_security_policies(document);
        // Most documents have none: nothing to hash or look at.
        if policies.is_empty() {
            return true;
        }
        let nonce = nonce();
        let digests: Vec<Hash> = site::csp::inline_hash_algorithms(&policies, kind)
            .into_iter()
            .map(|algorithm| Hash {
                algorithm,
                digest: webcrypto::digest(digest_algorithm(algorithm), source.as_bytes()),
            })
            .collect();
        let check = InlineCheck {
            kind,
            nonce: &nonce,
            parser_inserted,
            digests: &digests,
            source,
        };
        let violations = site::csp::violations_of_inline(&policies, &check, || {
            webcrypto::digest(webcrypto::HashAlgorithm::Sha256, source.as_bytes())
        });
        let allowed = !violations.iter().any(Violation::blocks);
        for violation in violations {
            self.report_csp_violation_of(CspContext::document(document), violation, Some(site()));
        }
        allowed
    }

    /// `element`'s `style` attribute is `value` now: unless cloning made
    /// it (the clone has the original's lot, `csp_cloned`) or it is in a
    /// user agent's shadow tree, asked of its document's policies (HTML's
    /// `style` attribute; Blink's `IsStyleAttributeChangeAllowed`), refused
    /// it has no declarations. One removed is refused no more.
    pub(crate) fn style_attribute_changed(&self, element: NodeRef<'gc>, value: Option<&str>) {
        if self.changes.cloning.get() {
            return;
        }
        let document = self.document_of(element);
        let blocked = value.is_some_and(|value| {
            self.has_content_security_policies(document)
                && !self.in_user_agent_shadow_tree(element)
                && !self.csp_allows_inline(element, InlineType::StyleAttribute, value, false)
        });
        self.set_style_attribute_blocked(element, blocked);
    }

    fn in_user_agent_shadow_tree(&self, element: NodeRef<'gc>) -> bool {
        self.containing_shadow_root(element)
            .and_then(|root| self.shadow_root_init(root))
            .is_some_and(|init| init.mode == crate::ShadowRootMode::UserAgent)
    }

    /// `element`'s `style` attribute's declarations are refused or not.
    pub(crate) fn set_style_attribute_blocked(&self, element: NodeRef<'gc>, blocked: bool) {
        if blocked {
            self.see(crate::form::STYLE_ATTRIBUTES_BLOCKED_SEEN);
        } else if !self.has_seen(crate::form::STYLE_ATTRIBUTES_BLOCKED_SEEN) {
            return;
        }
        if let Some(data) = self.element_csp_data(element, blocked) {
            data.style_attribute_blocked.set(blocked);
        }
    }

    /// Whether `element`'s `style` attribute was refused as it was set:
    /// its declarations aren't parsed from it.
    pub(crate) fn style_attribute_blocked(&self, element: NodeRef<'gc>) -> bool {
        self.has_seen(crate::form::STYLE_ATTRIBUTES_BLOCKED_SEEN)
            && self
                .element_csp_data(element, false)
                .is_some_and(|data| data.style_attribute_blocked.get())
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
        pre_upgrade_url: Option<&Url>,
        redirected: bool,
    ) -> bool {
        let violations = site::csp::violations_of_request_with_pre_upgrade(
            policies,
            destination,
            metadata,
            url,
            before_redirects,
            pre_upgrade_url,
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
        self.report_csp_violation_of(at, violation, None);
    }

    /// [`Self::report_csp_violation`], of inline content or a string at
    /// `site` if any: its event fired at its element (while it is in the
    /// document), its place told.
    fn report_csp_violation_of(
        &self,
        at: CspContext<'gc>,
        violation: Violation,
        site: Option<InlineSite<'gc>>,
    ) {
        let (element, place) = site.map_or((None, SitePlace::Nowhere), |site| {
            (site.element, site.place)
        });
        let level = match violation.disposition {
            Disposition::Report => ConsoleLevel::Info,
            Disposition::Enforce => ConsoleLevel::Error,
        };
        let (document, url) = match at.0 {
            CspHolder::Document(document) => (
                Some(self.node_id(document)),
                self.document_url(document)
                    .map(|url| url.to_string())
                    .unwrap_or_default(),
            ),
            CspHolder::Worker(global) => (None, self.worker_global_url(global).to_string()),
        };
        if !violation.message.is_empty() {
            let note = ConsoleNote {
                document,
                source: ConsoleSource::Security,
                level,
                text: violation.message.clone(),
                url,
                line: None,
            };
            match &place {
                // DevTools' lines are 0-based.
                SitePlace::At(place) => self.add_console_note(ConsoleNote {
                    url: place.url.clone(),
                    line: Some(place.line.saturating_sub(1)),
                    ..note
                }),
                SitePlace::Script => self.add_console_note_at_script(note),
                SitePlace::Nowhere => self.add_console_note(note),
            }
        }
        let context = match at.0 {
            CspHolder::Document(document) => {
                // A document no window shows has no one to hear of it.
                let Some(window) = self.window_of(document) else {
                    return;
                };
                // At the element, or its document if it left it by the
                // time the task runs (`dom_api`'s).
                self.push_element_task(
                    window,
                    element.unwrap_or(document),
                    names::event::SECURITYPOLICYVIOLATION,
                    crate::window::SECURITY_POLICY_VIOLATION,
                    0,
                );
                let context = self.window_context(window);
                if let SitePlace::Script = place {
                    let serial = self.changes.csp.serial.get();
                    // A number for each violation of the DOM's life: 2^64
                    // of them never come.
                    self.changes.csp.serial.set(serial.saturating_add(1));
                    self.changes
                        .csp
                        .unplaced
                        .borrow_mut()
                        .push((self.node_id(document), serial));
                    self.changes
                        .microtasks
                        .set(self.changes.microtasks.get() | Microtasks::STACKS);
                    self.queue_csp_violation(
                        context,
                        QueuedCspViolation::Unplaced { serial, violation },
                    );
                    return;
                }
                context
            }
            CspHolder::Worker(global) => {
                let context = self.worker_global_context(global);
                self.push_context_task(context, crate::window::SECURITY_POLICY_VIOLATION, 0);
                context
            }
        };
        let place = match place {
            SitePlace::At(place) => Some(place),
            SitePlace::Script | SitePlace::Nowhere => None,
        };
        let values = self.deliver_csp_violation(at, context, violation, place.as_ref());
        self.queue_csp_violation(context, QueuedCspViolation::Told(values));
    }

    /// What `violation` of `at`'s policies, at `place`, tells besides the
    /// console (CSP3's "report a violation"): its
    /// `securitypolicyviolation` event's members, returned for its task; a
    /// report for `context`'s observers; and one for the network if its
    /// policy says where, once per context.
    fn deliver_csp_violation(
        &self,
        at: CspContext<'gc>,
        context: Gc<'gc, ExecutionContext>,
        violation: Violation,
        place: Option<&ScriptPlace>,
    ) -> SecurityPolicyViolationEventValues {
        let directive = violation.effective_directive.name();
        let origin = match at.0 {
            CspHolder::Document(document) => self.document_origin(document),
            CspHolder::Worker(global) => Some(self.worker_global_origin(global).clone()),
        };
        let mut values = SecurityPolicyViolationEventValues {
            document_uri: String::new(),
            referrer: String::new(),
            blocked_uri: match &violation.blocked {
                site::csp::Blocked::Url(url) => site::csp::strip_blocked_url_for_report(
                    url,
                    violation.effective_directive,
                    origin.as_ref(),
                ),
                site::csp::Blocked::Inline => "inline".to_owned(),
                site::csp::Blocked::Eval => "eval".to_owned(),
                site::csp::Blocked::WasmEval => "wasm-eval".to_owned(),
            },
            effective_directive: directive.to_owned(),
            violated_directive: directive.to_owned(),
            original_policy: violation.original_policy,
            // No script runs as a request is made (an element's is made in
            // a microtask, a background's as style is), so there is no
            // place to tell: Blink's is as empty then.
            source_file: String::new(),
            sample: violation.sample,
            report_only: violation.disposition == Disposition::Report,
            status_code: 0,
            line_number: 0,
            column_number: 0,
        };
        if let Some(place) = place {
            // A script's name that is no URL (a string timer's) tells no
            // file.
            values.source_file = Url::parse(&place.url)
                .map(|url| site::csp::strip_url_for_report(&url))
                .unwrap_or_default();
            values.line_number = place.line;
            values.column_number = place.column;
        }
        let (doc_id, loader, base_url, origin, referrer_policy) = match at.0 {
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
                let base_url =
                    matches!(url.scheme(), "http" | "https").then(|| url.as_str().to_owned());
                let origin = self.worker_global_origin(global).ascii_serialization();
                (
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
                sample: fields.sample.clone(),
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
                        prohibits_mixed_security_contexts: self.mixed_content_prohibits(at),
                        report_to: violation.report_to,
                        report_uris: violation.report_uris,
                        fields,
                    });
            }
        }
        values
    }

    /// `queued` in `context`, for its task to take.
    fn queue_csp_violation(&self, context: Gc<'gc, ExecutionContext>, queued: QueuedCspViolation) {
        let cell = context.into_ref().csp_violations.get();
        let mut all = cell.take();
        all.push(queued);
        cell.set(all);
    }

    /// The first violation queued in `context` (its task runs): one the
    /// engine didn't place told of no place now.
    pub(crate) fn take_csp_violation(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<SecurityPolicyViolationEventValues> {
        let cell = context.into_ref().csp_violations.get();
        let mut queued = cell.take();
        let first = (!queued.is_empty()).then(|| queued.remove(0));
        cell.set(queued);
        match first? {
            QueuedCspViolation::Told(values) => Some(values),
            QueuedCspViolation::Unplaced { violation, .. } => {
                let at = self.csp_context(context)?;
                Some(self.deliver_csp_violation(at, context, violation, None))
            }
        }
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
            let added_insecure = site::csp::insecure_requests_policy_of(&added);
            if added_insecure
                != site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
            {
                let next = self.document_insecure_requests_policy(document) | added_insecure;
                self.set_document_insecure_requests_policy(document, next);
            }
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

    // --- An element's nonce.

    /// `element`'s data for its document's policies; made first if `make`
    /// and it has none.
    fn element_csp_data(
        &self,
        element: NodeRef<'gc>,
        make: bool,
    ) -> Option<Gc<'gc, ElementCspData>> {
        let rare = self.node_rare(element, make)?;
        let edge = &rare.into_ref().csp;
        if let Some(data) = edge.get(self.gc) {
            return Some(data);
        }
        if !make {
            return None;
        }
        let data = self.gc.alloc_beside(
            element,
            &sites::OTHER,
            ElementCspDataInit {
                nonce: External::new(Cell::new(None)),
                duplicate_attributes: Cell::new(false),
                style_attribute_blocked: Cell::new(false),
            },
        );
        edge.set(self.gc, Some(data));
        Some(data)
    }

    /// `element`'s nonce (HTML's `[[CryptographicNonce]]`, the `nonce` IDL
    /// attribute's): its `nonce` attribute's value as it was last set, or
    /// what script set; empty for none.
    pub fn nonce(&self, element: NodeRef<'gc>) -> String {
        let Some(data) = self.element_csp_data(element, false) else {
            return String::new();
        };
        let cell = data.into_ref().nonce.get();
        let nonce = cell.take();
        let value = nonce.as_deref().unwrap_or_default().to_owned();
        cell.set(nonce);
        value
    }

    /// `element`'s nonce is `nonce` now (the `nonce` IDL attribute's
    /// setter; its attribute stays as it is).
    pub fn set_nonce(&self, element: NodeRef<'gc>, nonce: &str) {
        let data = if nonce.is_empty() {
            self.element_csp_data(element, false)
        } else {
            self.element_csp_data(element, true)
        };
        if let Some(data) = data {
            data.into_ref()
                .nonce
                .get()
                .set((!nonce.is_empty()).then(|| nonce.into()));
        }
    }

    /// `element`'s `nonce` attribute is `value` now (HTML's attribute
    /// change steps for it, an `HTMLOrSVGElement`'s): its nonce too.
    #[cold]
    pub(crate) fn nonce_attribute_changed(&self, element: NodeRef<'gc>, value: Option<&str>) {
        let namespace = element.qualified_name().namespace();
        if namespace != names::HTML_NAMESPACE
            && namespace != names::SVG_NAMESPACE
            && namespace != names::MATHML_NAMESPACE
        {
            return;
        }
        let value = value.unwrap_or_default();
        if !value.is_empty() {
            self.see(crate::form::NONCES_SEEN);
        }
        self.set_nonce(element, value);
    }

    /// `copy`, a clone of `element`, has its nonce (HTML's cloning steps of
    /// an `HTMLOrSVGElement`): not the attribute it was given, which may
    /// have been emptied. Its `style` attribute, not asked of the policies
    /// as cloning set it (Blink's `kByCloning`), is refused as `element`'s
    /// was: a clone is no way around them.
    pub(crate) fn csp_cloned(&self, element: NodeRef<'gc>, copy: NodeRef<'gc>) {
        if self.has_seen(crate::form::NONCES_SEEN) {
            self.set_nonce(copy, &self.nonce(element));
        }
        if self.style_attribute_blocked(element) {
            self.set_style_attribute_blocked(copy, true);
        }
    }

    /// The parser met an attribute twice in `element`'s start tag: its
    /// nonce counts for nothing (`csp_nonce`).
    pub fn set_duplicate_attributes(&self, element: NodeRef<'gc>) {
        if let Some(data) = self.element_csp_data(element, true) {
            data.duplicate_attributes.set(true);
        }
    }

    /// The nonce `element`'s inline content or script's request is asked
    /// of its document's policies with (CSP3's "is element nonceable?";
    /// Blink's `ContentSecurityPolicy::IsNonceableElement`): none if its
    /// start tag had an attribute twice, or, a script's, if an attribute's
    /// name or value has `<script`, `<style` or `<link` in it, ASCII
    /// case-insensitively: markup injected before a nonced element,
    /// that leaves an attribute open, swallows the element's start tag into
    /// its own, nonce and all.
    pub fn csp_nonce(&self, element: NodeRef<'gc>) -> String {
        let Some(data) = self.element_csp_data(element, false) else {
            return String::new();
        };
        if data.duplicate_attributes.get() {
            return String::new();
        }
        let name = element.qualified_name();
        let script = name.local() == names::local::SCRIPT
            && (name.namespace() == names::HTML_NAMESPACE
                || name.namespace() == names::SVG_NAMESPACE);
        if script {
            let dangling = |text: &str| {
                ["<script", "<style", "<link"]
                    .iter()
                    .any(|tag| contains_ignore_ascii_case(text, tag))
            };
            for index in 0..self.attribute_count(element) {
                let Some(attribute) = self.attribute_at(element, index) else {
                    break;
                };
                if dangling(&names::get(attribute.name.local))
                    || dangling(&attribute.value.to_str())
                {
                    return String::new();
                }
            }
        }
        self.nonce(element)
    }

    /// Whether the elements connected to `document` have their `nonce`
    /// attributes hidden: it has a policy its response gave it (HTML's
    /// `HTMLOrSVGElement` "becomes browsing-context connected" steps; a
    /// document with policies is a frame's, so in a browsing context).
    /// Asked once for a subtree.
    pub(crate) fn hides_nonces(&self, document: NodeRef<'gc>) -> bool {
        self.has_seen(crate::form::NONCES_SEEN)
            && self
                .document_content_security_policies(document)
                .iter()
                .any(|policy| policy.delivery() == Delivery::Header)
    }

    /// `element`, connected to a document that `hides_nonces`: its `nonce`
    /// attribute emptied, its nonce kept (Blink's `HTMLElement::HideNonce`):
    /// a nonce is no longer where a selector, or script that reads
    /// attributes, finds it to give to markup it injects.
    pub(crate) fn hide_nonce(&self, element: NodeRef<'gc>) {
        let hidden = self
            .attribute_value_by_id(element, names::local::NONCE)
            .is_none_or(|value| value.borrow().is_empty());
        if hidden {
            return;
        }
        let nonce = self.nonce(element);
        self.set_attribute_numbered(element, names::local::NONCE, "");
        self.set_nonce(element, &nonce);
    }

    /// The parser gave `element`, an `<html>` or a `<body>` already in the
    /// tree, the attributes of a second start tag of it that it lacked
    /// (Blink's `HTMLConstructionSite::MergeAttributesFromTokenIntoElement`,
    /// then `HideNonce`): a `nonce` among them is hidden as one connected
    /// is. Markup injected before a nonced script, a tag left open, gives
    /// the script's nonce to it so.
    pub fn attributes_merged(&self, element: NodeRef<'gc>) {
        if self.is_connected(element) && self.hides_nonces(self.document_of(element)) {
            self.hide_nonce(element);
        }
    }

    /// The policies `<meta>`s gave documents since the last time, in
    /// order, taken.
    pub fn take_added_content_security_policies(&self) -> Vec<AddedContentSecurityPolicies> {
        std::mem::take(&mut *self.changes.csp.added.borrow_mut())
    }

    /// The documents whose policies began or ceased to refuse strings
    /// compiled as script since the last time, taken: their realms to be
    /// told before script runs again (Blink's `DisableEval` does it as the
    /// policy comes).
    pub fn take_code_generation_changes(&self) -> Vec<NodeId> {
        std::mem::take(&mut *self.changes.csp.code_generation.borrow_mut())
    }
}

/// `text` has `needle` (ASCII, lowercase) in it, ASCII case-insensitively.
fn contains_ignore_ascii_case(text: &str, needle: &str) -> bool {
    text.as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// `algorithm` as `webcrypto` names it.
fn digest_algorithm(algorithm: HashAlgorithm) -> webcrypto::HashAlgorithm {
    match algorithm {
        HashAlgorithm::Sha256 => webcrypto::HashAlgorithm::Sha256,
        HashAlgorithm::Sha384 => webcrypto::HashAlgorithm::Sha384,
        HashAlgorithm::Sha512 => webcrypto::HashAlgorithm::Sha512,
    }
}

impl Dom {
    /// Pending network CSP violation reports (`report-to` and `report-uri`)
    /// queued since the last drain, in generation order.
    pub fn take_pending_csp_reports(&self) -> Vec<PendingCspReport> {
        std::mem::take(&mut *self.changes.csp.reports.borrow_mut())
    }

    /// Whether a violation waits to be placed at the script running
    /// (`Cx::place_csp_violations`).
    pub fn csp_violations_unplaced(&self) -> bool {
        !self.changes.csp.unplaced.borrow().is_empty()
    }
}
