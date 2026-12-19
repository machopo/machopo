//! Whether a top-level navigation's document takes a browsing context group
//! of its own, as its responses' `Cross-Origin-Opener-Policy` and the
//! document it replaces have it (Chromium's
//! `CrossOriginOpenerPolicyStatus`; HTML's COOP enforcement result).

use net::cross_origin_opener_policy::{CrossOriginOpenerPolicy, OpenerPolicy};
use protocol::sandbox::SandboxFlags;
use site::reporting::{
    CoopNavigationReportFields, CoopReportType, ReportDisposition, ReportingEndpoint,
};

/// The opener policy of a popup's initial `about:blank`, its opener's
/// document of `opener_origin` in a top-level document of `top_origin`
/// with `top_policy`: the top-level document's if the opener is of its
/// origin, else none (HTML's "create a new browsing context and
/// document": "If creator's origin is same origin with creator's relevant
/// settings object's top-level origin, then set document's opener policy
/// to creator's browsing context's top-level browsing context's active
/// document's opener policy").
pub(crate) fn popup_opener_policy(
    opener_origin: &url::Origin,
    top_origin: &url::Origin,
    top_policy: CrossOriginOpenerPolicy,
) -> CrossOriginOpenerPolicy {
    if opener_origin == top_origin {
        top_policy
    } else {
        CrossOriginOpenerPolicy::UnsafeNone
    }
}

/// Whether a window a document of `opener_origin` opens, in a top-level
/// document of `top_origin` with `top_policy`, is opened with no opener and
/// no name: `same-origin`'s (and `same-origin-plus-COEP`'s) documents of
/// another origin (its cross-origin iframes) open theirs so (HTML's rules for choosing a navigable: "In the
/// presence of an opener policy, nested documents that are cross-origin
/// with their top-level browsing context's active document always set
/// noopener to true"; Chromium's `CoopSuppressOpener`).
pub(crate) fn suppresses_opener(
    opener_origin: &url::Origin,
    top_origin: &url::Origin,
    top_policy: CrossOriginOpenerPolicy,
) -> bool {
    matches!(
        top_policy,
        CrossOriginOpenerPolicy::SameOrigin | CrossOriginOpenerPolicy::SameOriginPlusCoep
    ) && opener_origin != top_origin
}

/// Whether a top-level frame sandboxed by `sandbox` (a popup's, from its
/// opener) is refused a document with `policy`: any but none (Chromium's
/// `SanitizeResponse`, `kCoopSandboxedIFrameCannotNavigateToCoopPage`:
/// "This ensures a COOP document does not inherit any property from an
/// opener").
pub(crate) fn refuses_sandboxed(sandbox: SandboxFlags, policy: CrossOriginOpenerPolicy) -> bool {
    policy != CrossOriginOpenerPolicy::UnsafeNone && sandbox != SandboxFlags::NONE
}

/// The opener policy and origin of a top-level document's response at
/// `url` with `headers` (an unparsable URL's: opaque, none).
#[cfg(test)]
pub(crate) fn of_response(
    url: &str,
    headers: &[(String, String)],
) -> (CrossOriginOpenerPolicy, url::Origin) {
    let (full, origin) = of_response_full(url, headers);
    (full.value, origin)
}

/// The full enforced and report-only opener policy (including `report-to`
/// endpoints) and origin of a top-level document's response at `url` with
/// `headers`.
pub(crate) fn of_response_full(
    url: &str,
    headers: &[(String, String)],
) -> (OpenerPolicy, url::Origin) {
    match url::Url::parse(url) {
        Ok(url) => (
            net::cross_origin_opener_policy::of_response_full(&url, headers),
            url.origin(),
        ),
        Err(_) => (OpenerPolicy::default(), url::Origin::new_opaque()),
    }
}

/// Where a COOP navigation report is delivered: either an already-registered
/// live document reporting source or an uncommitted response's parsed
/// `Reporting-Endpoints`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoopReportDestination {
    LiveSource(net::ReportingSourceId),
    ResponseEndpoints {
        origin: url::Origin,
        url: url::Url,
        endpoints: Vec<ReportingEndpoint>,
    },
}

