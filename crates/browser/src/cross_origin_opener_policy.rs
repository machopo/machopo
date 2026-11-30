//! Whether a top-level navigation's document takes a browsing context group
//! of its own, as its responses' `Cross-Origin-Opener-Policy` and the
//! document it replaces have it (Chromium's
//! `CrossOriginOpenerPolicyStatus`; HTML's COOP enforcement result).

use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use protocol::sandbox::SandboxFlags;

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
pub(crate) fn of_response(
    url: &str,
    headers: &[(String, String)],
) -> (CrossOriginOpenerPolicy, url::Origin) {
    match url::Url::parse(url) {
        Ok(url) => (
            net::cross_origin_opener_policy::of_response(&url, headers),
            url.origin(),
        ),
        Err(_) => (
            CrossOriginOpenerPolicy::UnsafeNone,
            url::Origin::new_opaque(),
        ),
    }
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
    current_origin: url::Origin,
    /// It navigates away from the frame's initial empty document.
    from_initial_empty: bool,
    swap: bool,
}

impl CrossOriginOpenerPolicyStatus {
    /// A navigation from a document of `origin` with `policy` (the frame's
    /// initial empty document, if `from_initial_empty`).
    pub(crate) fn new(
        policy: CrossOriginOpenerPolicy,
        origin: url::Origin,
        from_initial_empty: bool,
    ) -> Self {
        Self {
            current: policy,
            current_origin: origin,
            from_initial_empty,
            swap: false,
        }
    }

    /// A response of `origin` with `policy` came (Chromium's
    /// `EnforceCOOP`): it is compared with the one before, and is the one
    /// the next is compared with.
    pub(crate) fn response(&mut self, policy: CrossOriginOpenerPolicy, origin: url::Origin) {
        self.swap |= requires_swap(
            self.current,
            &self.current_origin,
            self.from_initial_empty,
            policy,
            &origin,
        );
        self.current = policy;
        self.current_origin = origin;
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
}
