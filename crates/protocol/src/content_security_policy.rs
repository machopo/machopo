//! Bounded wire types for Content Security Policy IPC (Chromium's
//! `network::mojom::ContentSecurityPolicy`, of which this carries what its
//! `header` does: the policy's text, how it was delivered, and what `'self'`
//! is for it).
//!
//! A policy crosses as its text, and the side that gets it parses it again
//! with `site::csp`, the parser the sender used: both read the same policy
//! from it, and the text is one bounded field where the parsed policy would
//! be four nested lists.
//!
//! What can't be carried is never just left out: that would allow what the
//! policy refuses. An enforced policy past a limit crosses as
//! [`WireContentSecurityPolicies::and_deny_all`], and the receiver adds the
//! policy that refuses everything.

use serde::{Deserialize, Serialize};
use site::csp::{
    Delivery, Disposition, MAX_POLICIES, MAX_POLICY_TEXT_BYTES, MAX_SELF_HOST_BYTES,
    MAX_SELF_SCHEME_BYTES, Policy, SelfSource,
};

use crate::{BoundedString, BoundedVec, MaxWireLen};

/// One policy: its text as it was delivered, and the three things its
/// parser is told beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireContentSecurityPolicy {
    pub text: BoundedString<MAX_POLICY_TEXT_BYTES>,
    /// `Content-Security-Policy-Report-Only`'s: it refuses nothing.
    pub report_only: bool,
    /// A `<meta>`'s, not a header's.
    pub from_meta: bool,
    /// What `'self'` is: the scheme, host and port of the URL the policy's
    /// response came from, which a document that inherits it doesn't
    /// change. An empty scheme is none.
    pub self_scheme: BoundedString<MAX_SELF_SCHEME_BYTES>,
    pub self_host: BoundedString<MAX_SELF_HOST_BYTES>,
    pub self_port: Option<u16>,
}

impl WireContentSecurityPolicy {
    /// `policy` for the wire; none for one whose text is past the limit.
    fn from_site(policy: &Policy) -> Option<Self> {
        let own = policy.self_source();
        Some(Self {
            text: BoundedString::try_new(policy.text()).ok()?,
            report_only: policy.disposition() == Disposition::Report,
            from_meta: policy.delivery() == Delivery::Meta,
            self_scheme: BoundedString::try_new(own.scheme()).ok()?,
            self_host: BoundedString::try_new(own.host()).ok()?,
            self_port: own.port(),
        })
    }

    /// The policy, parsed again.
    fn to_site(&self) -> Policy {
        Policy::parse(
            self.text.as_str(),
            if self.report_only {
                Disposition::Report
            } else {
                Disposition::Enforce
            },
            if self.from_meta {
                Delivery::Meta
            } else {
                Delivery::Header
            },
            &SelfSource::new(
                self.self_scheme.as_str(),
                self.self_host.as_str(),
                self.self_port,
            ),
        )
    }
}

/// A document's or a worker's policies, as `CommitNavigation` and a worker's
/// start carry them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, MaxWireLen)]
pub struct WireContentSecurityPolicies {
    pub policies: BoundedVec<WireContentSecurityPolicy, MAX_POLICIES>,
    /// An enforced policy couldn't be carried (its text too long, or more
    /// policies than fit): the receiver has the policy that refuses
    /// everything in its place.
    pub and_deny_all: bool,
}

impl WireContentSecurityPolicies {
    /// `policies` for the wire. The browser keeps a document's within the
    /// limits (`site::csp::fit`), so all of them fit; one that doesn't is
    /// stood for by [`Self::and_deny_all`] if it is enforced, and left out
    /// if it only reports.
    pub fn from_site(policies: &[Policy]) -> Self {
        let mut wire = Self::default();
        for policy in policies {
            let enforced = policy.disposition() == Disposition::Enforce;
            let carried = Self::carry(&mut wire.policies, policy);
            wire.and_deny_all |= enforced && !carried;
        }
        wire
    }

    /// Whether `policy` was added to `policies`.
    fn carry(
        policies: &mut BoundedVec<WireContentSecurityPolicy, MAX_POLICIES>,
        policy: &Policy,
    ) -> bool {
        WireContentSecurityPolicy::from_site(policy)
            .is_some_and(|policy| policies.try_push(policy).is_ok())
    }