/// One COOP navigation breakage report produced by
/// [`CrossOriginOpenerPolicyStatus::on_response`] for the browser to queue
/// into `ReportingService` (never delivered to `ReportingObserver`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoopPendingReport {
    pub(crate) destination: CoopReportDestination,
    pub(crate) endpoint: String,
    pub(crate) url: String,
    pub(crate) fields: CoopNavigationReportFields,
}

/// Initial state of a top-level navigation's outgoing document for COOP
/// enforcement and navigation reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoopNavigationStart {
    pub(crate) policy: OpenerPolicy,
    pub(crate) origin: url::Origin,
    /// Stripped URL of the outgoing document (or opener's top-level document
    /// for a popup's initial navigation).
    pub(crate) url: String,
    pub(crate) reporting_source: Option<net::ReportingSourceId>,
    pub(crate) from_initial_empty: bool,
    /// Whether the browsing context group currently holds at least one other
    /// top-level window whose connection would be severed by a BCG swap.
    pub(crate) has_other_windows_in_bcg: bool,
    /// Stripped initial URL requested for this navigation (used for
    /// cross-origin `nextResponseURL` when initiated by the outgoing origin).
    pub(crate) initial_url: String,
    /// Origin of the frame that initiated this navigation (`None` for
    /// browser-initiated navigations).
    pub(crate) initiator_origin: Option<url::Origin>,
}

/// Parsed response state for one hop (redirect or final response) fed into
/// [`CrossOriginOpenerPolicyStatus::on_response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoopStepInput {
    pub(crate) policy: OpenerPolicy,
    pub(crate) origin: url::Origin,
    /// Stripped URL of this response.
    pub(crate) url: String,
    /// Post-`Referrer-Policy` effective referrer sent for this hop (`""` when
    /// none).
    pub(crate) referrer: String,
    /// Parsed `Reporting-Endpoints` from this response when it carries a COOP
    /// `report-to` endpoint.
    pub(crate) destination: Option<CoopReportDestination>,
}

/// Whether a document of `destination_origin` with the policy
/// `destination`, in place of one of `initiator_origin` with `initiator`
/// (its initial empty document, if `from_initial_empty`), must be in
/// another browsing context group (Chromium's
/// `ShouldSwapBrowsingInstanceForCrossOriginOpenerPolicy`). As Chromium has
/// it, not HTML in one case: from `noopener-allow-popups` to `unsafe-none`,
/// not from the initial empty document, HTML switches and Chromium doesn't.
pub(crate) fn requires_swap(
    initiator: CrossOriginOpenerPolicy,
    initiator_origin: &url::Origin,
    from_initial_empty: bool,
    destination: CrossOriginOpenerPolicy,
    destination_origin: &url::Origin,
) -> bool {
    use CrossOriginOpenerPolicy::{
        NoopenerAllowPopups, SameOrigin, SameOriginAllowPopups, SameOriginPlusCoep, UnsafeNone,
    };
    // An opaque origin is the same as no other (`url::Origin`'s equality:
    // an opaque one is equal only to itself).
    let same_origin = initiator_origin == destination_origin;
    match (initiator, destination) {
        (UnsafeNone, UnsafeNone) => false,
        (UnsafeNone, _) => true,
        // A popup's first navigation stays with its opener.
        (SameOriginAllowPopups, UnsafeNone) => !from_initial_empty,
        (SameOriginAllowPopups, SameOriginAllowPopups) => !same_origin,
        (SameOriginAllowPopups, _) => true,
        (NoopenerAllowPopups, UnsafeNone) => false,
        (NoopenerAllowPopups, NoopenerAllowPopups) => from_initial_empty || !same_origin,
        (NoopenerAllowPopups, _) => true,
        // `same-origin-plus-COEP` (a cross-origin isolated group) is
        // `same-origin` and its embedder policy: of the same value alone.
        (SameOrigin | SameOriginPlusCoep, destination) => destination != initiator || !same_origin,
    }
}

