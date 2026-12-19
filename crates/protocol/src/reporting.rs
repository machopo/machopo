//! W3C Reporting API v1 wire payloads exchanged between Browser and Renderer
//! (Chromium's `network.mojom.NetworkContext::QueueReport` and
//! `blink.mojom.ReportingObserver::Notify`).

use serde::{Deserialize, Serialize};

use crate::bounded::truncate_utf8_bytes;
use crate::{BoundedString, MaxWireLen};

/// Maximum UTF-8 byte length of a reporting endpoint name on the wire.
pub const MAX_ENDPOINT_NAME_BYTES: usize = site::reporting::MAX_ENDPOINT_NAME_BYTES;
/// Maximum UTF-8 byte length of a report `type` string on the wire.
pub const MAX_REPORT_TYPE_BYTES: usize = site::reporting::MAX_REPORT_TYPE_BYTES;
/// Maximum UTF-8 byte length of a stripped report `url` on the wire.
pub const MAX_REPORT_URL_BYTES: usize = site::reporting::MAX_REPORT_URL_BYTES;
/// Maximum UTF-8 byte length of a serialized JSON report body on the wire.
pub const MAX_REPORT_BODY_JSON_BYTES: usize = site::reporting::MAX_REPORT_BODY_JSON_BYTES;
/// Maximum UTF-8 byte length of a serialized CSP policy text on the wire.
pub const MAX_CSP_POLICY_BYTES: usize = site::csp::MAX_POLICY_TEXT_BYTES;
/// Maximum UTF-8 byte length of a CSP violation script/style sample on the wire.
pub const MAX_CSP_SAMPLE_BYTES: usize = 256;

pub type BoundedEndpointName = BoundedString<MAX_ENDPOINT_NAME_BYTES>;
pub type BoundedReportType = BoundedString<MAX_REPORT_TYPE_BYTES>;
pub type BoundedReportUrl = BoundedString<MAX_REPORT_URL_BYTES>;
pub type BoundedReportBodyJson = BoundedString<MAX_REPORT_BODY_JSON_BYTES>;
pub type BoundedCspPolicy = BoundedString<MAX_CSP_POLICY_BYTES>;
pub type BoundedCspSample = BoundedString<MAX_CSP_SAMPLE_BYTES>;

/// Renderer-supplied report payload queued for delivery to a named reporting
/// endpoint on the loader's reporting source.
///
/// Always wrapped in [`crate::Unverified`] on the wire; the browser ignores
/// any renderer claim about endpoints or storage partitions and looks up the
/// authoritative reporting source from `loader`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireQueuedReport {
    pub endpoint: BoundedEndpointName,
    pub report_type: BoundedReportType,
    pub url: BoundedReportUrl,
    pub body_json: BoundedReportBodyJson,
}

/// Which execution context in the target renderer receives a browser-originated
/// report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ReportTarget {
    Frame(crate::LocalFrameToken),
    Worker(crate::WorkerToken),
}

/// Wire body of a browser-originated CSP violation report delivered to a
/// renderer's `ReportingObserver`s (e.g., report-only `frame-ancestors`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireCspViolationBody {
    pub document_url: BoundedReportUrl,
    pub referrer: BoundedReportUrl,
    pub blocked_url: BoundedReportUrl,
    pub effective_directive: BoundedReportType,
    pub original_policy: BoundedCspPolicy,
    pub source_file: Option<BoundedReportUrl>,
    pub sample: BoundedCspSample,
    pub report_only: bool,
    pub status_code: u16,
    pub line_number: Option<u32>,
    pub column_number: Option<u32>,
}

impl WireCspViolationBody {
    /// Builds a wire body from structured CSP report fields, truncating any
    /// over-limit UTF-8 fields on a char boundary so serialization cannot fail.
    #[must_use]
    pub fn from_fields(fields: &site::csp::CspViolationReportFields) -> Self {
        Self {
            document_url: bounded_truncated(&fields.document_url),
            referrer: bounded_truncated(&fields.referrer),
            blocked_url: bounded_truncated(&fields.blocked_url),
            effective_directive: bounded_truncated(&fields.effective_directive),
            original_policy: bounded_truncated(&fields.original_policy),
            source_file: fields.source_file.as_deref().map(bounded_truncated),
            sample: bounded_truncated(&fields.sample),
            report_only: fields.disposition == site::csp::Disposition::Report,
            status_code: fields.status_code,
            line_number: fields.line_number,
            column_number: fields.column_number,
        }
    }

    /// Converts this wire body back into structured CSP report fields.
    #[must_use]
    pub fn to_fields(&self) -> site::csp::CspViolationReportFields {
        site::csp::CspViolationReportFields {
            document_url: self.document_url.as_str().to_owned(),
            referrer: self.referrer.as_str().to_owned(),
            blocked_url: self.blocked_url.as_str().to_owned(),
            effective_directive: self.effective_directive.as_str().to_owned(),
            original_policy: self.original_policy.as_str().to_owned(),
            source_file: self.source_file.as_ref().map(|s| s.as_str().to_owned()),
            sample: self.sample.as_str().to_owned(),
            disposition: if self.report_only {
                site::csp::Disposition::Report
            } else {
                site::csp::Disposition::Enforce
            },
            status_code: self.status_code,
            line_number: self.line_number,
            column_number: self.column_number,
        }
    }
}

