//! W3C Reporting API v1 per-source batch delivery service
//! (Chromium's `net/reporting/reporting_service.cc`,
//! `reporting_cache_impl.cc`, `reporting_delivery_agent.cc`, and
//! `reporting_uploader.cc`).
//!
//! Each document or worker with `Reporting-Endpoints` receives a unique
//! [`ReportingSourceId`]. Reports are batched strictly per `(source_id,
//! endpoint_name)`—never across different sources—and uploaded via
//! `url_loader::load` as `POST` with `Content-Type: application/reports+json`,
//! `RequestDestination::Report`, `RequestMode::Cors`,
//! `CredentialsMode::SameOrigin`, `RedirectMode::Follow`, and
//! `CacheMode::NoStore`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::network::{
    CredentialsMode, CrossOriginEmbedderPolicy, NetErrorCode, RedirectMode, ReferrerPolicy,
    RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};
use site::StorageKey;
use site::reporting::{
    MAX_ENDPOINT_NAME_BYTES, MAX_REPORT_BODY_JSON_BYTES, MAX_REPORT_TYPE_BYTES,
    MAX_REPORT_URL_BYTES, MAX_REPORTING_ENDPOINTS, ReportingEndpoint,
};
use tokio::sync::mpsc;
use url::{Origin, Url};

use crate::blob_source::{UploadBody, UploadBodyPart};
use crate::clear_site_data::ClearSiteDataDelegate;
use crate::client_hints::{ClientHintConfig, ClientHintContext};
use crate::cookies::CookieJar;
use crate::http::HttpTransport;
use crate::http_cache::HttpCache;

/// Batch delivery delay after the first report queues on a live source.
pub const DELIVERY_DELAY: Duration = Duration::from_millis(100);
/// Maximum queued reports retained per reporting source before forcing an
/// immediate flush.
pub const MAX_REPORTS_PER_SOURCE: usize = 100;
/// Maximum queued reports retained across the entire `NetworkService`.
pub const MAX_TOTAL_REPORTS: usize = 1_000;
/// Maximum retry attempts after a transient 5xx or network error.
pub const MAX_UPLOAD_RETRIES: u8 = 2;
/// Base backoff duration before the first retry (doubles per attempt).
pub const INITIAL_RETRY_BACKOFF: Duration = Duration::from_millis(200);

/// Identifies one document or worker reporting source within a
/// [`crate::NetworkContext`] (Chromium's `base::UnguessableToken`
/// `reporting_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReportingSourceId(pub u64);

/// Registration payload submitted by the browser when a document or worker
/// commits with one or more parsed `Reporting-Endpoints`.
#[derive(Debug, Clone)]
pub struct ReportingSourceRegistration {
    pub source_id: ReportingSourceId,
    pub storage_key: StorageKey,
    pub origin: Origin,
    pub url: Url,
    pub trusted: TrustedParams,
    pub endpoints: Vec<ReportingEndpoint>,
}

/// A single report queued for delivery to `endpoint` on a reporting source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedReport {
    pub endpoint: String,
    pub report_type: String,
    pub url: String,
    pub body_json: String,
}

/// Browser-internal COEP CORP reporting metadata attached to a subresource
/// load via [`crate::LoadOptions`] (never serialized over IPC).
///
/// Only populated when the requesting document or worker carries a non-default
/// enforced or report-only COEP policy; `None` on non-COEP pages.
pub struct CoepReportingContext {
    pub report_only_value: CrossOriginEmbedderPolicy,
    pub reporting_source: Option<ReportingSourceId>,
    pub enforce_endpoint: Option<String>,
    pub report_only_endpoint: Option<String>,
    /// Stripped document or worker URL (`report.url`).
    pub context_url: String,
    /// Optional callback invoked on the `NetworkService` thread to forward a
    /// `COEPReportBody` to the requesting context's `ReportingObserver`s.
    pub on_report: Option<Arc<dyn Fn(site::reporting::CoepReportFields) + Send + Sync>>,
}