/// A top-level navigation's policy so far (Chromium's
/// `CrossOriginOpenerPolicyStatus`): the document it replaces', then each
/// of its responses' in turn, redirects' too; any step that requires a
/// swap makes the whole navigation swap ("Any mismatch in COOP during any
/// step of the redirect chain will result in the whole navigation
/// requiring a BrowsingInstance swap").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CrossOriginOpenerPolicyStatus {
    current: CrossOriginOpenerPolicy,
    current_endpoint: Option<String>,
    current_ro: CrossOriginOpenerPolicy,
    current_ro_endpoint: Option<String>,
    current_origin: url::Origin,
    current_url: String,
    current_destination: Option<CoopReportDestination>,
    /// It navigates away from the frame's initial empty document.
    from_initial_empty: bool,
    has_other_windows_in_bcg: bool,
    initial_url: String,
    initiator_origin: Option<url::Origin>,
    is_first_hop: bool,
    swap: bool,
}

impl CrossOriginOpenerPolicyStatus {
    /// A navigation from a document of `origin` with `policy` (the frame's
    /// initial empty document, if `from_initial_empty`), without reporting
    /// context (used by unit tests of the COOP swap table).
    #[cfg(test)]
    pub(crate) fn new(
        policy: CrossOriginOpenerPolicy,
        origin: url::Origin,
        from_initial_empty: bool,
    ) -> Self {
        Self::new_with_reporting(CoopNavigationStart {
            policy: OpenerPolicy {
                value: policy,
                ..OpenerPolicy::default()
            },
            origin,
            url: String::new(),
            reporting_source: None,
            from_initial_empty,
            has_other_windows_in_bcg: false,
            initial_url: String::new(),
            initiator_origin: None,
        })
    }

    /// Starts COOP enforcement and navigation reporting tracking for a
    /// top-level navigation.
    pub(crate) fn new_with_reporting(start: CoopNavigationStart) -> Self {
        Self {
            current: start.policy.value,
            current_endpoint: start.policy.reporting_endpoint,
            current_ro: start.policy.report_only_value,
            current_ro_endpoint: start.policy.report_only_reporting_endpoint,
            current_origin: start.origin,
            current_url: start.url,
            current_destination: start
                .reporting_source
                .map(CoopReportDestination::LiveSource),
            from_initial_empty: start.from_initial_empty,
            has_other_windows_in_bcg: start.has_other_windows_in_bcg,
            initial_url: start.initial_url,
            initiator_origin: start.initiator_origin,
            is_first_hop: true,
            swap: false,
        }
    }

    /// A response of `origin` with `policy` came (Chromium's
    /// `EnforceCOOP`): it is compared with the one before, and is the one
    /// the next is compared with.
    pub(crate) fn response(&mut self, policy: CrossOriginOpenerPolicy, origin: url::Origin) {
        let _ = self.on_response(CoopStepInput {
            policy: OpenerPolicy {
                value: policy,
                ..OpenerPolicy::default()
            },
            origin,
            url: String::new(),
            referrer: String::new(),
            destination: None,
        });
    }

