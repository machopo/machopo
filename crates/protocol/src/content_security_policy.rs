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
    Blocked, Delivery, Directive, Disposition, MAX_POLICIES, MAX_POLICY_TEXT_BYTES,
    MAX_SELF_HOST_BYTES, MAX_SELF_SCHEME_BYTES, Policy, SelfSource, Violation,
};

use crate::{BoundedString, BoundedUrl, BoundedVec, MaxWireLen, truncate_utf8_bytes};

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

/// The policies a document's `<meta>` gave it, as its renderer tells the
/// browser (Chromium's `PolicyContainerHost::AddContentSecurityPolicies`):
/// their texts alone. That they are enforced and a `<meta>`'s, and what
/// `'self'` is for them, the browser says itself of the document it
/// committed: a renderer doesn't get to say a policy only reports.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, MaxWireLen)]
pub struct WireMetaContentSecurityPolicies {
    /// Each one policy's text (no comma).
    pub texts: BoundedVec<BoundedString<MAX_POLICY_TEXT_BYTES>, MAX_POLICIES>,
    /// The `<meta>`s gave more than a document carries: the renderer has
    /// the policy that refuses everything in their place, and so does the
    /// browser.
    pub and_deny_all: bool,
}

impl WireMetaContentSecurityPolicies {
    /// `texts` for the wire. The renderer keeps a document's within the
    /// limits, so all of them fit; one that doesn't is stood for by
    /// [`Self::and_deny_all`].
    pub fn new(texts: &[String], and_deny_all: bool) -> Self {
        let mut wire = Self {
            texts: BoundedVec::default(),
            and_deny_all,
        };
        for text in texts {
            let carried = BoundedString::try_new(text.as_str())
                .is_ok_and(|text| wire.texts.try_push(text).is_ok());
            wire.and_deny_all |= !carried;
        }
        wire
    }

    /// The policies of [`Self::texts`], each parsed as an enforced
    /// `<meta>`'s of a document whose `'self'` is `self_source`. None for
    /// a text that is more than one policy's: the renderer's parser
    /// splits them.
    pub fn to_site(&self, self_source: &SelfSource) -> Option<Vec<Policy>> {
        let mut policies = Vec::with_capacity(self.texts.len());
        for text in &self.texts {
            if text.as_str().contains(',') {
                return None;
            }
            policies.push(Policy::parse(
                text.as_str(),
                Disposition::Enforce,
                Delivery::Meta,
                self_source,
            ));
        }
        Some(policies)
    }
}

const _: () = assert!(WireMetaContentSecurityPolicies::IS_FULLY_BOUNDED);
const _: () =
    assert!(WireMetaContentSecurityPolicies::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);

const _: () = assert!(WireContentSecurityPolicies::IS_FULLY_BOUNDED);
const _: () =
    assert!(WireContentSecurityPolicies::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);

/// The most bytes of the name of the directive a violation names: longer
/// than any directive's.
const MAX_DIRECTIVE_NAME_BYTES: usize = 64;

/// The most bytes of a violation's console message: the directive's value
/// (at most a policy's text), the URL elided, and the notes after them.
pub const MAX_VIOLATION_MESSAGE_BYTES: usize = MAX_POLICY_TEXT_BYTES + 4 * 1024;

/// A violation the browser found of a policy it asked a request's
/// redirect of, as it followed it (Chromium's `network::mojom::
/// CSPViolation`): what the renderer tells of it, as it tells of one it
/// finds itself. The browser makes it with the renderer's function
/// (`site::csp::violations_of_request`), so the two say the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct WireCspViolation {
    /// `effectiveDirective`, by its name.
    pub effective_directive: BoundedString<MAX_DIRECTIVE_NAME_BYTES>,
    /// `originalPolicy`: the policy's text, cut at the bound (a header's
    /// may be longer than what a document carries).
    pub original_policy: BoundedString<MAX_POLICY_TEXT_BYTES>,
    /// Its policy only tells of what it would refuse.
    pub report_only: bool,
    /// The URL first asked for, which `blockedURI` is made of.
    pub blocked_url: BoundedUrl,
    /// What the console is told, cut at the bound.
    pub message: BoundedString<MAX_VIOLATION_MESSAGE_BYTES>,
    /// Whether `report-uri` targets from `original_policy` are active (false
    /// for `<meta>` policies or when `report-to` overrides `report-uri`).
    pub allow_report_uri: bool,
}

impl WireCspViolation {
    /// `violation` for the wire; none for one whose URL is past the bound,
    /// which no request the renderer made has, or that names no URL (inline
    /// content's, which only a renderer finds and tells).
    #[must_use]
    pub fn from_site(violation: &Violation) -> Option<Self> {
        Some(Self {
            effective_directive: BoundedString::try_new(violation.effective_directive.name())
                .ok()?,
            original_policy: BoundedString::try_new(truncate_utf8_bytes(
                &violation.original_policy,
                MAX_POLICY_TEXT_BYTES,
            ))
            .ok()?,
            report_only: violation.disposition == Disposition::Report,
            blocked_url: BoundedString::try_new(violation.blocked.url()?.as_str()).ok()?,
            message: BoundedString::try_new(truncate_utf8_bytes(
                &violation.message,
                MAX_VIOLATION_MESSAGE_BYTES,
            ))
            .ok()?,
            allow_report_uri: !violation.report_uris.is_empty(),
        })
    }