/// One-shot legacy CSP `report-uri` POST request dispatched directly from the
/// browser process (for example, `frame-ancestors` violations where a blocked
/// child document never commits in a renderer).
#[derive(Debug, Clone)]
pub struct CspReportUriRequest {
    pub target_url: Url,
    pub origin: Origin,
    pub trusted: TrustedParams,
    pub referrer_policy: ReferrerPolicy,
    pub prohibits_mixed_security_contexts: bool,
    pub payload: String,
}

/// Commands sent from [`crate::NetworkContext`] callers to the
/// `NetworkService` thread.
pub(crate) enum ReportingCommand {
    RegisterSource(Box<ReportingSourceRegistration>),
    QueueReport {
        source_id: ReportingSourceId,
        report: QueuedReport,
    },
    DestroySource(ReportingSourceId),
    SendCspReportUri(Box<CspReportUriRequest>),
}

/// Internal notifications from spawned upload tasks and `Clear-Site-Data`
/// back to [`ReportingService`] on the `NetworkService` thread.
pub(crate) enum ReportingInternalEvent {
    UploadFinished {
        source_id: ReportingSourceId,
        endpoint: String,
        attempt: u8,
        reports: Vec<PendingReport>,
        outcome: UploadOutcome,
    },
    QueueReport {
        source_id: ReportingSourceId,
        report: QueuedReport,
    },
    ClearStorageKey(StorageKey),
}