    /// Evaluates one navigation hop (redirect or final response) against the
    /// previous step's enforced and report-only COOP policies (Chromium's
    /// `CrossOriginOpenerPolicyStatus::EnforceCOOP`), updating swap state and
    /// returning any `navigation-from-response` / `navigation-to-response`
    /// reports to queue.
    pub(crate) fn on_response(&mut self, next: CoopStepInput) -> Vec<CoopPendingReport> {
        let enforced_swap = requires_swap(
            self.current,
            &self.current_origin,
            self.from_initial_empty,
            next.policy.value,
            &next.origin,
        );
        let both_ro_swap = requires_swap(
            self.current_ro,
            &self.current_origin,
            self.from_initial_empty,
            next.policy.report_only_value,
            &next.origin,
        );
        let prev_ro_vs_next_enforced_swap = requires_swap(
            self.current_ro,
            &self.current_origin,
            self.from_initial_empty,
            next.policy.value,
            &next.origin,
        );
        let prev_enforced_vs_next_ro_swap = requires_swap(
            self.current,
            &self.current_origin,
            self.from_initial_empty,
            next.policy.report_only_value,
            &next.origin,
        );

        self.swap |= enforced_swap;

        let mut reports = Vec::new();
        if self.has_other_windows_in_bcg {
            let same_origin = self.current_origin == next.origin;
            let next_response_url = if same_origin {
                next.url.clone()
            } else if self.is_first_hop
                && self.initiator_origin.as_ref() == Some(&self.current_origin)
            {
                self.initial_url.clone()
            } else {
                String::new()
            };
            let previous_response_url = if same_origin {
                self.current_url.clone()
            } else {
                String::new()
            };

            if enforced_swap {
                if let (Some(destination), Some(endpoint)) = (
                    self.current_destination.clone(),
                    self.current_endpoint.clone(),
                ) {
                    reports.push(CoopPendingReport {
                        destination,
                        endpoint,
                        url: self.current_url.clone(),
                        fields: CoopNavigationReportFields {
                            report_type: CoopReportType::NavigationFromResponse,
                            disposition: ReportDisposition::Enforce,
                            effective_policy: self.current.as_str().to_owned(),
                            next_response_url: Some(next_response_url.clone()),
                            previous_response_url: None,
                            referrer: None,
                        },
                    });
                }
                if let (Some(destination), Some(endpoint)) = (
                    next.destination.clone(),
                    next.policy.reporting_endpoint.clone(),
                ) {
                    reports.push(CoopPendingReport {
                        destination,
                        endpoint,
                        url: next.url.clone(),
                        fields: CoopNavigationReportFields {
                            report_type: CoopReportType::NavigationToResponse,
                            disposition: ReportDisposition::Enforce,
                            effective_policy: next.policy.value.as_str().to_owned(),
                            next_response_url: None,
                            previous_response_url: Some(previous_response_url.clone()),
                            referrer: Some(next.referrer.clone()),
                        },
                    });
                }
            }

            if both_ro_swap
                && prev_ro_vs_next_enforced_swap
                && let (Some(destination), Some(endpoint)) = (
                    self.current_destination.clone(),
                    self.current_ro_endpoint.clone(),
                )
            {
                reports.push(CoopPendingReport {
                    destination,
                    endpoint,
                    url: self.current_url.clone(),
                    fields: CoopNavigationReportFields {
                        report_type: CoopReportType::NavigationFromResponse,
                        disposition: ReportDisposition::Reporting,
                        effective_policy: self.current_ro.as_str().to_owned(),
                        next_response_url: Some(next_response_url),
                        previous_response_url: None,
                        referrer: None,
                    },
                });
            }

            if both_ro_swap
                && prev_enforced_vs_next_ro_swap
                && let (Some(destination), Some(endpoint)) = (
                    next.destination.clone(),
                    next.policy.report_only_reporting_endpoint.clone(),
                )
            {
                reports.push(CoopPendingReport {
                    destination,
                    endpoint,
                    url: next.url.clone(),
                    fields: CoopNavigationReportFields {
                        report_type: CoopReportType::NavigationToResponse,
                        disposition: ReportDisposition::Reporting,
                        effective_policy: next.policy.report_only_value.as_str().to_owned(),
                        next_response_url: None,
                        previous_response_url: Some(previous_response_url),
                        referrer: Some(next.referrer),
                    },
                });
            }
        }

        self.current = next.policy.value;
        self.current_endpoint = next.policy.reporting_endpoint;
        self.current_ro = next.policy.report_only_value;
        self.current_ro_endpoint = next.policy.report_only_reporting_endpoint;
        self.current_origin = next.origin;
        self.current_url = next.url;
        self.current_destination = next.destination;
        self.is_first_hop = false;

        reports
    }