    /// The policies, each parsed again as the sender parsed it, and the one
    /// that refuses everything after them if one couldn't be carried.
    pub fn to_site(&self) -> Vec<Policy> {
        let mut policies: Vec<Policy> = self
            .policies
            .iter()
            .map(WireContentSecurityPolicy::to_site)
            .collect();
        if self.and_deny_all {
            policies.push(site::csp::deny_all(&SelfSource::new("", "", None)));
        }
        policies
    }
}

const _: () = assert!(WireContentSecurityPolicies::IS_FULLY_BOUNDED);
const _: () =
    assert!(WireContentSecurityPolicies::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);

#[cfg(test)]
mod tests {
    use site::csp::{Directive, fit, of_headers};

    use super::*;

    fn own() -> SelfSource {
        SelfSource::new("https", "a.example", Some(8443))
    }

    fn response(pairs: &[(&str, &str)]) -> Vec<Policy> {
        let headers: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        of_headers(&own(), &headers)
    }

    fn parse(text: &str, disposition: Disposition, delivery: Delivery) -> Policy {
        Policy::parse(text, disposition, delivery, &own())
    }

    /// A policy of `length` bytes of text.
    fn of_length(length: usize, disposition: Disposition) -> Policy {
        let text = format!("img-src {}", "a".repeat(length - "img-src ".len()));
        parse(&text, disposition, Delivery::Header)
    }

