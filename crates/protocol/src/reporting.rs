//! W3C Reporting API v1 wire payloads exchanged between Browser and Renderer
//! (Chromium's `network.mojom.NetworkContext::QueueReport` and
//! `blink.mojom.ReportingObserver::Notify`).

use serde::{Deserialize, Serialize};

use crate::{BoundedString, MaxWireLen};

/// Maximum UTF-8 byte length of a reporting endpoint name on the wire.
pub const MAX_ENDPOINT_NAME_BYTES: usize = site::reporting::MAX_ENDPOINT_NAME_BYTES;
/// Maximum UTF-8 byte length of a report `type` string on the wire.
pub const MAX_REPORT_TYPE_BYTES: usize = site::reporting::MAX_REPORT_TYPE_BYTES;
/// Maximum UTF-8 byte length of a stripped report `url` on the wire.
pub const MAX_REPORT_URL_BYTES: usize = site::reporting::MAX_REPORT_URL_BYTES;
/// Maximum UTF-8 byte length of a serialized JSON report body on the wire.
pub const MAX_REPORT_BODY_JSON_BYTES: usize = site::reporting::MAX_REPORT_BODY_JSON_BYTES;

pub type BoundedEndpointName = BoundedString<MAX_ENDPOINT_NAME_BYTES>;
pub type BoundedReportType = BoundedString<MAX_REPORT_TYPE_BYTES>;
pub type BoundedReportUrl = BoundedString<MAX_REPORT_URL_BYTES>;
pub type BoundedReportBodyJson = BoundedString<MAX_REPORT_BODY_JSON_BYTES>;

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

/// Typed body of a browser-originated report delivered to a renderer's
/// `ReportingObserver`s (Chromium's `blink::ReportBody`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum WireReportBody {
    /// W3C Reporting API §6 WebDriver `generate_test_report` (`type: "test"`).
    Test { message: BoundedReportBodyJson },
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
            assert!(ReportTarget::IS_FULLY_BOUNDED);
            assert!(WireQueuedReport::MAX_WIRE_LEN <= crate::bounded::MAX_MESSAGE_WIRE_LEN);
            assert!(WireDeliveredReport::MAX_WIRE_LEN <= crate::bounded::MAX_MESSAGE_WIRE_LEN);
        }
    }
}