    /// The navigation is refused in a way that swaps anyway: a sandboxed
    /// popup's to a document with a policy (Chromium's `SanitizeResponse`,
    /// "to avoid certain opener+error pages exploits").
    pub(crate) fn force_swap(&mut self) {
        self.swap = true;
    }

    /// An error page commits in the navigation's place: of no policy and a
    /// new opaque origin (Chromium's `ComputePoliciesToCommitForError` and
    /// `EnforceCOOP` with `url::Origin()`), compared as a response is.
    pub(crate) fn error_page(&mut self) {
        self.response(
            CrossOriginOpenerPolicy::UnsafeNone,
            url::Origin::new_opaque(),
        );
    }

    /// Whether the navigation's document goes in a browsing context group
    /// of its own.
    pub(crate) fn requires_swap(&self) -> bool {
        self.swap
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CrossOriginOpenerPolicy::{
        NoopenerAllowPopups, SameOrigin, SameOriginAllowPopups, SameOriginPlusCoep, UnsafeNone,
    };

    fn origin(url: &str) -> url::Origin {
        url::Url::parse(url).unwrap().origin()
    }

    const ALL: [CrossOriginOpenerPolicy; 5] = [
        UnsafeNone,
        SameOriginAllowPopups,
        SameOrigin,
        SameOriginPlusCoep,
        NoopenerAllowPopups,
    ];

    /// Chromium's table, cell by cell: `[initiator][destination]` for the
    /// same origin and for another, not from the initial empty document
    /// and from it.
    #[test]
    fn chromiums_table() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        // (same origin, not initial), (other origin, not initial),
        // (same origin, initial), (other origin, initial)
        let expected = |initiator, destination| -> [bool; 4] {
            match (initiator, destination) {
                (UnsafeNone, UnsafeNone) => [false; 4],
                (UnsafeNone, _) => [true; 4],
                (SameOriginAllowPopups, UnsafeNone) => [true, true, false, false],
                (SameOriginAllowPopups, SameOriginAllowPopups) => [false, true, false, true],
                (SameOriginAllowPopups, _) => [true; 4],
                (SameOrigin, SameOrigin) => [false, true, false, true],
                (SameOrigin, _) => [true; 4],
                (SameOriginPlusCoep, SameOriginPlusCoep) => [false, true, false, true],
                (SameOriginPlusCoep, _) => [true; 4],
                (NoopenerAllowPopups, UnsafeNone) => [false; 4],
                (NoopenerAllowPopups, NoopenerAllowPopups) => [false, true, true, true],
                (NoopenerAllowPopups, _) => [true; 4],
            }
        };
        for initiator in ALL {
            for destination in ALL {
                let got = [
                    requires_swap(initiator, &a, false, destination, &a),
                    requires_swap(initiator, &a, false, destination, &b),
                    requires_swap(initiator, &a, true, destination, &a),
                    requires_swap(initiator, &a, true, destination, &b),
                ];
                assert_eq!(
                    got,
                    expected(initiator, destination),
                    "{initiator:?} to {destination:?}"
                );
            }
        }
    }

    #[test]
    fn an_opaque_origin_is_no_others() {
        let opaque = url::Origin::new_opaque();
        assert!(requires_swap(
            SameOrigin,
            &opaque,
            false,
            SameOrigin,
            &url::Origin::new_opaque()
        ));
        assert!(!requires_swap(
            SameOrigin,
            &opaque,
            false,
            SameOrigin,
            &opaque.clone()
        ));
    }