/// Shared network-service dependencies needed to execute an upload task.
#[derive(Clone)]
pub(crate) struct UploadDeps {
    pub transport: HttpTransport,
    pub cookies: CookieJar,
    pub cache: HttpCache,
    pub preflight_cache: crate::cors_preflight_cache::CorsPreflightCache,
    pub transport_security: crate::transport_security::TransportSecurityState,
    pub client_hints_config: ClientHintConfig,
    pub clear_site_data_delegate: Arc<OnceLock<Arc<dyn ClearSiteDataDelegate>>>,
    pub internal_tx: mpsc::Sender<ReportingInternalEvent>,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingReport {
    pub report_type: String,
    pub url: String,
    pub body_json: String,
    pub queued_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadOutcome {
    Delivered,
    EndpointGone,
    PermanentFailure,
    TransientFailure,
}

struct SourceState {
    storage_key: StorageKey,
    origin_serialized: String,
    trusted: TrustedParams,
    endpoints: HashMap<String, Url>,
    queues: HashMap<String, VecDeque<PendingReport>>,
    queued_count: usize,
    next_flush: Option<tokio::time::Instant>,
    in_flight: usize,
    destroyed: bool,
}

struct ScheduledRetry {
    source_id: ReportingSourceId,
    endpoint: String,
    attempt: u8,
    due_at: tokio::time::Instant,
    reports: Vec<PendingReport>,
}

/// Per-`NetworkContext` Reporting API v1 service running on the
/// `NetworkService` Tokio current-thread loop.
pub(crate) struct ReportingService {
    user_agent: String,
    sources: HashMap<ReportingSourceId, SourceState>,
    /// FIFO source ordering used to evict the oldest queued report if
    /// [`MAX_TOTAL_REPORTS`] is reached.
    eviction_order: VecDeque<ReportingSourceId>,
    total_queued: usize,
    retries: Vec<ScheduledRetry>,
}

impl ReportingService {
    pub(crate) fn new(user_agent: String) -> Self {
        let user_agent = if user_agent.is_empty() {
            site::user_agent::user_agent().to_owned()
        } else {
            user_agent
        };
        Self {
            user_agent,
            sources: HashMap::new(),
            eviction_order: VecDeque::new(),
            total_queued: 0,
            retries: Vec::new(),
        }
    }

    pub(crate) fn handle_command(&mut self, command: ReportingCommand, deps: &UploadDeps) {
        match command {
            ReportingCommand::RegisterSource(reg) => self.register_source(*reg),
            ReportingCommand::QueueReport { source_id, report } => {
                self.queue_report(source_id, report, deps);
            }
            ReportingCommand::DestroySource(source_id) => self.destroy_source(source_id, deps),
            ReportingCommand::SendCspReportUri(req) => spawn_csp_report_uri(*req, deps.clone()),
        }
    }

    pub(crate) fn handle_internal(&mut self, event: ReportingInternalEvent, deps: &UploadDeps) {
        match event {
            ReportingInternalEvent::UploadFinished {
                source_id,
                endpoint,
                attempt,
                reports,
                outcome,
            } => self.on_upload_finished(source_id, &endpoint, attempt, reports, outcome),
            ReportingInternalEvent::QueueReport { source_id, report } => {
                self.queue_report(source_id, report, deps);
            }
            ReportingInternalEvent::ClearStorageKey(storage_key) => {
                self.clear_for_storage_key(&storage_key);
            }
        }
    }

    /// Earliest batch flush or retry deadline, or `None` when idle.
    pub(crate) fn next_deadline(&self) -> Option<tokio::time::Instant> {
        let source_min = self.sources.values().filter_map(|s| s.next_flush).min();
        let retry_min = self.retries.iter().map(|r| r.due_at).min();
        match (source_min, retry_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Dispatches all source batches and retries whose deadline has elapsed.
    pub(crate) fn flush_due(&mut self, now: tokio::time::Instant, deps: &UploadDeps) {
        let due_sources: Vec<ReportingSourceId> = self
            .sources
            .iter()
            .filter_map(|(&id, source)| {
                source
                    .next_flush
                    .is_some_and(|deadline| deadline <= now)
                    .then_some(id)
            })
            .collect();
        for source_id in due_sources {
            self.flush_source(source_id, deps);
        }

        let mut remaining = Vec::with_capacity(self.retries.len());
        let mut due_retries = Vec::new();
        for retry in self.retries.drain(..) {
            if retry.due_at <= now {
                due_retries.push(retry);
            } else {
                remaining.push(retry);
            }
        }
        self.retries = remaining;

        for retry in due_retries {
            self.dispatch_retry(retry, deps);
        }
    }

    /// Flushes every queued report across all sources (called during orderly
    /// shutdown).
    pub(crate) fn flush_all(&mut self, deps: &UploadDeps) {
        let ids: Vec<ReportingSourceId> = self.sources.keys().copied().collect();
        for id in ids {
            self.flush_source(id, deps);
        }
    }

    fn register_source(&mut self, reg: ReportingSourceRegistration) {
        if reg.endpoints.is_empty() {
            return;
        }
        let mut endpoints = HashMap::new();
        for ep in reg.endpoints.into_iter().take(MAX_REPORTING_ENDPOINTS) {
            endpoints.insert(ep.name, ep.url);
        }
        if endpoints.is_empty() {
            return;
        }
        let mut trusted = reg.trusted;
        trusted.is_main_frame_navigation = false;
        trusted.embedder_policy = CrossOriginEmbedderPolicy::UnsafeNone;
        trusted.referrer = None;
        trusted.referrer_policy = ReferrerPolicy::NoReferrer;

        self.sources.insert(
            reg.source_id,
            SourceState {
                storage_key: reg.storage_key,
                origin_serialized: reg.origin.ascii_serialization(),
                trusted,
                endpoints,
                queues: HashMap::new(),
                queued_count: 0,
                next_flush: None,
                in_flight: 0,
                destroyed: false,
            },
        );
    }

    fn queue_report(
        &mut self,
        source_id: ReportingSourceId,
        report: QueuedReport,
        deps: &UploadDeps,
    ) {
        if report.endpoint.is_empty()
            || report.endpoint.len() > MAX_ENDPOINT_NAME_BYTES
            || report.report_type.is_empty()
            || report.report_type.len() > MAX_REPORT_TYPE_BYTES
            || report.url.len() > MAX_REPORT_URL_BYTES
            || !is_valid_json_object_slice(&report.body_json)
        {
            return;
        }
        let can_accept = self.sources.get(&source_id).is_some_and(|source| {
            !source.destroyed && source.endpoints.contains_key(&report.endpoint)
        });
        if !can_accept {
            return;
        }

        while self.total_queued >= MAX_TOTAL_REPORTS {
            if !self.evict_oldest_report() {
                break;
            }
        }

        let Some(source) = self.sources.get_mut(&source_id) else {
            return;
        };
        if source.queued_count >= MAX_REPORTS_PER_SOURCE {
            self.flush_source(source_id, deps);
        }
        let Some(source) = self.sources.get_mut(&source_id) else {
            return;
        };
        source
            .queues
            .entry(report.endpoint)
            .or_default()
            .push_back(PendingReport {
                report_type: report.report_type,
                url: report.url,
                body_json: report.body_json,
                queued_at: Instant::now(),
            });
        source.queued_count = source.queued_count.saturating_add(1);
        self.total_queued = self.total_queued.saturating_add(1);
        self.eviction_order.push_back(source_id);

        if source.queued_count >= MAX_REPORTS_PER_SOURCE {
            self.flush_source(source_id, deps);
        } else if source.next_flush.is_none() {
            let now = tokio::time::Instant::now();
            source.next_flush = Some(now.checked_add(DELIVERY_DELAY).unwrap_or(now));
        }
    }

    fn destroy_source(&mut self, source_id: ReportingSourceId, deps: &UploadDeps) {
        if let Some(source) = self.sources.get_mut(&source_id) {
            source.destroyed = true;
        } else {
            return;
        }
        self.flush_source(source_id, deps);
        self.gc_source(source_id);
    }

    fn clear_for_storage_key(&mut self, storage_key: &StorageKey) {
        let mut cleared_sources = Vec::new();
        for (&id, source) in &mut self.sources {
            if &source.storage_key != storage_key {
                continue;
            }
            self.total_queued = self.total_queued.saturating_sub(source.queued_count);
            source.queues.clear();
            source.queued_count = 0;
            source.next_flush = None;
            cleared_sources.push(id);
        }
        if !cleared_sources.is_empty() {
            self.retries
                .retain(|retry| !cleared_sources.contains(&retry.source_id));
            self.eviction_order
                .retain(|id| !cleared_sources.contains(id));
            for id in cleared_sources {
                self.gc_source(id);
            }
        }
    }

    fn evict_oldest_report(&mut self) -> bool {
        while let Some(source_id) = self.eviction_order.pop_front() {
            let Some(source) = self.sources.get_mut(&source_id) else {
                continue;
            };
            let oldest_endpoint = source
                .queues
                .iter()
                .filter_map(|(ep, q)| q.front().map(|r| (ep.clone(), r.queued_at)))
                .min_by_key(|(_, at)| *at)
                .map(|(ep, _)| ep);
            let Some(endpoint) = oldest_endpoint else {
                continue;
            };
            if let Some(queue) = source.queues.get_mut(&endpoint)
                && queue.pop_front().is_some()
            {
                if queue.is_empty() {
                    source.queues.remove(&endpoint);
                }
                source.queued_count = source.queued_count.saturating_sub(1);
                if source.queued_count == 0 {
                    source.next_flush = None;
                }
                self.total_queued = self.total_queued.saturating_sub(1);
                return true;
            }
        }
        false
    }

    fn flush_source(&mut self, source_id: ReportingSourceId, deps: &UploadDeps) {
        let Some(source) = self.sources.get_mut(&source_id) else {
            return;
        };
        source.next_flush = None;
        if source.queues.is_empty() {
            return;
        }
        let drained: Vec<(String, VecDeque<PendingReport>)> = source.queues.drain().collect();
        self.total_queued = self.total_queued.saturating_sub(source.queued_count);
        source.queued_count = 0;

        let origin_serialized = source.origin_serialized.clone();
        let trusted = source.trusted.clone();

        for (endpoint_name, queue) in drained {
            if queue.is_empty() {
                continue;
            }
            let Some(endpoint_url) = source.endpoints.get(&endpoint_name).cloned() else {
                continue;
            };
            let reports: Vec<PendingReport> = queue.into_iter().collect();
            source.in_flight = source.in_flight.saturating_add(1);
            spawn_upload(
                source_id,
                endpoint_name,
                endpoint_url,
                origin_serialized.clone(),
                trusted.clone(),
                self.user_agent.clone(),
                0,
                reports,
                deps.clone(),
            );
        }
    }

    fn dispatch_retry(&mut self, retry: ScheduledRetry, deps: &UploadDeps) {
        let Some(source) = self.sources.get_mut(&retry.source_id) else {
            return;
        };
        let Some(endpoint_url) = source.endpoints.get(&retry.endpoint).cloned() else {
            self.gc_source(retry.source_id);
            return;
        };
        let origin_serialized = source.origin_serialized.clone();
        let trusted = source.trusted.clone();
        source.in_flight = source.in_flight.saturating_add(1);
        spawn_upload(
            retry.source_id,
            retry.endpoint,
            endpoint_url,
            origin_serialized,
            trusted,
            self.user_agent.clone(),
            retry.attempt,
            retry.reports,
            deps.clone(),
        );
    }

    fn on_upload_finished(
        &mut self,
        source_id: ReportingSourceId,
        endpoint: &str,
        attempt: u8,
        reports: Vec<PendingReport>,
        outcome: UploadOutcome,
    ) {
        let Some(source) = self.sources.get_mut(&source_id) else {
            return;
        };
        source.in_flight = source.in_flight.saturating_sub(1);

        match outcome {
            UploadOutcome::Delivered | UploadOutcome::PermanentFailure => {}
            UploadOutcome::EndpointGone => {
                source.endpoints.remove(endpoint);
                if let Some(dropped) = source.queues.remove(endpoint) {
                    let count = dropped.len();
                    source.queued_count = source.queued_count.saturating_sub(count);
                    self.total_queued = self.total_queued.saturating_sub(count);
                    if source.queued_count == 0 {
                        source.next_flush = None;
                    }
                }
                self.retries
                    .retain(|r| !(r.source_id == source_id && r.endpoint == endpoint));
            }
            UploadOutcome::TransientFailure => {
                if attempt < MAX_UPLOAD_RETRIES && source.endpoints.contains_key(endpoint) {
                    let next_attempt = attempt.saturating_add(1);
                    let factor = 1u32.checked_shl(u32::from(attempt)).unwrap_or(u32::MAX);
                    let delay = INITIAL_RETRY_BACKOFF.saturating_mul(factor);
                    let now = tokio::time::Instant::now();
                    self.retries.push(ScheduledRetry {
                        source_id,
                        endpoint: endpoint.to_owned(),
                        attempt: next_attempt,
                        due_at: now.checked_add(delay).unwrap_or(now),
                        reports,
                    });
                }
            }
        }
        self.gc_source(source_id);
    }

    fn gc_source(&mut self, source_id: ReportingSourceId) {
        let removable = self.sources.get(&source_id).is_some_and(|source| {
            source.destroyed
                && source.in_flight == 0
                && source.queues.is_empty()
                && !self.retries.iter().any(|r| r.source_id == source_id)
        });
        if removable {
            self.sources.remove(&source_id);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "self-contained background report upload task capturing batch and service handles"
)]
fn spawn_upload(
    source_id: ReportingSourceId,
    endpoint_name: String,
    endpoint_url: Url,
    origin_serialized: String,
    trusted: TrustedParams,
    user_agent: String,
    attempt: u8,
    reports: Vec<PendingReport>,
    deps: UploadDeps,
) {
    tokio::spawn(async move {
        let now = Instant::now();
        let payload = serialize_reports_batch(&reports, &user_agent, now);
        let outcome =
            send_batch_request(&deps, &endpoint_url, &origin_serialized, trusted, payload).await;
        let _ = deps
            .internal_tx
            .send(ReportingInternalEvent::UploadFinished {
                source_id,
                endpoint: endpoint_name,
                attempt,
                reports,
                outcome,
            })
            .await;
    });
}

async fn send_batch_request(
    deps: &UploadDeps,
    endpoint_url: &Url,
    origin_serialized: &str,
    trusted: TrustedParams,
    payload: String,
) -> UploadOutcome {
    let Ok(bounded_url) = protocol::BoundedUrl::try_new(endpoint_url.as_str()) else {
        return UploadOutcome::PermanentFailure;
    };
    let mut request = ResourceRequest::new(bounded_url, RequestDestination::Report);
    request.method = "POST".to_owned();
    request.mode = RequestMode::Cors;
    request.credentials = CredentialsMode::SameOrigin;
    request.redirect = RedirectMode::Follow;
    request.load_flags.disable_cache = true;
    request.initiator = Some(origin_serialized.to_owned());
    request.headers = vec![(
        "content-type".to_owned(),
        "application/reports+json".to_owned(),
    )];
    request.trusted = Some(trusted);

    let upload_body = UploadBody::from_parts(vec![UploadBodyPart::Bytes(Bytes::from(payload))]);
    let client_hints = ClientHintContext::default();

    match crate::url_loader::load(
        &deps.transport,
        &deps.cookies,
        &deps.cache,
        &deps.preflight_cache,
        &deps.transport_security,
        &deps.client_hints_config,
        &deps.clear_site_data_delegate,
        &deps.internal_tx,
        &client_hints,
        None,
        false,
        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
        &[],
        None,
        &request,
        upload_body,
        crate::Redirects::follow(),
    )
    .await
    {
        Ok(mut response) => {
            let status = response.head.status;
            response.body.discard();
            classify_http_status(status)
        }
        Err(err) => classify_net_error(err.code),
    }
}

fn spawn_csp_report_uri(req: CspReportUriRequest, deps: UploadDeps) {
    if !matches!(req.target_url.scheme(), "http" | "https") {
        return;
    }
    let Ok(bounded_url) = protocol::BoundedUrl::try_new(req.target_url.as_str()) else {
        return;
    };
    let origin_serialized = req.origin.ascii_serialization();
    tokio::spawn(async move {
        let mut request = ResourceRequest::new(bounded_url, RequestDestination::Report);
        request.method = "POST".to_owned();
        request.mode = RequestMode::NoCors;
        request.credentials = CredentialsMode::SameOrigin;
        request.redirect = RedirectMode::Error;
        request.referrer_policy = req.referrer_policy;
        request.load_flags.disable_cache = true;
        request.initiator = Some(origin_serialized);
        request.headers = vec![(
            "content-type".to_owned(),
            "application/csp-report".to_owned(),
        )];
        request.trusted = Some(req.trusted);

        let upload_body =
            UploadBody::from_parts(vec![UploadBodyPart::Bytes(Bytes::from(req.payload))]);
        let client_hints = ClientHintContext::default();

        if let Ok(mut response) = crate::url_loader::load(
            &deps.transport,
            &deps.cookies,
            &deps.cache,
            &deps.preflight_cache,
            &deps.transport_security,
            &deps.client_hints_config,
            &deps.clear_site_data_delegate,
            &deps.internal_tx,
            &client_hints,
            None,
            req.prohibits_mixed_security_contexts,
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            &[],
            None,
            &request,
            upload_body,
            crate::Redirects::follow(),
        )
        .await
        {
            response.body.discard();
        }
    });
}

/// Classifies an HTTP response status per W3C Reporting API §3.5.3.
#[must_use]
pub(crate) fn classify_http_status(status: u16) -> UploadOutcome {
    match status {
        200..=299 => UploadOutcome::Delivered,
        410 => UploadOutcome::EndpointGone,
        400..=499 => UploadOutcome::PermanentFailure,
        500..=599 => UploadOutcome::TransientFailure,
        _ => UploadOutcome::PermanentFailure,
    }
}

/// Classifies a transport / CORS error as permanent or transient.
#[must_use]
pub(crate) fn classify_net_error(code: NetErrorCode) -> UploadOutcome {
    match code {
        NetErrorCode::BlockedByClient
        | NetErrorCode::BlockedByMixedContent
        | NetErrorCode::InvalidUrl
        | NetErrorCode::UnknownUrlScheme
        | NetErrorCode::Aborted => UploadOutcome::PermanentFailure,
        _ => UploadOutcome::TransientFailure,
    }
}

/// Encodes a `TestReportBody` (`{"message":"..."}`) as a JSON object string.
#[must_use]
pub fn encode_test_report_body(message: &str) -> String {
    let mut out = String::with_capacity(message.len().saturating_add(16));
    out.push_str(r#"{"message":"#);
    push_json_string(&mut out, message);
    out.push('}');
    out
}

/// Serializes a non-empty batch of pending reports into W3C Reporting API
/// `application/reports+json` wire format.
pub(crate) fn serialize_reports_batch(
    reports: &[PendingReport],
    user_agent: &str,
    now: Instant,
) -> String {
    let mut out = String::new();
    out.push('[');
    for (idx, report) in reports.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let age_ms = u64::try_from(now.saturating_duration_since(report.queued_at).as_millis())
            .unwrap_or(u64::MAX);
        out.push_str(r#"{"age":"#);
        out.push_str(&age_ms.to_string());
        out.push_str(r#","type":"#);
        push_json_string(&mut out, &report.report_type);
        out.push_str(r#","url":"#);
        push_json_string(&mut out, &report.url);
        out.push_str(r#","user_agent":"#);
        push_json_string(&mut out, user_agent);
        out.push_str(r#","body":"#);
        out.push_str(&report.body_json);
        out.push('}');
    }
    out.push(']');
    out
}

/// Writes a RFC 8259 JSON string literal into `out`.
pub(crate) fn push_json_string(out: &mut String, text: &str) {
    site::reporting::push_json_string(out, text);
}

/// Basic structural guard that `body_json` is bounded and shaped as a JSON
/// object (`{...}`).
fn is_valid_json_object_slice(body_json: &str) -> bool {
    let trimmed = body_json.trim();
    !trimmed.is_empty()
        && body_json.len() <= MAX_REPORT_BODY_JSON_BYTES
        && trimmed.starts_with('{')
        && trimmed.ends_with('}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_string_escapes_quotes_backslashes_and_controls() {
        let mut out = String::new();
        push_json_string(&mut out, "a\"b\\c\nd\re\tf\x08g\x0ch\x01i");
        assert_eq!(out, r#""a\"b\\c\nd\re\tf\bg\fh\u0001i""#);
    }

    #[test]
    fn serialize_batch_formats_reports_json_array() {
        let start = Instant::now();
        let now = start + Duration::from_millis(42);
        let reports = vec![
            PendingReport {
                report_type: "test".to_owned(),
                url: "https://example.test/page".to_owned(),
                body_json: encode_test_report_body("hi \"world\""),
                queued_at: start,
            },
            PendingReport {
                report_type: "csp-violation".to_owned(),
                url: "https://example.test/page".to_owned(),
                body_json: r#"{"blockedURL":"https://evil.test/"}"#.to_owned(),
                queued_at: now,
            },
        ];
        let json = serialize_reports_batch(&reports, "Machopo/0.1", now);
        assert_eq!(
            json,
            r#"[{"age":42,"type":"test","url":"https://example.test/page","user_agent":"Machopo/0.1","body":{"message":"hi \"world\""}},{"age":0,"type":"csp-violation","url":"https://example.test/page","user_agent":"Machopo/0.1","body":{"blockedURL":"https://evil.test/"}}]"#
        );
    }

    #[test]
    fn classify_http_status_matches_reporting_spec() {
        assert_eq!(classify_http_status(200), UploadOutcome::Delivered);
        assert_eq!(classify_http_status(204), UploadOutcome::Delivered);
        assert_eq!(classify_http_status(410), UploadOutcome::EndpointGone);
        assert_eq!(classify_http_status(400), UploadOutcome::PermanentFailure);
        assert_eq!(classify_http_status(404), UploadOutcome::PermanentFailure);
        assert_eq!(classify_http_status(500), UploadOutcome::TransientFailure);
        assert_eq!(classify_http_status(503), UploadOutcome::TransientFailure);
    }

    #[test]
    fn classify_net_error_distinguishes_permanent_and_transient() {
        assert_eq!(
            classify_net_error(NetErrorCode::BlockedByClient),
            UploadOutcome::PermanentFailure
        );
        assert_eq!(
            classify_net_error(NetErrorCode::BlockedByMixedContent),
            UploadOutcome::PermanentFailure
        );
        assert_eq!(
            classify_net_error(NetErrorCode::InvalidUrl),
            UploadOutcome::PermanentFailure
        );
        assert_eq!(
            classify_net_error(NetErrorCode::ConnectionRefused),
            UploadOutcome::TransientFailure
        );
        assert_eq!(
            classify_net_error(NetErrorCode::TimedOut),
            UploadOutcome::TransientFailure
        );
    }
}