    /// The violation; none for one that names no directive or no URL,
    /// which the browser's never does.
    #[must_use]
    pub fn to_site(&self) -> Option<Violation> {
        let disposition = if self.report_only {
            Disposition::Report
        } else {
            Disposition::Enforce
        };
        let parsed = Policy::parse(
            self.original_policy.as_str(),
            disposition,
            Delivery::Header,
            &SelfSource::new("", "", None),
        );
        let report_to = parsed.report_to().map(str::to_owned);
        let report_uris = if self.allow_report_uri {
            parsed.effective_report_uris().to_vec()
        } else {
            Vec::new()
        };
        Some(Violation {
            effective_directive: Directive::from_name(self.effective_directive.as_str())?,
            original_policy: self.original_policy.as_str().to_owned(),
            disposition,
            blocked: Blocked::Url(url::Url::parse(self.blocked_url.as_str()).ok()?),
            sample: String::new(),
            message: self.message.as_str().to_owned(),
            report_to,
            report_uris,
        })
    }
}

/// The violations a request's redirect, or a sync load's redirects, are
/// told by: as many as a document's policies (each finds one at a
/// redirect).
pub type WireCspViolations = BoundedVec<WireCspViolation, MAX_POLICIES>;

const _: () = assert!(WireCspViolations::IS_FULLY_BOUNDED);
const _: () = assert!(WireCspViolations::MAX_WIRE_LEN < crate::bounded::MAX_MESSAGE_WIRE_LEN);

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

    /// A `<meta>`'s policies cross as their texts and are the browser's
    /// to parse: enforced, a `<meta>`'s, with the `'self'` it says.
    #[test]
    fn a_metas_policies_cross_as_texts_the_browser_parses() {
        let texts = ["img-src 'self'".to_owned(), "bogus; img-src *".to_owned()];
        let wire = WireMetaContentSecurityPolicies::new(&texts, false);
        let mut bytes = Vec::new();
        ipc::codec::encode(&wire, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        let got: WireMetaContentSecurityPolicies =
            ipc::codec::decode(&bytes, &mut ipc::codec::NoRegions).unwrap();
        assert_eq!(got, wire);
        assert!(!got.and_deny_all);
        let policies = got.to_site(&own()).expect("one policy each");
        assert_eq!(
            policies,
            [
                parse("img-src 'self'", Disposition::Enforce, Delivery::Meta),
                parse("bogus; img-src *", Disposition::Enforce, Delivery::Meta),
            ]
        );
        assert_eq!(policies[0].self_source(), &own());
        // Nothing given: nothing, and not everything refused.
        let none = WireMetaContentSecurityPolicies::new(&[], false);
        assert_eq!(none, WireMetaContentSecurityPolicies::default());
        assert_eq!(none.to_site(&own()), Some(Vec::new()));
        assert!(WireMetaContentSecurityPolicies::new(&[], true).and_deny_all);
    }

    /// A text that is two policies' isn't one the renderer's parser
    /// leaves: the browser has none of them.
    #[test]
    fn a_metas_text_of_two_policies_is_refused() {
        let wire = WireMetaContentSecurityPolicies {
            texts: BoundedVec::try_new(vec![
                BoundedString::try_new("img-src *").unwrap(),
                BoundedString::try_new("img-src a.example, img-src b.example").unwrap(),
            ])
            .unwrap(),
            and_deny_all: false,
        };
        assert_eq!(wire.to_site(&own()), None);
    }

    /// What doesn't fit the wire is stood for by the flag: a text too
    /// long, a text past the count. The ones that fit still cross.
    #[test]
    fn a_metas_policies_past_the_wires_limits_say_everything_is_refused() {
        let long = "a".repeat(MAX_POLICY_TEXT_BYTES + 1);
        let fits = "a".repeat(MAX_POLICY_TEXT_BYTES);
        let wire = WireMetaContentSecurityPolicies::new(
            &[long, fits.clone(), "img-src *".to_owned()],
            false,
        );
        assert!(wire.and_deny_all);
        let texts: Vec<&str> = wire.texts.iter().map(BoundedString::as_str).collect();
        assert_eq!(texts, [fits.as_str(), "img-src *"]);

        let many = vec!["img-src *".to_owned(); MAX_POLICIES];
        let wire = WireMetaContentSecurityPolicies::new(&many, false);
        assert!(!wire.and_deny_all);
        assert_eq!(wire.texts.len(), MAX_POLICIES);
        let more = vec!["img-src *".to_owned(); MAX_POLICIES + 1];
        let wire = WireMetaContentSecurityPolicies::new(&more, false);
        assert!(wire.and_deny_all);
        assert_eq!(wire.texts.len(), MAX_POLICIES);
    }

    fn violation(policy: &str, url: &str, message: &str) -> Violation {
        Violation {
            effective_directive: Directive::ConnectSrc,
            original_policy: policy.to_owned(),
            disposition: Disposition::Report,
            blocked: Blocked::Url(url::Url::parse(url).unwrap()),
            sample: String::new(),
            message: message.to_owned(),
            report_to: None,
            report_uris: Vec::new(),
        }
    }

    /// A violation the browser found reaches the renderer as it was: its
    /// directive by name, its policy's text, whether it refused, its URL
    /// and its message.
    #[test]
    fn a_violation_crosses_as_it_is() {
        for disposition in [Disposition::Report, Disposition::Enforce] {
            let found = Violation {
                disposition,
                ..violation("connect-src 'self'", "https://a.example/x?y", "Refused.")
            };
            let wire = WireCspViolation::from_site(&found).unwrap();
            assert_eq!(wire.effective_directive.as_str(), "connect-src");
            assert_eq!(wire.report_only, disposition == Disposition::Report);
            assert_eq!(wire.to_site(), Some(found));
        }
    }

    /// A policy's text and a message past their bounds are cut there, at a
    /// character; a URL past its bound takes the violation with it, as no
    /// request the renderer made has one.
    #[test]
    fn a_violations_texts_are_cut_at_their_bounds_and_a_long_url_drops_it() {
        // 'é' is two bytes: one more puts the bound in the middle of one.
        let policy = format!("a{}", "é".repeat(MAX_POLICY_TEXT_BYTES / 2));
        let message = format!("a{}", "é".repeat(MAX_VIOLATION_MESSAGE_BYTES / 2));
        let wire = WireCspViolation::from_site(&violation(&policy, "https://a.example/", &message))
            .unwrap();
        assert_eq!(wire.original_policy.len(), MAX_POLICY_TEXT_BYTES - 1);
        assert!(policy.starts_with(wire.original_policy.as_str()));
        assert_eq!(wire.message.len(), MAX_VIOLATION_MESSAGE_BYTES - 1);
        assert!(message.starts_with(wire.message.as_str()));

        let at = format!("https://a.example/{}", "a".repeat(crate::MAX_URL_BYTES));
        let fits = &at[..crate::MAX_URL_BYTES];
        assert!(WireCspViolation::from_site(&violation("", fits, "")).is_some());
        assert_eq!(WireCspViolation::from_site(&violation("", &at, "")), None);
    }

    /// One that names inline content, not a URL, doesn't go: only a
    /// renderer finds those.
    #[test]
    fn an_inline_violation_doesnt_cross() {
        let inline = Violation {
            blocked: Blocked::Inline,
            ..violation("script-src 'none'", "https://a.example/", "")
        };
        assert_eq!(WireCspViolation::from_site(&inline), None);
    }

    /// One whose directive no policy has, or whose URL doesn't parse, is
    /// none: a browser sends neither.
    #[test]
    fn a_violation_of_no_directive_or_url_is_none() {
        let wire = WireCspViolation::from_site(&violation("", "https://a.example/", "")).unwrap();
        let unknown = WireCspViolation {
            effective_directive: BoundedString::try_new("connect-srcs").unwrap(),
            ..wire.clone()
        };
        assert_eq!(unknown.to_site(), None);
        let unparsed = WireCspViolation {
            blocked_url: BoundedString::try_new("not a url").unwrap(),
            ..wire
        };
        assert_eq!(unparsed.to_site(), None);
    }

    /// The longest of each of its parts encodes to the bound.
    #[test]
    fn the_longest_violation_encodes_to_the_bound() {
        let wire = WireCspViolation {
            effective_directive: BoundedString::try_new("a".repeat(MAX_DIRECTIVE_NAME_BYTES))
                .unwrap(),
            original_policy: BoundedString::try_new("a".repeat(MAX_POLICY_TEXT_BYTES)).unwrap(),
            report_only: true,
            blocked_url: BoundedString::try_new("a".repeat(crate::MAX_URL_BYTES)).unwrap(),
            message: BoundedString::try_new("a".repeat(MAX_VIOLATION_MESSAGE_BYTES)).unwrap(),
            allow_report_uri: true,
        };
        let mut bytes = Vec::new();
        ipc::codec::encode(&wire, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        assert_eq!(bytes.len(), WireCspViolation::MAX_WIRE_LEN);
    }

    /// The longest texts, as many as there can be, encode to the bound.
    #[test]
    fn the_most_meta_policies_encode_to_the_bound() {
        let texts = vec!["a".repeat(MAX_POLICY_TEXT_BYTES); MAX_POLICIES];
        let wire = WireMetaContentSecurityPolicies::new(&texts, true);
        let mut bytes = Vec::new();
        ipc::codec::encode(&wire, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        assert_eq!(bytes.len(), WireMetaContentSecurityPolicies::MAX_WIRE_LEN);
    }
}