    #[test]
    fn a_redirects_step_swaps_the_whole_navigation() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        // Through a `same-origin` redirect and back to `unsafe-none`: each
        // step swaps, though the first and last don't differ.
        let mut status = CrossOriginOpenerPolicyStatus::new(UnsafeNone, a.clone(), false);
        status.response(SameOrigin, b.clone());
        status.response(UnsafeNone, a.clone());
        assert!(status.requires_swap());
        // Each step is compared with the one before, not with where the
        // navigation started: `same-origin` to `same-origin` of the same
        // origin doesn't swap, though the document it replaces is
        // `unsafe-none`'s.
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOrigin, a.clone(), false);
        status.response(SameOrigin, a.clone());
        status.response(SameOrigin, a.clone());
        assert!(!status.requires_swap());
        let mut status = CrossOriginOpenerPolicyStatus::new(UnsafeNone, a.clone(), false);
        status.response(UnsafeNone, b.clone());
        status.response(UnsafeNone, a.clone());
        assert!(!status.requires_swap());
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOrigin, a.clone(), false);
        status.response(SameOrigin, a.clone());
        status.response(SameOrigin, b.clone());
        assert!(status.requires_swap());
        // A `same-origin-allow-popups` page's popup through a page of none
        // to one of `same-origin-allow-popups` of the redirect's origin:
        // none to it swaps, though the page that opened it has the same.
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOriginAllowPopups, a, true);
        status.response(UnsafeNone, b.clone());
        assert!(!status.requires_swap());
        status.response(SameOriginAllowPopups, b);
        assert!(status.requires_swap());
    }

    #[test]
    fn a_popups_first_navigation_is_from_its_initial_empty_document() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        // `same-origin-allow-popups`' popup, inheriting it, keeps its
        // opener on its first navigation to a page with no policy...
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOriginAllowPopups, a.clone(), true);
        status.response(UnsafeNone, b.clone());
        assert!(!status.requires_swap());
        // ...through redirects too, each from the initial empty document.
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOriginAllowPopups, a.clone(), true);
        status.response(UnsafeNone, a.clone());
        status.response(UnsafeNone, b.clone());
        assert!(!status.requires_swap());
        // Not on a later one.
        let mut status = CrossOriginOpenerPolicyStatus::new(SameOriginAllowPopups, a, false);
        status.response(UnsafeNone, b);
        assert!(status.requires_swap());
    }

    #[test]
    fn a_popup_has_its_openers_top_level_policy_if_of_its_origin() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        for policy in ALL {
            assert_eq!(popup_opener_policy(&a, &a, policy), policy);
            assert_eq!(popup_opener_policy(&b, &a, policy), UnsafeNone);
        }
        let opaque = url::Origin::new_opaque();
        assert_eq!(popup_opener_policy(&opaque, &a, SameOrigin), UnsafeNone);
    }

    #[test]
    fn same_origins_frames_of_another_origin_open_windows_with_no_opener() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        assert!(suppresses_opener(&b, &a, SameOrigin));
        assert!(suppresses_opener(
            &url::Origin::new_opaque(),
            &a,
            SameOrigin
        ));
        assert!(!suppresses_opener(&a, &a, SameOrigin), "its own origin's");
        assert!(suppresses_opener(&b, &a, SameOriginPlusCoep));
        assert!(!suppresses_opener(&a, &a, SameOriginPlusCoep));
        for policy in [UnsafeNone, SameOriginAllowPopups, NoopenerAllowPopups] {
            assert!(!suppresses_opener(&b, &a, policy), "{policy:?}");
        }
    }

    #[test]
    fn a_sandboxed_frame_is_refused_any_policy_but_none() {
        let sandboxed = SandboxFlags::POPUPS;
        assert!(!refuses_sandboxed(sandboxed, UnsafeNone));
        for policy in [SameOriginAllowPopups, SameOrigin, NoopenerAllowPopups] {
            assert!(refuses_sandboxed(sandboxed, policy), "{policy:?}");
            assert!(!refuses_sandboxed(SandboxFlags::NONE, policy), "{policy:?}");
        }
    }

    #[test]
    fn a_responses_policy_is_a_secure_contexts() {
        let headers = [(
            "cross-origin-opener-policy".to_owned(),
            "same-origin".to_owned(),
        )];
        assert_eq!(
            of_response("https://a.example/x", &headers),
            (SameOrigin, origin("https://a.example/"))
        );
        assert_eq!(of_response("http://a.example/x", &headers).0, UnsafeNone);
        let (policy, unparsable) = of_response("not a url", &headers);
        assert_eq!(policy, UnsafeNone);
        assert!(!unparsable.is_tuple());
    }

    #[test]
    fn a_forced_swap_stays() {
        let a = origin("https://a.example/");
        let mut status = CrossOriginOpenerPolicyStatus::new(UnsafeNone, a.clone(), false);
        status.force_swap();
        status.response(UnsafeNone, a);
        assert!(status.requires_swap());
    }

    fn resp_dest(url: &str, ep_name: &str) -> CoopReportDestination {
        let parsed = url::Url::parse(url).unwrap();
        CoopReportDestination::ResponseEndpoints {
            origin: parsed.origin(),
            url: parsed,
            endpoints: vec![ReportingEndpoint {
                name: ep_name.to_owned(),
                url: url::Url::parse("https://collector.example/report").unwrap(),
            }],
        }
    }

    #[test]
    fn coop_reporting_four_reports_and_ro_matching_suppression() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        let src_a = net::ReportingSourceId(1);

        // Cross-origin popup with both enforced and report-only COOP -> 4 reports.
        let mut status = CrossOriginOpenerPolicyStatus::new_with_reporting(CoopNavigationStart {
            policy: OpenerPolicy {
                value: SameOriginAllowPopups,
                reporting_endpoint: Some("from-ep".to_owned()),
                report_only_value: SameOriginPlusCoep,
                report_only_reporting_endpoint: Some("from-ro".to_owned()),
            },
            origin: a.clone(),
            url: "https://a.example/opener".to_owned(),
            reporting_source: Some(src_a),
            from_initial_empty: true,
            has_other_windows_in_bcg: true,
            initial_url: "https://b.example/popup".to_owned(),
            initiator_origin: Some(a.clone()),
        });
        let reports = status.on_response(CoopStepInput {
            policy: OpenerPolicy {
                value: SameOriginAllowPopups,
                reporting_endpoint: Some("to-ep".to_owned()),
                report_only_value: SameOriginPlusCoep,
                report_only_reporting_endpoint: Some("to-ro".to_owned()),
            },
            origin: b.clone(),
            url: "https://b.example/popup".to_owned(),
            referrer: "https://a.example/".to_owned(),
            destination: Some(resp_dest("https://b.example/popup", "to-ep")),
        });
        assert!(status.requires_swap());
        assert_eq!(reports.len(), 4);
        assert_eq!(reports[0].endpoint, "from-ep");
        assert_eq!(reports[0].fields.disposition, ReportDisposition::Enforce);
        assert_eq!(
            reports[0].fields.next_response_url.as_deref(),
            Some("https://b.example/popup")
        );
        assert_eq!(reports[1].endpoint, "to-ep");
        assert_eq!(reports[1].fields.disposition, ReportDisposition::Enforce);
        assert_eq!(reports[1].fields.previous_response_url.as_deref(), Some(""));
        assert_eq!(
            reports[1].fields.referrer.as_deref(),
            Some("https://a.example/")
        );
        assert_eq!(reports[2].endpoint, "from-ro");
        assert_eq!(reports[2].fields.disposition, ReportDisposition::Reporting);
        assert_eq!(reports[2].fields.effective_policy, "same-origin-plus-coep");
        assert_eq!(reports[3].endpoint, "to-ro");
        assert_eq!(reports[3].fields.disposition, ReportDisposition::Reporting);
        assert_eq!(reports[3].fields.effective_policy, "same-origin-plus-coep");

        // Same-origin enforced `same-origin-plus-coep` -> report-only `same-origin-plus-coep`:
        // enforced swaps (sends from-ep), but prev.enforced == next.ro suppresses next's RO report!
        let mut status = CrossOriginOpenerPolicyStatus::new_with_reporting(CoopNavigationStart {
            policy: OpenerPolicy {
                value: SameOriginPlusCoep,
                reporting_endpoint: Some("from-ep".to_owned()),
                report_only_value: UnsafeNone,
                report_only_reporting_endpoint: None,
            },
            origin: a.clone(),
            url: "https://a.example/opener".to_owned(),
            reporting_source: Some(src_a),
            from_initial_empty: true,
            has_other_windows_in_bcg: true,
            initial_url: "https://a.example/popup".to_owned(),
            initiator_origin: Some(a.clone()),
        });
        let reports = status.on_response(CoopStepInput {
            policy: OpenerPolicy {
                value: UnsafeNone,
                reporting_endpoint: None,
                report_only_value: SameOriginPlusCoep,
                report_only_reporting_endpoint: Some("to-ro".to_owned()),
            },
            origin: a.clone(),
            url: "https://a.example/popup".to_owned(),
            referrer: "https://a.example/".to_owned(),
            destination: Some(resp_dest("https://a.example/popup", "to-ro")),
        });
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].endpoint, "from-ep");
        assert_eq!(reports[0].fields.disposition, ReportDisposition::Enforce);

        // Alone in BCG (`has_other_windows_in_bcg == false`): zero reports even on swap.
        let mut alone = CrossOriginOpenerPolicyStatus::new_with_reporting(CoopNavigationStart {
            policy: OpenerPolicy {
                value: SameOrigin,
                reporting_endpoint: Some("from-ep".to_owned()),
                ..OpenerPolicy::default()
            },
            origin: a,
            url: "https://a.example/".to_owned(),
            reporting_source: Some(src_a),
            from_initial_empty: false,
            has_other_windows_in_bcg: false,
            initial_url: "https://b.example/".to_owned(),
            initiator_origin: None,
        });
        let reports = alone.on_response(CoopStepInput {
            policy: OpenerPolicy {
                value: UnsafeNone,
                reporting_endpoint: Some("to-ep".to_owned()),
                ..OpenerPolicy::default()
            },
            origin: b,
            url: "https://b.example/".to_owned(),
            referrer: String::new(),
            destination: Some(resp_dest("https://b.example/", "to-ep")),
        });
        assert!(alone.requires_swap());
        assert!(reports.is_empty());
    }

    #[test]
    fn coop_redirect_chain_emits_to_and_from_reports_for_redirect_hop() {
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        let mut status = CrossOriginOpenerPolicyStatus::new_with_reporting(CoopNavigationStart {
            policy: OpenerPolicy::default(),
            origin: a.clone(),
            url: "https://a.example/opener".to_owned(),
            reporting_source: None,
            from_initial_empty: true,
            has_other_windows_in_bcg: true,
            initial_url: "https://b.example/redir".to_owned(),
            initiator_origin: Some(a.clone()),
        });
        let hop1 = status.on_response(CoopStepInput {
            policy: OpenerPolicy {
                value: SameOrigin,
                reporting_endpoint: Some("hop-ep".to_owned()),
                ..OpenerPolicy::default()
            },
            origin: b,
            url: "https://b.example/redir".to_owned(),
            referrer: "https://a.example/".to_owned(),
            destination: Some(resp_dest("https://b.example/redir", "hop-ep")),
        });
        assert_eq!(hop1.len(), 1);
        assert_eq!(hop1[0].endpoint, "hop-ep");
        assert_eq!(
            hop1[0].fields.report_type,
            CoopReportType::NavigationToResponse
        );
        assert_eq!(hop1[0].fields.previous_response_url.as_deref(), Some(""));

        let hop2 = status.on_response(CoopStepInput {
            policy: OpenerPolicy::default(),
            origin: a,
            url: "https://a.example/final".to_owned(),
            referrer: "https://a.example/".to_owned(),
            destination: None,
        });
        assert_eq!(hop2.len(), 1);
        assert_eq!(hop2[0].endpoint, "hop-ep");
        assert_eq!(
            hop2[0].fields.report_type,
            CoopReportType::NavigationFromResponse
        );
        assert_eq!(hop2[0].fields.effective_policy, "same-origin");
        assert_eq!(hop2[0].fields.next_response_url.as_deref(), Some(""));
    }
}