fn bounded_truncated<const MAX: usize>(s: &str) -> BoundedString<MAX> {
    BoundedString::try_new(truncate_utf8_bytes(s, MAX)).unwrap_or_default()
}

/// Wire subtype of a COEP violation report (`corp`, `navigation`, or
/// `worker initialization`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WireCoepReportType {
    Corp,
    Navigation,
    WorkerInitialization,
}

impl WireCoepReportType {
    #[must_use]
    pub const fn from_site(kind: site::reporting::CoepReportType) -> Self {
        match kind {
            site::reporting::CoepReportType::Corp => Self::Corp,
            site::reporting::CoepReportType::Navigation => Self::Navigation,
            site::reporting::CoepReportType::WorkerInitialization => Self::WorkerInitialization,
        }
    }

    #[must_use]
    pub const fn to_site(self) -> site::reporting::CoepReportType {
        match self {
            Self::Corp => site::reporting::CoepReportType::Corp,
            Self::Navigation => site::reporting::CoepReportType::Navigation,
            Self::WorkerInitialization => site::reporting::CoepReportType::WorkerInitialization,
        }
    }
}

/// Wire body of a browser-originated COEP violation report delivered to a
/// renderer's `ReportingObserver`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireCoepReportBody {
    pub report_type: WireCoepReportType,
    pub blocked_url: BoundedReportUrl,
    pub destination: Option<BoundedReportType>,
    pub report_only: bool,
}

impl WireCoepReportBody {
    /// Builds a wire body from structured COEP report fields, truncating any
    /// over-limit UTF-8 fields on a char boundary so serialization cannot fail.
    #[must_use]
    pub fn from_fields(fields: &site::reporting::CoepReportFields) -> Self {
        Self {
            report_type: WireCoepReportType::from_site(fields.report_type),
            blocked_url: bounded_truncated(&fields.blocked_url),
            destination: fields.destination.as_deref().map(bounded_truncated),
            report_only: fields.disposition == site::reporting::ReportDisposition::Reporting,
        }
    }

    /// Converts this wire body back into structured COEP report fields.
    #[must_use]
    pub fn to_fields(&self) -> site::reporting::CoepReportFields {
        site::reporting::CoepReportFields {
            report_type: self.report_type.to_site(),
            blocked_url: self.blocked_url.as_str().to_owned(),
            destination: self.destination.as_ref().map(|d| d.as_str().to_owned()),
            disposition: if self.report_only {
                site::reporting::ReportDisposition::Reporting
            } else {
                site::reporting::ReportDisposition::Enforce
            },
        }
    }
}

/// Typed body of a browser-originated report delivered to a renderer's
/// `ReportingObserver`s (Chromium's `blink::ReportBody`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WireReportBody {
    /// W3C Reporting API §6 WebDriver `generate_test_report` (`type: "test"`).
    Test { message: BoundedReportBodyJson },
    /// W3C CSP3 `CSPViolationReportBody` (`type: "csp-violation"`).
    CspViolation(Box<WireCspViolationBody>),
    /// HTML COEP violation `COEPReportBody` (`type: "coep"`).
    Coep(Box<WireCoepReportBody>),
}

/// A browser-originated report delivered to a frame's or worker's
/// `ReportingObserver`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireDeliveredReport {
    pub report_type: BoundedReportType,
    pub url: BoundedReportUrl,
    pub body: WireReportBody,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reporting_wire_types_are_fully_bounded() {
        const {
            assert!(WireQueuedReport::IS_FULLY_BOUNDED);
            assert!(WireDeliveredReport::IS_FULLY_BOUNDED);
            assert!(WireCspViolationBody::IS_FULLY_BOUNDED);
            assert!(WireCoepReportType::IS_FULLY_BOUNDED);
            assert!(WireCoepReportBody::IS_FULLY_BOUNDED);
            assert!(ReportTarget::IS_FULLY_BOUNDED);
            assert!(WireQueuedReport::MAX_WIRE_LEN <= crate::bounded::MAX_MESSAGE_WIRE_LEN);
            assert!(WireDeliveredReport::MAX_WIRE_LEN <= crate::bounded::MAX_MESSAGE_WIRE_LEN);
        }
        let fields = site::csp::CspViolationReportFields {
            document_url: "https://a.test/page".to_owned(),
            referrer: String::new(),
            blocked_url: "https://b.test/img.png".to_owned(),
            effective_directive: "img-src".to_owned(),
            original_policy: "img-src 'none'".to_owned(),
            source_file: None,
            sample: String::new(),
            disposition: site::csp::Disposition::Report,
            status_code: 200,
            line_number: None,
            column_number: None,
        };
        let wire = WireCspViolationBody::from_fields(&fields);
        assert_eq!(wire.to_fields(), fields);

        let coep = site::reporting::CoepReportFields {
            report_type: site::reporting::CoepReportType::Corp,
            blocked_url: "https://b.test/sub.js".to_owned(),
            destination: Some("script".to_owned()),
            disposition: site::reporting::ReportDisposition::Reporting,
        };
        let wire_coep = WireCoepReportBody::from_fields(&coep);
        assert_eq!(wire_coep.to_fields(), coep);
    }
}