    fn crossed(wire: &WireContentSecurityPolicies) -> WireContentSecurityPolicies {
        let mut bytes = Vec::new();
        ipc::codec::encode(wire, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        ipc::codec::decode(&bytes, &mut ipc::codec::NoRegions).unwrap()
    }

    /// Whether `policy` refuses every image, script, base URL and form.
    fn refuses_everything(policy: &Policy) -> bool {
        policy.disposition() == Disposition::Enforce
            && [
                Directive::ImgSrc,
                Directive::ScriptSrcElem,
                Directive::BaseUri,
                Directive::FormAction,
            ]
            .into_iter()
            .all(|directive| {
                policy
                    .governing(directive)
                    .is_some_and(|governing| governing.list.to_string() == "'none'")
            })
    }

    /// What the browser keeps for a document crosses and is the same
    /// policies on the other side: text, disposition, delivery, `'self'`.
    #[test]
    fn policies_cross_as_their_text_and_parse_the_same() {
        let kept: Vec<Policy> = fit(
            response(&[
                (
                    "content-security-policy",
                    "img-src 'self' https://b.example; nonsense",
                ),
                (
                    "content-security-policy-report-only",
                    "script-src 'nonce-abc'",
                ),
            ]),
            MAX_POLICIES,
        )
        .unwrap()
        .policies
        .into_iter()
        .map(Policy::without_errors)
        .collect();
        let mut sent = kept.clone();
        sent.push(parse(
            "img-src 'none'; sandbox",
            Disposition::Enforce,
            Delivery::Meta,
        ));
        let wire = WireContentSecurityPolicies::from_site(&sent);
        assert!(!wire.and_deny_all);
        assert_eq!(wire.policies.len(), 3);
        let got = crossed(&wire).to_site();
        assert_eq!(got.len(), 3);
        for (got, sent) in got.iter().zip(&sent) {
            assert_eq!(got.text(), sent.text());
            assert_eq!(got.disposition(), sent.disposition());
            assert_eq!(got.delivery(), sent.delivery());
            // `'self'` is the sender's, not the receiver's to work out.
            assert_eq!(got.self_source(), &own());
        }
        let [enforced, reported, meta] = got.as_slice() else {
            panic!("three policies");
        };
        assert_eq!(enforced.disposition(), Disposition::Enforce);
        assert_eq!(enforced.delivery(), Delivery::Header);
        assert_eq!(
            enforced.value(Directive::ImgSrc),
            Some("'self' https://b.example")
        );
        assert_eq!(reported.disposition(), Disposition::Report);
        assert_eq!(reported.value(Directive::ScriptSrc), Some("'nonce-abc'"));
        // A `<meta>`'s is parsed as one: its `sandbox` doesn't count.
        assert_eq!(meta.delivery(), Delivery::Meta);
        assert_eq!(meta.value(Directive::Sandbox), None);
        assert_eq!(meta.value(Directive::ImgSrc), Some("'none'"));
        // The receiver's parse tells what the browser's did, which the
        // browser dropped.
        assert!(kept.iter().all(|policy| policy.errors().is_empty()));
        assert_eq!(enforced.errors().len(), 1);
    }

    /// No policies cross as none, and nothing is refused.
    #[test]
    fn no_policies_cross_as_none() {
        let wire = WireContentSecurityPolicies::from_site(&[]);
        assert_eq!(wire, WireContentSecurityPolicies::default());
        assert!(crossed(&wire).to_site().is_empty());
    }

    /// An enforced policy too long to carry is stood for by the policy that
    /// refuses everything; a report-only one is left out.
    #[test]
    fn a_policy_too_long_to_carry_is_never_just_left_out() {
        let fits = of_length(MAX_POLICY_TEXT_BYTES, Disposition::Enforce);
        let wire = WireContentSecurityPolicies::from_site(std::slice::from_ref(&fits));
        assert!(!wire.and_deny_all);
        let got = wire.to_site();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text(), fits.text());

        let kept = parse("img-src 'self'", Disposition::Enforce, Delivery::Header);
        let wire = WireContentSecurityPolicies::from_site(&[
            kept.clone(),
            of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Enforce),
        ]);
        assert!(wire.and_deny_all);
        let got = crossed(&wire).to_site();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text(), kept.text());
        assert!(!refuses_everything(&got[0]));
        assert!(refuses_everything(&got[1]));

        let wire = WireContentSecurityPolicies::from_site(&[
            kept.clone(),
            of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Report),
        ]);
        assert!(!wire.and_deny_all);
        assert_eq!(wire.to_site().len(), 1);

        // Whatever comes after it: one that is carried doesn't take the
        // refusal back.
        let wire = WireContentSecurityPolicies::from_site(&[
            of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Enforce),
            kept.clone(),
            of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Report),
        ]);
        assert!(wire.and_deny_all);
        let got = crossed(&wire).to_site();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text(), kept.text());
        assert!(refuses_everything(&got[1]));
    }

    /// More policies than fit: an enforced one more is stood for by the
    /// policy that refuses everything, a report-only one more is left out.
    #[test]
    fn policies_past_the_room_are_never_just_left_out() {
        let enforced = || parse("img-src 'self'", Disposition::Enforce, Delivery::Header);
        let reported = || parse("img-src 'self'", Disposition::Report, Delivery::Header);
        let full: Vec<Policy> = (0..MAX_POLICIES).map(|_| enforced()).collect();
        let wire = WireContentSecurityPolicies::from_site(&full);
        assert!(!wire.and_deny_all);
        assert_eq!(wire.policies.len(), MAX_POLICIES);

        let mut reports_more = full.clone();
        reports_more.push(reported());
        let wire = WireContentSecurityPolicies::from_site(&reports_more);
        assert!(!wire.and_deny_all);
        assert_eq!(wire.to_site().len(), MAX_POLICIES);

        let mut one_more = full;
        one_more.push(enforced());
        let wire = WireContentSecurityPolicies::from_site(&one_more);
        assert!(wire.and_deny_all);
        let got = wire.to_site();
        assert_eq!(got.len(), MAX_POLICIES + 1);
        assert!(!refuses_everything(&got[MAX_POLICIES - 1]));
        assert!(refuses_everything(&got[MAX_POLICIES]));
    }

    /// The longest policies there can be, as many as there can be, encode
    /// to the bound the type says.
    #[test]
    fn the_most_policies_encode_to_the_bound() {
        let host = "a".repeat(MAX_SELF_HOST_BYTES);
        let scheme = "s".repeat(MAX_SELF_SCHEME_BYTES);
        let longest: Vec<Policy> = (0..MAX_POLICIES)
            .map(|_| {
                Policy::parse(
                    &"a".repeat(MAX_POLICY_TEXT_BYTES),
                    Disposition::Report,
                    Delivery::Meta,
                    &SelfSource::new(&scheme, &host, Some(u16::MAX)),
                )
            })
            .collect();
        let mut wire = WireContentSecurityPolicies::from_site(&longest);
        wire.and_deny_all = true;
        assert_eq!(wire.policies.len(), MAX_POLICIES);
        let mut bytes = Vec::new();
        ipc::codec::encode(&wire, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        assert_eq!(bytes.len(), WireContentSecurityPolicies::MAX_WIRE_LEN);
    }
}
