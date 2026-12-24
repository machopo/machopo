use super::*;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn self_of(text: &str) -> SelfSource {
    SelfSource::of_url(&url(text))
}

/// `value` as `img-src`'s list (one that takes every kind of source).
fn list(value: &str) -> SourceList {
    SourceList::parse(Directive::ImgSrc, value, &mut Vec::new())
}

fn allows(value: &str, target: &str, protected: &str) -> bool {
    list(value).allows_url(&url(target), &self_of(protected), false)
}

fn source(scheme: &str, host: &str, port: Option<Port>, path: &str, wildcard: bool) -> Source {
    Source {
        scheme: scheme.to_owned(),
        host: host.to_owned(),
        host_wildcard: wildcard,
        port,
        path: path.to_owned(),
    }
}

/// Chromium's tests' `Allow`: `self_scheme` empty for no `'self'`.
fn allow(source: &Source, target: &str, self_scheme: &str) -> bool {
    source_allows(source, &url(target), self_scheme, false)
}

fn policy(text: &str) -> Policy {
    Policy::parse(
        text,
        Disposition::Enforce,
        Delivery::Header,
        &self_of("https://a.example/"),
    )
}

fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// Each header's value split at commas into policies, at semicolons into
/// directives; names any case, the first of a name kept; a part of nothing
/// no policy; the enforced ones before the report-only ones.
#[test]
fn policies_and_directives_are_split() {
    let policies = of_response(
        &url("https://a.example/x"),
        &headers(&[
            (
                "content-security-policy-report-only",
                "frame-ancestors 'none'",
            ),
            (
                "content-security-policy",
                "Frame-Ancestors 'self'; frame-ancestors 'none' , script-src x;;",
            ),
            ("content-security-policy", " , \t,"),
            ("x-other", "frame-ancestors 'none'"),
        ]),
    );
    let read: Vec<_> = policies
        .iter()
        .map(|policy| {
            (
                policy.disposition(),
                policy.text(),
                policy.value(Directive::FrameAncestors),
                policy.value(Directive::ScriptSrc),
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            (
                Disposition::Enforce,
                "Frame-Ancestors 'self'; frame-ancestors 'none'",
                Some("'self'"),
                None
            ),
            (Disposition::Enforce, "script-src x;;", None, Some("x")),
            (
                Disposition::Report,
                "frame-ancestors 'none'",
                Some("'none'"),
                None
            ),
        ]
    );
    assert_eq!(
        policies[0].errors(),
        ["Ignoring duplicate Content-Security-Policy directive 'frame-ancestors'."]
    );
    assert!(policies.iter().all(|policy| {
        policy.delivery() == Delivery::Header
            && *policy.self_source() == self_of("https://a.example/")
    }));
}

/// A name that isn't a directive's, one with a character no name has, and
/// a value with one no value has, are left out and said so; the name of
/// the last counts as seen.
#[test]
fn what_isnt_a_directive_is_left_out() {
    let policy =
        policy("img_src x; nope y; allow z; img-src caf\u{e9}; img-src 'self'; default-src");
    assert_eq!(policy.value(Directive::ImgSrc), None);
    assert_eq!(policy.value(Directive::DefaultSrc), Some(""));
    let errors = policy.errors();
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert!(errors[0].starts_with(
        "The Content-Security-Policy directive name 'img_src' contains one or more invalid characters."
    ));
    assert_eq!(
        errors[1],
        "Unrecognized Content-Security-Policy directive 'nope'."
    );
    assert!(errors[2].starts_with("The 'allow' directive has been replaced with 'default-src'."));
    assert!(errors[3].starts_with(
        "The value for the Content-Security-Policy directive 'img-src' contains one or more invalid characters."
    ));
    assert_eq!(
        errors[4],
        "Ignoring duplicate Content-Security-Policy directive 'img-src'."
    );
    // A tab and a form feed are whitespace, not invalid.
    assert_eq!(
        self::policy("img-src\tx\x0Cy").value(Directive::ImgSrc),
        Some("x\x0Cy")
    );
}

/// A report-only policy takes no `sandbox` nor `upgrade-insecure-requests`;
/// a `<meta>`'s no `frame-ancestors`, `report-uri` nor `sandbox`.
#[test]
fn what_a_delivery_doesnt_take_is_left_out() {
    let text =
        "sandbox; upgrade-insecure-requests; frame-ancestors 'none'; report-uri /r; img-src x";
    let own = self_of("https://a.example/");
    let has = |policy: &Policy| -> Vec<&'static str> {
        Directive::ALL
            .into_iter()
            .filter(|directive| policy.value(*directive).is_some())
            .map(Directive::name)
            .collect()
    };
    let header = Policy::parse(text, Disposition::Enforce, Delivery::Header, &own);
    assert_eq!(
        has(&header),
        [
            "frame-ancestors",
            "img-src",
            "report-uri",
            "sandbox",
            "upgrade-insecure-requests"
        ]
    );
    assert!(header.errors().is_empty());
    let report = Policy::parse(text, Disposition::Report, Delivery::Header, &own);
    assert_eq!(has(&report), ["frame-ancestors", "img-src", "report-uri"]);
    assert_eq!(
        report.errors(),
        [
            "The Content Security Policy directive 'sandbox' is ignored when delivered in a report-only policy.",
            "The Content Security Policy directive 'upgrade-insecure-requests' is ignored when delivered in a report-only policy.",
        ]
    );
    let meta = Policy::parse(text, Disposition::Enforce, Delivery::Meta, &own);
    assert_eq!(has(&meta), ["img-src", "upgrade-insecure-requests"]);
    assert_eq!(
        meta.errors(),
        [
            "The Content Security Policy directive 'sandbox' is ignored when delivered via a <meta> element.",
            "The Content Security Policy directive 'frame-ancestors' is ignored when delivered via a <meta> element.",
            "The Content Security Policy directive 'report-uri' is ignored when delivered via a <meta> element.",
        ]
    );
}

#[test]
fn a_flag_directive_with_a_value_counts_and_says_so() {
    let policy = policy("upgrade-insecure-requests yes; block-all-mixed-content");
    assert_eq!(
        policy.value(Directive::UpgradeInsecureRequests),
        Some("yes")
    );
    assert_eq!(policy.value(Directive::BlockAllMixedContent), Some(""));
    assert_eq!(
        policy.errors(),
        [
            "The Content Security Policy directive 'upgrade-insecure-requests' should be empty, but was delivered with a value of 'yes'. The directive has been applied, and the value ignored."
        ]
    );
}

#[test]
fn every_directive_is_found_by_its_name() {
    for directive in Directive::ALL {
        assert_eq!(Directive::from_name(directive.name()), Some(directive));
        assert_eq!(
            Directive::from_name(&directive.name().to_ascii_uppercase()),
            Some(directive)
        );
    }
    assert_eq!(Directive::from_name("trusted-types"), None);
    assert_eq!(Directive::from_name(""), None);
}

/// The chain each directive falls back along, as Chromium's
/// `CSPFallbackDirective` gives it.
#[test]
fn a_directive_falls_back_along_its_chain() {
    let chain = |asked: Directive| -> Vec<&'static str> {
        let mut names = Vec::new();
        let mut at = Some(asked);
        while let Some(directive) = at {
            names.push(directive.name());
            at = directive.fallback(asked);
        }
        names
    };
    assert_eq!(chain(Directive::ImgSrc), ["img-src", "default-src"]);
    assert_eq!(
        chain(Directive::ScriptSrcElem),
        ["script-src-elem", "script-src", "default-src"]
    );
    assert_eq!(
        chain(Directive::ScriptSrcAttr),
        ["script-src-attr", "script-src", "default-src"]
    );
    assert_eq!(
        chain(Directive::StyleSrcElem),
        ["style-src-elem", "style-src", "default-src"]
    );
    assert_eq!(
        chain(Directive::StyleSrcAttr),
        ["style-src-attr", "style-src", "default-src"]
    );
    assert_eq!(
        chain(Directive::WorkerSrc),
        ["worker-src", "child-src", "script-src", "default-src"]
    );
    assert_eq!(
        chain(Directive::FrameSrc),
        ["frame-src", "child-src", "default-src"]
    );
    assert_eq!(chain(Directive::ChildSrc), ["child-src", "default-src"]);
    for to_default in [
        Directive::ConnectSrc,
        Directive::FontSrc,
        Directive::ManifestSrc,
        Directive::MediaSrc,
        Directive::ObjectSrc,
        Directive::ScriptSrc,
        Directive::StyleSrc,
    ] {
        assert_eq!(chain(to_default), [to_default.name(), "default-src"]);
    }
    for alone in [
        Directive::BaseUri,
        Directive::BlockAllMixedContent,
        Directive::DefaultSrc,
        Directive::FormAction,
        Directive::FrameAncestors,
        Directive::ReportTo,
        Directive::ReportUri,
        Directive::Sandbox,
        Directive::UpgradeInsecureRequests,
    ] {
        assert_eq!(chain(alone), [alone.name()]);
    }
}

/// The directive that governs is the one asked of if the policy has it,
/// else the first of its chain the policy has; a policy with none of them
/// refuses nothing, and a directive without a source list governs nothing.
#[test]
fn the_first_directive_of_the_chain_governs() {
    let other = url("https://b.example/i.png");
    let own = url("https://a.example/i.png");
    let both = policy("default-src 'none'; img-src 'self'");
    let refusal = both
        .refuses_url(Directive::ImgSrc, &other, false)
        .expect("refused");
    assert_eq!(refusal.directive, Directive::ImgSrc);
    assert_eq!(refusal.value, "'self'");
    assert!(both.refuses_url(Directive::ImgSrc, &own, false).is_none());
    let refusal = both
        .refuses_url(Directive::FontSrc, &own, false)
        .expect("refused");
    assert_eq!(refusal.directive, Directive::DefaultSrc);
    assert_eq!(refusal.value, "'none'");

    let worker = policy("script-src 'self'; default-src 'none'");
    assert!(
        worker
            .refuses_url(Directive::WorkerSrc, &own, false)
            .is_none()
    );
    assert_eq!(
        worker
            .refuses_url(Directive::FrameSrc, &own, false)
            .map(|refusal| refusal.directive),
        Some(Directive::DefaultSrc)
    );

    let unsaid = policy("script-src 'none'; sandbox");
    assert!(
        unsaid
            .refuses_url(Directive::ImgSrc, &other, false)
            .is_none()
    );
    assert!(unsaid.governing(Directive::Sandbox).is_none());
    // `frame-ancestors` and `form-action` fall back to nothing.
    let default = policy("default-src 'none'");
    assert!(default.governing(Directive::FrameAncestors).is_none());
    assert!(default.governing(Directive::FormAction).is_none());
    assert!(default.governing(Directive::BaseUri).is_none());
}

/// The policy's own `'self'` is what its lists match by, not the caller's.
#[test]
fn a_policy_matches_by_the_self_it_was_parsed_with() {
    let inherited = Policy::parse(
        "img-src 'self' /x",
        Disposition::Report,
        Delivery::Meta,
        &self_of("http://parent.example:8080/doc"),
    );
    let allowed = |target: &str| {
        inherited
            .refuses_url(Directive::ImgSrc, &url(target), false)
            .is_none()
    };
    assert!(allowed("http://parent.example:8080/i.png"));
    assert!(!allowed("http://parent.example/i.png"));
    assert!(!allowed("https://a.example/i.png"));
}

#[test]
fn none_allows_nothing() {
    assert!(!allows("'none'", "https://a.example", "https://a.example"));
    assert!(!allows("", "https://a.example", "https://a.example"));
    assert!(!allows(
        " 'NONE' ",
        "https://a.example",
        "https://a.example"
    ));
    assert!(allows(
        "'none' 'self'",
        "https://a.example",
        "https://a.example"
    ));
}

/// `'none'` beside another source counts for nothing and says so;
/// `'report-sample'` beside it is no other source.
#[test]
fn none_beside_a_source_says_so() {
    let errors_of = |value: &str| {
        let mut errors = Vec::new();
        let _ = SourceList::parse(Directive::ImgSrc, value, &mut errors);
        errors
    };
    assert!(errors_of("'none'").is_empty());
    assert!(errors_of("'none' 'report-sample'").is_empty());
    assert_eq!(
        errors_of("'none' 'self'"),
        [
            "The Content-Security-Policy directive 'img-src' contains the keyword 'none' alongside with other source expressions. The keyword 'none' must be the only source expression in the directive value, otherwise it is ignored."
        ]
    );
}

/// `'self'` is the policy's origin, or its upgrade to `https` on the
/// default ports; not another port, host or scheme. A `file:` policy's is
/// any `file:` URL; one of no scheme matches nothing.
#[test]
fn self_is_the_policys_origin() {
    let resource = "http://a.example/x";
    assert!(allows("'self'", "http://a.example", resource));
    assert!(allows("'SELF'", "https://a.example/any/path", resource));
    assert!(!allows("'self'", "http://a.example:8080", resource));
    assert!(!allows("'self'", "http://www.a.example", resource));
    assert!(!allows(
        "'self'",
        "https://a.example",
        "http://a.example:8080/x"
    ));
    assert!(!allows("'self'", "http://a.example", "https://a.example/x"));
    assert!(allows("'self'", "file:///b/c", "file:///a"));
    assert!(!allows("'self'", "https://a.example", "file:///a"));
    let none = SelfSource {
        scheme: String::new(),
        host: String::new(),
        port: None,
    };
    for value in ["'self'", "a.example", "*.example"] {
        assert!(!list(value).allows_url(&url("https://a.example/"), &none, false));
    }
    assert!(list("https:").allows_url(&url("https://a.example/"), &none, false));
}

/// `'self'` by CSP3's rule for it: a socket of the same host on its
/// scheme's default port matches an `https:` page's (`wss:`) and an
/// `http:` one's (`ws:`, `wss:`); a secure page's doesn't match an
/// insecure URL. Blink's `CSPSourceMatchesAsSelf` cases.
#[test]
fn self_matches_its_hosts_sockets() {
    for (own, target, expected) in [
        ("http://example.com", "http://example.com:80/", true),
        ("https://example.com", "https://example.com:443/", true),
        (
            "https://example.com:4545",
            "https://example.com:4545/",
            true,
        ),
        ("http://example.com", "http://example2.com:80/", false),
        ("http://example.com:8080", "https://example.com:443/", false),
        ("http://example.com", "wss://example.com:8443/", false),
        ("http://example.com", "https://example.com:443/", true),
        ("http://example.com", "ws://example.com:80/", true),
        ("http://example.com", "wss://example.com:443/", true),
        ("ws://example.com", "https://example.com:443/", true),
        ("wss://example.com", "https://example.com:443/", true),
        ("https://example.com", "wss://example.com:443/", true),
        ("https://example.com", "wss://example.com/", true),
        // The same origin, of any scheme: a socket's own.
        ("ws://example.com", "ws://example.com/", true),
        // The same port, not a default: an upgrade still.
        ("http://example.com:8080", "ws://example.com:8080/", true),
        ("https://example.com:4545", "wss://example.com:4545/", true),
        ("https://example.com", "ws://example.com/", false),
        ("https://example.com", "http://example.com/", false),
        (
            "http://example.com",
            "https://example.com:443/some-path-here",
            true,
        ),
        ("http://example.com", "custom-scheme://example.com/", false),
        (
            "https://example.com",
            "custom-scheme://example.com:443/",
            false,
        ),
    ] {
        assert_eq!(
            list("'self'").allows_url(&url(target), &self_of(own), false),
            expected,
            "'self' of {own}, {target}"
        );
    }
    // A redirect doesn't change it.
    assert!(list("'self'").allows_url(
        &url("wss://example.com/x"),
        &self_of("https://example.com/"),
        true
    ));
}

#[test]
fn self_source_is_the_urls_scheme_host_and_port() {
    let of = |text: &str| {
        let own = self_of(text);
        (own.scheme.clone(), own.host.clone(), own.port)
    };
    assert_eq!(
        of("https://A.example/x?y"),
        ("https".into(), "a.example".into(), Some(443))
    );
    assert_eq!(
        of("http://a.example:8080/"),
        ("http".into(), "a.example".into(), Some(8080))
    );
    assert_eq!(of("file://host/x"), ("file".into(), String::new(), None));
    assert_eq!(of("data:text/html,x"), ("data".into(), String::new(), None));
    assert_eq!(self_of("https://a.example/").scheme(), "https");
}

/// `*` is any HTTP(S) or WebSocket URL and any of the policy's own scheme;
/// no other.
#[test]
fn star_is_any_network_url() {
    let resource = "https://a.example/x";
    assert!(allows("*", "https://b.example", resource));
    assert!(allows("*", "http://b.example:81/p", resource));
    assert!(allows("*", "ws://b.example", resource));
    assert!(allows("*", "wss://b.example", resource));
    assert!(!allows("*", "file:///", resource));
    assert!(!allows("*", "ftp://b.example", resource));
    assert!(!allows("*", "data:image/png,x", resource));
    assert!(!allows("*", "blob:https://a.example/1", resource));
    assert!(allows("*", "file:///b", "file:///a"));
    assert!(allows("*", "custom://b", "custom://a"));
}

/// Hosts exactly or by a wildcard of their subdomains (not the domain
/// itself); ports the default without one, `:*` any, 80 upgraded to 443;
/// a scheme, or the policy's with none.
#[test]
fn host_sources_match_by_scheme_host_and_port() {
    let resource = "https://a.example/x";
    assert!(allows("https://b.example", "https://b.example", resource));
    assert!(allows("b.example", "https://b.example", resource));
    assert!(!allows("b.example", "http://b.example", resource));
    assert!(allows("http://b.example", "https://b.example", resource));
    assert!(!allows("https://b.example", "http://b.example", resource));
    assert!(allows("*.b.example", "https://www.b.example", resource));
    assert!(!allows("*.b.example", "https://b.example", resource));
    assert!(allows("https://*", "https://anything.example", resource));
    assert!(!allows(
        "https://b.example",
        "https://b.example:8443",
        resource
    ));
    assert!(allows(
        "https://b.example:8443",
        "https://b.example:8443",
        resource
    ));
    assert!(allows(
        "https://b.example:*",
        "https://b.example:8443",
        resource
    ));
    assert!(allows("http://b.example:80", "https://b.example", resource));
    assert!(!allows(
        "https://b.example:80",
        "https://b.example",
        resource
    ));
    assert!(!allows(
        "http://b.example",
        "http://b.example:443",
        resource
    ));
    assert!(!allows(
        "http://b.example:8080",
        "https://b.example:8080",
        resource
    ));
    assert!(allows("https://b.example/", "https://b.example", resource));
    assert!(!allows(
        "https://b.example/path",
        "https://b.example",
        resource
    ));
    assert!(allows("HTTPS://B.Example", "https://b.example", resource));
}

/// Chromium's `CSPSourceTest.AllowScheme`.
#[test]
fn a_scheme_matches_itself_or_its_upgrade() {
    let http = source("http", "", None, "", false);
    assert!(allow(&http, "http://a.com", ""));
    assert!(allow(&http, "https://a.com", ""));
    assert!(allow(&http, "https://a.com:80", ""));
    assert!(!allow(&http, "ftp://a.com", ""));
    assert!(!allow(&http, "ws://a.com", ""));
    assert!(!allow(&http, "wss://a.com", ""));
    let ws = source("ws", "", None, "", false);
    assert!(!allow(&ws, "http://a.com", ""));
    assert!(!allow(&ws, "https://a.com", ""));
    assert!(allow(&ws, "ws://a.com", ""));
    assert!(allow(&ws, "wss://a.com", ""));
    // A scheme's default port is the one unsaid, `wss`' too.
    let wss = source("wss", "a.com", None, "", false);
    assert!(allow(&wss, "wss://a.com", ""));
    assert!(allow(&wss, "wss://a.com:443", ""));
    assert!(!allow(&wss, "wss://a.com:8443", ""));
    let ftp = source("ftp", "", None, "", false);
    assert!(allow(&ftp, "ftp://a.com", ""));
    assert!(!allow(&ftp, "http://a.com", ""));
    let https = source("https", "", None, "", false);
    assert!(allow(&https, "https://a.com", ""));
    assert!(!allow(&https, "http://a.com", ""));
    let wss = source("wss", "", None, "", false);
    assert!(allow(&wss, "wss://a.com", ""));
    assert!(!allow(&wss, "ws://a.com", ""));
    // A host source without a scheme takes the policy's.
    let host = source("", "a.com", None, "", false);
    assert!(!allow(&host, "http://a.com", ""));
    assert!(allow(&host, "http://a.com", "http"));
    assert!(allow(&host, "https://a.com", "http"));
    assert!(!allow(&host, "ftp://a.com", "http"));
    assert!(!allow(&host, "http://a.com", "https"));
    assert!(allow(&host, "https://a.com", "https"));
    assert!(!allow(&host, "http://a.com", "ftp"));
    assert!(allow(&host, "ftp://a.com", "ftp"));
    // A URL of a scheme that isn't special has no host to match.
    assert!(!allow(
        &host,
        "non-standard-scheme://a.com",
        "non-standard-scheme"
    ));
    assert!(!allow(&host, "data:text/html,hello", ""));
    let custom = source("custom-scheme", "", None, "", false);
    assert!(allow(&custom, "custom-scheme://a/b", ""));
    assert!(!allow(&custom, "other-scheme://a/b", ""));
    let custom_host = source("custom-scheme", "a", None, "/b", false);
    assert!(!allow(&custom_host, "custom-scheme://a/b", ""));
}

/// Chromium's `CSPSourceTest.AllowHost`.
#[test]
fn a_host_matches_itself_or_under_its_wildcard() {
    let any = source("http", "", None, "", true);
    assert!(allow(&any, "http://a.com", "http"));
    let under = source("", "foo.bar", None, "", true);
    assert!(!allow(&under, "http://a.com", "http"));
    assert!(!allow(&under, "http://bar", "http"));
    assert!(!allow(&under, "http://foo.bar", "http"));
    assert!(!allow(&under, "http://o.bar", "http"));
    assert!(!allow(&under, "http://xfoo.bar", "http"));
    assert!(allow(&under, "http://sub.foo.bar", "http"));
    assert!(allow(&under, "http://sub.sub.foo.bar", "http"));
    let exact = source("", "foo.bar", None, "", false);
    assert!(allow(&exact, "http://foo.bar", "http"));
    assert!(!allow(&exact, "http://sub.foo.bar", "http"));
    assert!(!allow(&exact, "http://bar", "http"));
}

/// Chromium's `CSPSourceTest.AllowPort` and `UpgradeRequests`.
#[test]
fn a_port_matches_itself_the_default_or_its_upgrade() {
    let unsaid = source("", "a.com", None, "", false);
    assert!(allow(&unsaid, "http://a.com:80", "http"));
    assert!(!allow(&unsaid, "http://a.com:8080", "http"));
    assert!(!allow(&unsaid, "http://a.com:443", "http"));
    assert!(!allow(&unsaid, "https://a.com:80", "http"));
    assert!(!allow(&unsaid, "https://a.com:8080", "http"));
    assert!(allow(&unsaid, "https://a.com:443", "http"));
    assert!(!allow(&unsaid, "unknown://a.com:80", "http"));
    assert!(allow(&unsaid, "http://a.com", "http"));
    assert!(allow(&unsaid, "https://a.com", "http"));
    let any = source("", "a.com", Some(Port::Any), "", false);
    assert!(allow(&any, "http://a.com", "http"));
    assert!(allow(&any, "http://a.com:80", "http"));
    assert!(allow(&any, "http://a.com:8080", "http"));
    assert!(allow(&any, "https://a.com:8080", "http"));
    assert!(allow(&any, "https://a.com:0", "http"));
    assert!(allow(&any, "https://a.com", "http"));
    let eighty = source("", "a.com", Some(Port::Number(80)), "", false);
    assert!(allow(&eighty, "http://a.com:80", "http"));
    assert!(allow(&eighty, "http://a.com", "http"));
    assert!(!allow(&eighty, "http://a.com:8080", "http"));
    assert!(allow(&eighty, "https://a.com", "http"));
    assert!(allow(&eighty, "https://a.com:443", "http"));
    assert!(!allow(&eighty, "http://a.com:443", "http"));
    let odd = source("http", "", Some(Port::Number(111)), "", true);
    assert!(allow(&odd, "http://a.com:111", "http"));
    assert!(!allow(&odd, "http://a.com:222", "http"));
    // The scheme and the port upgrade together or not at all.
    let both = source("http", "a.com", Some(Port::Number(80)), "", false);
    assert!(allow(&both, "http://a.com:80", ""));
    assert!(!allow(&both, "https://a.com:80", ""));
    assert!(!allow(&both, "http://a.com:443", ""));
    assert!(allow(&both, "https://a.com:443", ""));
    assert!(allow(&both, "https://a.com", ""));
    // A port past what a URL can have matches none.
    let past = source("http", "a.com", Some(Port::Number(99999)), "", false);
    assert!(!allow(&past, "http://a.com", ""));
}

/// The table `port_matching` is, row by row.
#[test]
fn port_matching_tells_how_a_port_matched() {
    let with = |port| source("http", "a.com", port, "", false);
    assert_eq!(
        port_matching(&with(Some(Port::Any)), Some(1), "http"),
        Matching::Wildcard
    );
    assert_eq!(
        port_matching(&with(None), None, "custom"),
        Matching::Wildcard
    );
    assert_eq!(
        port_matching(&with(Some(Port::Number(8080))), Some(8080), "http"),
        Matching::Exactly
    );
    assert_eq!(
        port_matching(&with(None), Some(80), "http"),
        Matching::Wildcard
    );
    assert_eq!(port_matching(&with(None), Some(81), "http"), Matching::No);
    assert_eq!(
        port_matching(&with(None), Some(443), "https"),
        Matching::Wildcard
    );
    assert_eq!(
        port_matching(&with(None), Some(21), "ftp"),
        Matching::Wildcard
    );
    assert_eq!(port_matching(&with(None), Some(80), "custom"), Matching::No);
    assert_eq!(
        port_matching(&with(Some(Port::Number(80))), Some(443), "https"),
        Matching::Upgrade
    );
    // A source of scheme `http` without a port is of port 80.
    assert_eq!(
        port_matching(&with(None), Some(443), "http"),
        Matching::Upgrade
    );
    assert_eq!(
        port_matching(
            &source("https", "a.com", None, "", false),
            Some(443),
            "http"
        ),
        Matching::No
    );
    assert_eq!(
        port_matching(&with(Some(Port::Number(81))), Some(443), "https"),
        Matching::No
    );
    assert_eq!(
        port_matching(&with(Some(Port::Number(80))), Some(444), "https"),
        Matching::No
    );
    // A URL of a scheme without a default port has none to match one by.
    assert_eq!(
        port_matching(&with(Some(Port::Number(80))), None, "custom"),
        Matching::No
    );
}

/// Chromium's `CSPSourceTest.BasicMatching` and `AllowPath`.
#[test]
fn a_path_matches_itself_or_what_is_under_it() {
    let basic = source(
        "http",
        "example.com",
        Some(Port::Number(8000)),
        "/foo/",
        false,
    );
    assert!(allow(&basic, "http://example.com:8000/foo/", ""));
    assert!(allow(&basic, "http://example.com:8000/foo/bar", ""));
    assert!(allow(&basic, "HTTP://EXAMPLE.com:8000/foo/BAR", ""));
    assert!(!allow(&basic, "http://example.com:8000/bar/", ""));
    assert!(!allow(&basic, "https://example.com:8000/bar/", ""));
    assert!(!allow(&basic, "http://example.com:9000/bar/", ""));
    assert!(!allow(&basic, "HTTP://example.com:8000/FOO/bar", ""));
    let file = source("", "a.com", None, "/path/to/file", false);
    assert!(allow(&file, "http://a.com/path/to/file", "http"));
    assert!(!allow(&file, "http://a.com/path/to/", "http"));
    assert!(!allow(&file, "http://a.com/path/to/file/subpath", "http"));
    assert!(!allow(&file, "http://a.com/path/to/something", "http"));
    assert!(!allow(&file, "http://a.com/", "http"));
    assert!(!allow(&file, "http://a.com", "http"));
    let directory = source("", "a.com", None, "/path/to/", false);
    assert!(allow(&directory, "http://a.com/path/to/file", "http"));
    assert!(allow(&directory, "http://a.com/path/to/", "http"));
    assert!(!allow(&directory, "http://a.com/path/", "http"));
    assert!(!allow(&directory, "http://a.com/path/to", "http"));
    assert!(!allow(&directory, "http://a.com/", "http"));
    for path in ["", "/"] {
        let any = source("", "a.com", None, path, false);
        assert!(allow(&any, "http://a.com/path/to/file", "http"));
        assert!(allow(&any, "http://a.com/path/to/", "http"));
        assert!(allow(&any, "http://a.com/", "http"));
        assert!(allow(&any, "http://a.com", "http"));
    }
    // Both paths are compared decoded.
    let decoded = source("http", "a.com", None, "/Hello G\u{fc}nter", false);
    assert!(allow(&decoded, "http://a.com/Hello%20G%C3%BCnter", "http"));
    assert!(allow(&decoded, "http://a.com/Hello G\u{fc}nter", "http"));
    // A URL without a path is under `/`.
    let root = source("custom", "", None, "/", true);
    assert!(allow(&root, "custom://x", ""));
    assert!(!allow(
        &source("custom", "", None, "/p", true),
        "custom://x",
        ""
    ));
    let wildcard = source("http", "", None, "/allowed-path", true);
    assert!(allow(&wildcard, "http://a.com/allowed-path", "http"));
    assert!(!allow(&wildcard, "http://a.com/disallowed-path", "http"));
    assert!(allows(
        "https://b.example/A%20b/",
        "https://b.example/A%20b/c?q#f",
        "https://a.example"
    ));
    assert!(!allows(
        "https://b.example/A%20b/",
        "https://b.example/a%20b/c",
        "https://a.example"
    ));
}

/// Chromium's `CSPSourceTest.RedirectMatching`: after a redirect the path
/// doesn't count, the rest does.
#[test]
fn a_redirected_url_is_matched_without_its_path() {
    let source = source("http", "a.com", Some(Port::Number(8000)), "/bar/", false);
    let redirected =
        |target: &str, redirected: bool| source_allows(&source, &url(target), "", redirected);
    assert!(redirected("http://a.com:8000/", true));
    assert!(redirected("http://a.com:8000/foo", true));
    assert!(!redirected("https://a.com:8000/foo", true));
    assert!(!redirected("http://not-a.com:8000/foo", true));
    assert!(!redirected("http://a.com:9000/foo/", false));
    assert!(!redirected("http://a.com:8000/foo", false));
    let list = list("https://b.example/only");
    let own = self_of("https://a.example");
    assert!(!list.allows_url(&url("https://b.example/other"), &own, false));
    assert!(list.allows_url(&url("https://b.example/other"), &own, true));
    let policy = policy("img-src https://b.example/only");
    let target = url("https://b.example/other");
    assert!(
        policy
            .refuses_url(Directive::ImgSrc, &target, false)
            .is_some()
    );
    assert!(
        policy
            .refuses_url(Directive::ImgSrc, &target, true)
            .is_none()
    );
}

#[test]
fn scheme_sources_match_by_scheme() {
    let resource = "https://a.example/x";
    assert!(allows("https:", "https://b.example", resource));
    assert!(allows("http:", "https://b.example", resource));
    assert!(!allows("https:", "http://b.example", resource));
    assert!(allows("data:", "data:image/png,x", resource));
    assert!(allows("blob:", "blob:https://a.example/1", resource));
    assert!(!allows("data:", "blob:https://a.example/1", resource));
}

/// The keywords, nonces and hashes of a list, any case of the keywords.
#[test]
fn keywords_nonces_and_hashes_are_read() {
    let empty = list("https://b.example");
    assert!(
        !empty.allows_inline()
            && !empty.allows_eval()
            && !empty.allows_wasm_unsafe_eval()
            && !empty.allows_dynamic()
            && !empty.allows_unsafe_hashes()
            && !empty.reports_sample()
            && empty.nonces().is_empty()
            && empty.hashes().is_empty()
    );
    for (keyword, read) in [
        (
            "'unsafe-inline'",
            SourceList::allows_inline as fn(&SourceList) -> bool,
        ),
        ("'unsafe-eval'", SourceList::allows_eval),
        ("'wasm-unsafe-eval'", SourceList::allows_wasm_unsafe_eval),
        ("'strict-dynamic'", SourceList::allows_dynamic),
        ("'unsafe-hashes'", SourceList::allows_unsafe_hashes),
        ("'report-sample'", SourceList::reports_sample),
    ] {
        for value in [keyword.to_owned(), keyword.to_ascii_uppercase()] {
            let one = list(&value);
            assert!(read(&one), "{value}");
            // That one alone.
            assert_eq!(
                [
                    one.allows_inline(),
                    one.allows_eval(),
                    one.allows_wasm_unsafe_eval(),
                    one.allows_dynamic(),
                    one.allows_unsafe_hashes(),
                    one.reports_sample(),
                ]
                .into_iter()
                .filter(|set| *set)
                .count(),
                1,
                "{value}"
            );
        }
    }
    let list = list(
        "'nonce-abc+/-_=' 'NONCE-Zm9v' 'sha256-Zm9v' 'SHA-384-Zm9vYg==' 'sha512-_-8' 'sha512-/+8='",
    );
    assert_eq!(list.nonces(), ["abc+/-_=", "Zm9v"]);
    assert_eq!(
        list.hashes(),
        [
            Hash {
                algorithm: HashAlgorithm::Sha256,
                digest: b"foo".to_vec()
            },
            Hash {
                algorithm: HashAlgorithm::Sha384,
                digest: b"foob".to_vec()
            },
            Hash {
                algorithm: HashAlgorithm::Sha512,
                digest: vec![0xff, 0xef]
            },
            Hash {
                algorithm: HashAlgorithm::Sha512,
                digest: vec![0xff, 0xef]
            },
        ]
    );
    assert!(HashAlgorithm::Sha256 < HashAlgorithm::Sha384);
    assert!(HashAlgorithm::Sha384 < HashAlgorithm::Sha512);
}

/// An element's nonce matches one of the list's exactly, its whitespace
/// stripped first (as Chromium does); an empty one matches nothing.
#[test]
fn a_nonce_matches_one_of_the_lists() {
    let own = list("'nonce-abc' 'nonce-Zm9v' https://b.example");
    assert!(own.allows_nonce("abc"));
    assert!(own.allows_nonce("Zm9v"));
    assert!(own.allows_nonce(" abc\t\n"));
    assert!(!own.allows_nonce("ABC"), "case counts");
    assert!(!own.allows_nonce("ab"));
    assert!(!own.allows_nonce("abcd"));
    assert!(!own.allows_nonce("a bc"));
    assert!(!own.allows_nonce(""));
    assert!(!own.allows_nonce("  "));
    assert!(!list("https://b.example").allows_nonce("abc"));
}

/// What isn't a source of any kind is left out and said so.
#[test]
fn what_isnt_a_source_says_so() {
    for token in [
        "'nonce-'",
        "'nonce-abc",
        "'nonce-===a'",
        "'nonce-a==='",
        "'nonce-a!'",
        "'sha256-'",
        "'sha256-a!'",
        "'sha1-Zm9v'",
        "'md5-Zm9v'",
        "'sha256-Zm9v",
        "'ed25519-Zm9v'",
        "'unsafe-inlin'",
        "'wasm-eval'",
        "b_c.example",
    ] {
        let mut errors = Vec::new();
        let list = SourceList::parse(Directive::ScriptSrc, token, &mut errors);
        assert_eq!(list, SourceList::default(), "{token}");
        assert_eq!(
            errors,
            [format!(
                "The source list for the Content Security Policy directive 'script-src' contains an invalid source: '{token}'. It will be ignored."
            )],
            "{token}"
        );
    }
    // Without its quotes a nonce or a hash is a host.
    assert_eq!(
        list("nonce-abc sha256-Zm9v").to_string(),
        "nonce-abc sha256-zm9v"
    );
    let mut errors = Vec::new();
    let list = SourceList::parse(Directive::ImgSrc, "script-src x", &mut errors);
    assert_eq!(list.to_string(), "script-src x");
    assert_eq!(
        errors,
        [
            "The Content-Security-Policy directive 'img-src' contains 'script-src' as a source expression. Did you want to add it as a directive and forget a semicolon?"
        ]
    );
}

/// `frame-ancestors` takes places alone: the rest is left out, each said.
#[test]
fn frame_ancestors_takes_places_alone() {
    let mut errors = Vec::new();
    let list = SourceList::parse(
        Directive::FrameAncestors,
        "'unsafe-inline' 'nonce-abc' 'sha256-Zm9v' 'self' https://b.example b.example:port",
        &mut errors,
    );
    assert_eq!(list.to_string(), "'self' https://b.example");
    assert!(!list.allows_inline() && list.nonces().is_empty() && list.hashes().is_empty());
    assert_eq!(
        errors,
        [
            "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression ''unsafe-inline''",
            "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression ''nonce-abc''",
            "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression ''sha256-Zm9v''",
            "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression 'b.example:port'",
        ]
    );
}

/// A list written as Chromium writes it: `'none'` for one with no place,
/// `*` alone for one with it, `'self'` first, each source as parsed
/// (lowercase scheme and host, the port as given, the path decoded, its
/// query left out); what isn't a place left out.
#[test]
fn a_list_is_written_as_chromium_writes_it() {
    let written = |value: &str| list(value).to_string();
    assert_eq!(written(""), "'none'");
    assert_eq!(written("'none'"), "'none'");
    assert_eq!(written("'self'"), "'self'");
    assert_eq!(written("'unsafe-inline' 'nonce-x'"), "'none'");
    assert_eq!(written("https://b.example * 'self'"), "*");
    assert_eq!(
        written(
            "HTTPS://B.Example:8443/A%20b?q=1 'self' *.c.example:* https: d.example. b_c.example"
        ),
        "'self' https://b.example:8443/A b *.c.example:* https: d.example."
    );
    assert_eq!(written("https://*"), "https://*");
    assert_eq!(written("*:80"), "*:80");
    // A scheme may have dots: a scheme source.
    assert_eq!(written("b.example:"), "b.example:");
    assert_eq!(written("b.example:99999"), "b.example:99999");
    // Escapes that aren't UTF-8 decode a byte a character.
    assert_eq!(
        written("b.example/%E9t%C3%A9"),
        "b.example/\u{e9}t\u{c3}\u{a9}"
    );
    assert_eq!(written("b.example/%C3%A9"), "b.example/\u{e9}");
}

/// A source's query or fragment is left out, and said so.
#[test]
fn a_sources_query_and_fragment_are_left_out() {
    for (token, ignoring) in [
        (
            "b.example/p?q#f",
            "The query component, including the '?', will be ignored.",
        ),
        (
            "b.example/p#f?q",
            "The fragment identifier, including the '#', will be ignored.",
        ),
    ] {
        let mut errors = Vec::new();
        let source = parse_source(Directive::ImgSrc, token, &mut errors).expect("a source");
        assert_eq!(source.path, "/p");
        let rest = token.strip_prefix("b.example").unwrap();
        assert_eq!(
            errors,
            [format!(
                "The source list for Content Security Policy directive 'img-src' contains a source with an invalid path: '{rest}'. {ignoring}"
            )]
        );
    }
    let mut errors = Vec::new();
    assert!(parse_source(Directive::ImgSrc, "b.example/p", &mut errors).is_some());
    assert!(errors.is_empty());
}

/// What Chromium's parser doesn't take: a scheme with one slash, empty
/// labels but the last, a port that isn't digits or past an `int`, a path
/// that isn't one, an empty host, an IPv6 address.
#[test]
fn what_isnt_a_place_is_no_source() {
    for token in [
        "https:/b.example",
        "b..example",
        ".b.example",
        "b.example:8a",
        "b.example:3000000000",
        "b.example:+80",
        "*.",
        "*b.example",
        "1https://b.example",
        "https://",
        "https://b.example:80?x",
        "[::1]",
        "https://[::1]:80",
        "+a:",
    ] {
        assert_eq!(
            parse_source(Directive::ImgSrc, token, &mut Vec::new()),
            None,
            "{token}"
        );
    }
    assert_eq!(
        parse_source(Directive::ImgSrc, "A+b-c.1:", &mut Vec::new()),
        Some(source("a+b-c.1", "", None, "", false))
    );
    assert_eq!(parse_port("2147483647"), Some(Port::Number(2_147_483_647)));
    assert_eq!(parse_port("2147483648"), None);
    assert_eq!(parse_port("0"), Some(Port::Number(0)));
}

/// A policy of `length` bytes of text.
fn policy_of_length(length: usize, disposition: Disposition) -> Policy {
    let text = format!("img-src {}", "a".repeat(length - "img-src ".len()));
    assert_eq!(text.len(), length);
    Policy::parse(
        &text,
        disposition,
        Delivery::Header,
        &self_of("https://a.example/"),
    )
}

/// An enforced policy past the limit is an error (leaving it out would
/// allow what it refuses); a report-only one is left out and said so.
#[test]
fn a_policy_longer_than_a_document_carries_isnt_left_out_unsaid() {
    let at_limit = policy_of_length(MAX_POLICY_TEXT_BYTES, Disposition::Enforce);
    let fitted = fit(vec![at_limit.clone()], MAX_POLICIES).unwrap();
    assert_eq!(fitted.policies, [at_limit]);
    assert!(fitted.left_out.is_empty());

    let past = policy_of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Enforce);
    assert_eq!(
        fit(vec![policy("img-src 'self'"), past], MAX_POLICIES),
        Err(OverLimit::PolicyTooLong)
    );

    let kept = policy("img-src 'self'");
    let past = policy_of_length(MAX_POLICY_TEXT_BYTES + 1, Disposition::Report);
    let fitted = fit(vec![kept.clone(), past], MAX_POLICIES).unwrap();
    assert_eq!(fitted.policies, [kept]);
    assert_eq!(
        fitted.left_out,
        ["A report-only Content Security Policy is longer than 65536 bytes and was ignored."]
    );
}

/// As many policies as there is room for: one enforced more is an error,
/// a report-only one more is left out and said so.
#[test]
fn policies_past_a_documents_room_arent_left_out_unsaid() {
    let enforced = || policy("img-src 'self'");
    let reported = || policy_of_length(16, Disposition::Report);
    let full: Vec<Policy> = (0..MAX_POLICIES).map(|_| enforced()).collect();
    let fitted = fit(full.clone(), MAX_POLICIES).unwrap();
    assert_eq!(fitted.policies.len(), MAX_POLICIES);
    assert!(fitted.left_out.is_empty());

    let mut one_more = full.clone();
    one_more.push(enforced());
    assert_eq!(fit(one_more, MAX_POLICIES), Err(OverLimit::TooManyPolicies));

    let mut reports_more = full;
    reports_more.push(reported());
    reports_more.push(reported());
    let fitted = fit(reports_more, MAX_POLICIES).unwrap();
    assert_eq!(fitted.policies.len(), MAX_POLICIES);
    assert_eq!(
        fitted.left_out,
        [
            "A document has at most 32 Content Security Policies: a report-only one was ignored.",
            "A document has at most 32 Content Security Policies: a report-only one was ignored."
        ]
    );

    // The room is what the document has left, not the limit.
    assert_eq!(
        fit(vec![enforced(), enforced()], 1),
        Err(OverLimit::TooManyPolicies)
    );
    assert_eq!(
        fit(vec![enforced(), reported()], 1).unwrap().policies.len(),
        1
    );
    assert_eq!(fit(vec![reported()], 0).unwrap().policies, []);
}

/// What parsing said is the renderer's to tell, which parses the text
/// again: the browser's policy doesn't carry it, and is otherwise the
/// same. Fitting leaves it.
#[test]
fn a_policy_without_its_parsing_messages_is_otherwise_the_same() {
    let noisy = policy("img-src 'self'; nonsense x; img-src *");
    assert_eq!(noisy.errors().len(), 2);
    let fitted = fit(vec![noisy.clone()], MAX_POLICIES).unwrap();
    assert_eq!(fitted.policies.as_slice(), std::slice::from_ref(&noisy));
    let kept = &noisy.clone().without_errors();
    assert!(kept.errors().is_empty());
    assert_eq!(kept.text(), noisy.text());
    assert_eq!(kept.value(Directive::ImgSrc), Some("'self'"));
    assert_eq!(kept.self_source(), noisy.self_source());
}

/// The policy that stands for one that can't be carried refuses every
/// load, script, base URL and form.
#[test]
fn deny_all_refuses_everything() {
    let denying = deny_all(&self_of("https://a.example/"));
    assert_eq!(denying.disposition(), Disposition::Enforce);
    assert!(denying.errors().is_empty());
    let own = url("https://a.example/x");
    for directive in [
        Directive::ImgSrc,
        Directive::ScriptSrcElem,
        Directive::StyleSrcAttr,
        Directive::ConnectSrc,
        Directive::FontSrc,
        Directive::FrameSrc,
        Directive::WorkerSrc,
        Directive::ObjectSrc,
        Directive::MediaSrc,
        Directive::ManifestSrc,
        Directive::BaseUri,
        Directive::FormAction,
    ] {
        let refusal = denying.refuses_url(directive, &own, false);
        assert!(refusal.is_some(), "{directive:?}");
        let list = denying.governing(directive).unwrap().list;
        assert!(
            !list.allows_inline() && !list.allows_eval(),
            "{directive:?}"
        );
    }
}

/// `'self'` from its parts, as another process was told them, is what it
/// was; a scheme or a host past its limit is no `'self'` at all.
#[test]
fn self_source_is_rebuilt_from_its_parts_within_the_limits() {
    let own = self_of("https://a.example:8443/x");
    assert_eq!(
        (own.scheme(), own.host(), own.port()),
        ("https", "a.example", Some(8443))
    );
    assert_eq!(SelfSource::new(own.scheme(), own.host(), own.port()), own);
    let file = self_of("file:///x");
    assert_eq!(
        (file.scheme(), file.host(), file.port()),
        ("file", "", None)
    );

    let none = SelfSource::new("", "", None);
    let host = "a".repeat(MAX_SELF_HOST_BYTES);
    let at_limit = SelfSource::new("https", &host, Some(443));
    assert_eq!(at_limit.host(), host);
    assert_eq!(
        SelfSource::new("https", &format!("{host}a"), Some(443)),
        none
    );
    let scheme = "s".repeat(MAX_SELF_SCHEME_BYTES);
    assert_eq!(SelfSource::new(&scheme, "a.example", None).scheme(), scheme);
    assert_eq!(
        SelfSource::new(&format!("{scheme}s"), "a.example", None),
        none
    );
    // None matches nothing, `'self'` and `*`'s own scheme too.
    let list = list("'self' *");
    assert!(!list.allows_url(&url("custom://a.example/"), &none, false));
    assert!(list.allows_url(
        &url("custom://a.example/"),
        &SelfSource::new("custom", "a.example", None),
        false
    ));
}

fn report_only(text: &str) -> Policy {
    Policy::parse(
        text,
        Disposition::Report,
        Delivery::Header,
        &self_of("https://a.example/"),
    )
}

fn image_violations(policies: &[Policy], target: &str) -> Vec<Violation> {
    let target = url(target);
    violations_of_request(
        policies,
        RequestDestination::Image,
        &FetchMetadata::default(),
        &target,
        &target,
        false,
    )
}

/// A request violates each policy that refuses its URL, in the policies'
/// order; one that says nothing of images, or allows the URL, none. Only
/// an enforced policy's violation blocks.
#[test]
fn a_request_violates_each_policy_that_refuses_it() {
    assert_eq!(RequestDestination::Image.directive(), Directive::ImgSrc);
    let policies = [
        policy("script-src 'none'"),
        policy("img-src 'self'"),
        report_only("img-src https://b.example"),
        policy("img-src https://c.example"),
    ];
    assert!(image_violations(&policies, "https://a.example/i.png").len() == 2);
    assert!(image_violations(&[policy("script-src 'none'")], "https://c.example/i.png").is_empty());
    assert!(image_violations(&[], "https://c.example/i.png").is_empty());

    let got = image_violations(&policies, "https://b.example/i.png");
    let [own, other] = got.as_slice() else {
        panic!("two violations: {got:?}");
    };
    assert_eq!(own.effective_directive, Directive::ImgSrc);
    assert_eq!(own.original_policy, "img-src 'self'");
    assert_eq!(own.disposition, Disposition::Enforce);
    assert!(own.blocks());
    assert_eq!(own.blocked, Blocked::Url(url("https://b.example/i.png")));
    assert_eq!(own.sample, "");
    assert_eq!(other.original_policy, "img-src https://c.example");

    let got = image_violations(&policies, "https://c.example/i.png");
    let [own, reported] = got.as_slice() else {
        panic!("two violations: {got:?}");
    };
    assert_eq!(own.original_policy, "img-src 'self'");
    assert_eq!(reported.original_policy, "img-src https://b.example");
    assert_eq!(reported.disposition, Disposition::Report);
    assert!(!reported.blocks());
}

/// A redirected request is matched without its path, and what it tells of
/// is the URL first asked for, not where the redirect led.
#[test]
fn a_redirected_requests_violation_names_the_url_first_asked_for() {
    let policies = [policy("img-src https://b.example/images/")];
    let asked = url("https://a.example/hop");
    let led = url("https://b.example/elsewhere.png");
    let other = url("https://c.example/images/i.png");
    let of = |target: &Url, redirected| {
        violations_of_request(
            &policies,
            RequestDestination::Image,
            &FetchMetadata::default(),
            target,
            &asked,
            redirected,
        )
    };
    assert!(of(&led, true).is_empty(), "its path doesn't count");
    assert_eq!(of(&led, false).len(), 1, "it does of one not redirected");
    let got = of(&other, true);
    let [violation] = got.as_slice() else {
        panic!("one violation: {got:?}");
    };
    assert_eq!(violation.blocked, Blocked::Url(asked));
    assert!(
        violation
            .message
            .starts_with("Loading the image 'https://c.example/images/i.png' violates"),
        "{}",
        violation.message
    );
}

fn navigation_violations(
    policies: &[Policy],
    check: NavigationCheck,
    target: &str,
    asked: &str,
    redirected: bool,
) -> Vec<Violation> {
    violations_of_navigation(
        policies,
        check,
        &url(target),
        &url(asked),
        redirected,
        &url("https://a.example/").origin(),
    )
}

/// A frame's navigation is asked of `frame-src`, which falls back to
/// `child-src` and then `default-src`; a form's of `form-action`, which
/// falls back to nothing.
#[test]
fn a_frame_falls_back_to_child_src_and_a_form_to_nothing() {
    let effective = |text: &str, check| {
        navigation_violations(
            &[policy(text)],
            check,
            "https://c.example/",
            "https://c.example/",
            false,
        )
        .iter()
        .map(|violation| violation.effective_directive)
        .collect::<Vec<_>>()
    };
    let frame = NavigationCheck::Frame;
    let form = NavigationCheck::FormSubmission;
    for text in [
        "frame-src https://b.example",
        "child-src 'none'",
        "default-src 'self'",
        "frame-src 'none'; child-src *",
    ] {
        assert_eq!(effective(text, frame), [Directive::FrameSrc], "{text}");
    }
    for text in [
        "frame-src *",
        "child-src *; default-src 'none'",
        "script-src 'none'",
        "form-action 'none'",
    ] {
        assert_eq!(effective(text, frame), [], "{text}");
    }
    assert_eq!(
        effective("form-action 'self'", form),
        [Directive::FormAction]
    );
    for text in ["default-src 'none'", "child-src 'none'", "frame-src 'none'"] {
        assert_eq!(effective(text, form), [], "{text}");
    }
}

/// What a violation names: a form's, the URL first asked for, whole; a
/// frame's, where it is now, whole if of its parent's origin, else cut to
/// its origin (an opaque one's to its scheme).
#[test]
fn a_frames_violation_names_its_origin_alone_to_another_origin() {
    let blocked = |check, target: &str, asked: &str, redirected| {
        let got = navigation_violations(
            &[policy("default-src 'none'; form-action 'none'")],
            check,
            target,
            asked,
            redirected,
        );
        let [violation] = got.as_slice() else {
            panic!("one violation: {got:?}");
        };
        violation.blocked.url().expect("a URL").to_string()
    };
    let frame = NavigationCheck::Frame;
    let form = NavigationCheck::FormSubmission;
    assert_eq!(
        blocked(
            frame,
            "https://a.example/p?q#f",
            "https://a.example/p?q#f",
            false
        ),
        "https://a.example/p?q#f"
    );
    assert_eq!(
        blocked(
            frame,
            "https://b.example:8443/p?q",
            "https://a.example/hop",
            true
        ),
        "https://b.example:8443/"
    );
    assert_eq!(
        blocked(
            frame,
            "data:text/html,secret",
            "data:text/html,secret",
            false
        ),
        "data:"
    );
    assert_eq!(
        blocked(
            form,
            "https://b.example/led?k=v",
            "https://c.example/asked?k=v",
            true
        ),
        "https://c.example/asked?k=v"
    );
}

/// A redirected navigation is matched without its path, as a redirected
/// request is.
#[test]
fn a_redirected_navigation_is_matched_without_its_path() {
    let policies = [policy(
        "frame-src https://b.example/one/; form-action https://b.example/one/",
    )];
    for check in [NavigationCheck::Frame, NavigationCheck::FormSubmission] {
        let of = |redirected| {
            navigation_violations(
                &policies,
                check,
                "https://b.example/two",
                "https://b.example/one/",
                redirected,
            )
            .len()
        };
        assert_eq!(of(true), 0, "{check:?}");
        assert_eq!(of(false), 1, "{check:?}");
    }
}

/// A navigation's violation is told in the words of Chromium's network
/// service: what was refused, the directive that governed as Chromium
/// serializes it, what was done, the notes of a fallback and of `*`, and
/// a line's end.
#[test]
fn a_navigations_violation_is_told_as_chromiums_network_service_tells_it() {
    let message = |policy: Policy, check, target: &str| {
        let got = navigation_violations(&[policy], check, target, target, false);
        let [violation] = got.as_slice() else {
            panic!("one violation: {got:?}");
        };
        violation.message.clone()
    };
    assert_eq!(
        message(
            policy("frame-src 'self'  https://b.example"),
            NavigationCheck::Frame,
            "https://c.example/f"
        ),
        "Framing 'https://c.example/' violates the following Content Security Policy directive: \"frame-src 'self' https://b.example\". The request has been blocked.\n"
    );
    assert_eq!(
        message(
            report_only("form-action https://b.example"),
            NavigationCheck::FormSubmission,
            "https://c.example/f?k=v"
        ),
        "Sending form data to 'https://c.example/f?k=v' violates the following report-only Content Security Policy directive: \"form-action https://b.example\". The violation has been logged, but no further action has been taken.\n"
    );
    assert_eq!(
        message(
            policy("child-src *"),
            NavigationCheck::Frame,
            "data:text/html,x"
        ),
        "Framing 'data:' violates the following Content Security Policy directive: \"child-src *\". The request has been blocked. Note that 'frame-src' was not explicitly set, so 'child-src' is used as a fallback. Note that '*' matches only URLs with network schemes ('http', 'https', 'ws', 'wss'), or URLs whose scheme matches `self`'s scheme. The scheme 'data:' must be added explicitly.\n"
    );
}

/// A form's `javascript:` action, which goes to no browser, is asked of
/// `form-action` alone, and told in Blink's words.
#[test]
fn a_javascript_action_is_asked_of_form_action_in_blinks_words() {
    let target = url("javascript:void(0)");
    let got = violations_of_form_action(
        &[policy("form-action 'self'"), policy("default-src 'none'")],
        &target,
    );
    let [violation] = got.as_slice() else {
        panic!("one violation: {got:?}");
    };
    assert_eq!(violation.effective_directive, Directive::FormAction);
    assert_eq!(violation.blocked, Blocked::Url(target));
    assert_eq!(
        violation.message,
        "Sending form data to 'javascript:void(0)' violates the following Content Security Policy directive: \"form-action 'self'\". The action has been blocked."
    );
}

/// A `<base>`'s URL is asked of `base-uri` alone, never of
/// `default-src`, and told in Blink's words.
#[test]
fn a_base_url_is_asked_of_base_uri_alone() {
    let target = url("https://b.example/x/#f");
    assert!(violations_of_base_url(&[policy("default-src 'none'")], &target).is_empty());
    assert!(
        violations_of_base_url(&[policy("base-uri 'self'")], &url("https://a.example/y/"))
            .is_empty()
    );
    let got = violations_of_base_url(
        &[
            policy("base-uri 'self'"),
            report_only("base-uri https://c.example"),
            policy("img-src 'none'"),
        ],
        &target,
    );
    let [enforced, reported] = got.as_slice() else {
        panic!("two violations: {got:?}");
    };
    assert_eq!(enforced.effective_directive, Directive::BaseUri);
    assert_eq!(enforced.blocked, Blocked::Url(target.clone()));
    assert!(enforced.blocks());
    assert!(!reported.blocks());
    assert_eq!(
        enforced.message,
        "Setting the document's base URI to 'https://b.example/x/#f' violates the following Content Security Policy directive: \"base-uri 'self'\". The action has been blocked."
    );
    assert_eq!(
        reported.message,
        "Setting the document's base URI to 'https://b.example/x/#f' violates the following Content Security Policy directive: \"base-uri https://c.example\". The policy is report-only, so the violation has been logged but no further action has been taken."
    );
}

/// What a report tells a document of: a frame's or an object's URL of
/// another origin than the document's (or of a document with none) cut to
/// that origin, as Blink cuts it; others as any URL is stripped.
#[test]
fn a_report_tells_another_origins_frame_by_its_origin() {
    let own = url("https://a.example/").origin();
    let opaque = url::Origin::new_opaque();
    let told = |target: &str, effective, origin| {
        strip_blocked_url_for_report(&url(target), effective, origin)
    };
    let other = "https://u:p@b.example:8443/f?q#x";
    assert_eq!(
        told(other, Directive::FrameSrc, Some(&own)),
        "https://b.example:8443"
    );
    assert_eq!(
        told(other, Directive::ObjectSrc, Some(&own)),
        "https://b.example:8443"
    );
    assert_eq!(
        told(other, Directive::FrameSrc, Some(&opaque)),
        "https://b.example:8443"
    );
    assert_eq!(
        told(other, Directive::FrameSrc, None),
        "https://b.example:8443"
    );
    assert_eq!(
        told(other, Directive::ImgSrc, Some(&own)),
        "https://b.example:8443/f?q"
    );
    assert_eq!(
        told("https://u@a.example/f#x", Directive::FrameSrc, Some(&own)),
        "https://a.example/f"
    );
    assert_eq!(
        told("data:text/html,x", Directive::FrameSrc, Some(&own)),
        "data"
    );
}

/// The console's words are Chromium's: the directive that governed as
/// the policy wrote it, a note of a fallback, a note of what `*` leaves
/// out, and whether anything was blocked.
#[test]
fn a_violation_is_told_as_chromium_tells_it() {
    let message = |policy: Policy, target: &str| {
        let got = image_violations(&[policy], target);
        let [violation] = got.as_slice() else {
            panic!("one violation: {got:?}");
        };
        violation.message.clone()
    };
    assert_eq!(
        message(
            policy("img-src 'self'  https://b.example"),
            "https://c.example/i.png"
        ),
        "Loading the image 'https://c.example/i.png' violates the following Content Security Policy directive: \"img-src 'self'  https://b.example\". The action has been blocked."
    );
    assert_eq!(
        message(policy("default-src 'none'"), "https://c.example/i.png"),
        "Loading the image 'https://c.example/i.png' violates the following Content Security Policy directive: \"default-src 'none'\". Note that 'img-src' was not explicitly set, so 'default-src' is used as a fallback. The action has been blocked."
    );
    assert_eq!(
        message(report_only("img-src *"), "data:image/png,x"),
        "Loading the image 'data:image/png,x' violates the following Content Security Policy directive: \"img-src *\". Note that '*' matches only URLs with network schemes ('http', 'https', 'ws', 'wss'), or URLs whose scheme matches `self`'s scheme. The scheme 'data:' must be added explicitly. The policy is report-only, so the violation has been logged but no further action has been taken."
    );
    // A directive without a value keeps Chromium's space after its name.
    assert_eq!(
        message(policy("img-src"), "https://c.example/"),
        "Loading the image 'https://c.example/' violates the following Content Security Policy directive: \"img-src \". The action has been blocked."
    );
}

fn violations_of(
    policies: &[Policy],
    destination: RequestDestination,
    nonce: &str,
    parser_inserted: bool,
    target: &str,
) -> Vec<Violation> {
    let target = url(target);
    let metadata = FetchMetadata {
        nonce: nonce.to_owned(),
        parser_inserted,
        integrity: Vec::new(),
    };
    violations_of_request(policies, destination, &metadata, &target, &target, false)
}

/// Each kind of request is asked of its directive, which falls back along
/// its chain.
#[test]
fn each_destination_is_asked_of_its_directive() {
    for (destination, directive, words) in [
        (
            RequestDestination::Empty,
            Directive::ConnectSrc,
            "Connecting to '",
        ),
        (
            RequestDestination::Font,
            Directive::FontSrc,
            "Loading the font '",
        ),
        (
            RequestDestination::Image,
            Directive::ImgSrc,
            "Loading the image '",
        ),
        (
            RequestDestination::Script,
            Directive::ScriptSrcElem,
            "Loading the script '",
        ),
        (
            RequestDestination::Style,
            Directive::StyleSrcElem,
            "Loading the stylesheet '",
        ),
        (
            RequestDestination::Worker,
            Directive::WorkerSrc,
            "Creating a worker from '",
        ),
    ] {
        assert_eq!(destination.directive(), directive);
        let own = policy(&format!("{} 'self'", directive.name()));
        let got = violations_of(&[own], destination, "", false, "https://b.example/x");
        let [violation] = got.as_slice() else {
            panic!("{destination:?}: one violation: {got:?}");
        };
        assert_eq!(violation.effective_directive, directive);
        assert!(
            violation.message.starts_with(words),
            "{}",
            violation.message
        );
        assert!(
            violations_of(
                &[policy(&format!("{} 'self'", directive.name()))],
                destination,
                "",
                false,
                "https://a.example/x"
            )
            .is_empty(),
            "{destination:?}"
        );
        // Another kind's directive says nothing of it.
        assert!(
            violations_of(
                &[policy("media-src 'none'")],
                destination,
                "",
                false,
                "https://b.example/x"
            )
            .is_empty()
        );
        let fallen = violations_of(
            &[policy("default-src 'none'")],
            destination,
            "",
            false,
            "https://b.example/x",
        );
        assert_eq!(fallen.len(), 1, "{destination:?}");
        assert!(
            fallen[0]
                .message
                .contains("so 'default-src' is used as a fallback"),
            "{}",
            fallen[0].message
        );
    }
    // A script's and a stylesheet's elements' directives fall back to
    // `script-src` and `style-src` before `default-src`.
    let got = violations_of(
        &[policy("default-src *; script-src 'self'; style-src 'self'")],
        RequestDestination::Script,
        "",
        false,
        "https://b.example/s.js",
    );
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].effective_directive, Directive::ScriptSrcElem);
    assert!(
        got[0].message.ends_with("\"script-src 'self'\". Note that 'script-src-elem' was not explicitly set, so 'script-src' is used as a fallback. The action has been blocked."),
        "{}",
        got[0].message
    );
    assert_eq!(
        violations_of(
            &[policy("default-src 'none'; style-src https://b.example")],
            RequestDestination::Style,
            "",
            false,
            "https://b.example/s.css",
        ),
        []
    );
}

/// A script's or a stylesheet's element whose nonce the governing list
/// has is allowed whatever its URL; any other request's nonce doesn't
/// count, nor does a nonce another directive has.
#[test]
fn a_nonce_allows_a_scripts_or_a_stylesheets_request() {
    for (destination, name) in [
        (RequestDestination::Script, "script-src"),
        (RequestDestination::Style, "style-src"),
    ] {
        let policies = [policy(&format!("{name} 'nonce-abc' 'self'"))];
        let elsewhere = "https://b.example/x";
        assert!(violations_of(&policies, destination, "abc", true, elsewhere).is_empty());
        assert!(violations_of(&policies, destination, "abc", false, elsewhere).is_empty());
        assert_eq!(
            violations_of(&policies, destination, "abd", false, elsewhere).len(),
            1
        );
        assert_eq!(
            violations_of(&policies, destination, "", false, elsewhere).len(),
            1
        );
        // The fallback's nonces, the governing list's.
        let fallen = [policy("default-src 'nonce-abc'")];
        assert!(violations_of(&fallen, destination, "abc", true, elsewhere).is_empty());
        // Not the other kind's.
        let other = if name == "script-src" {
            "style-src"
        } else {
            "script-src"
        };
        let others = [policy(&format!("default-src 'self'; {other} 'nonce-abc'"))];
        assert_eq!(
            violations_of(&others, destination, "abc", true, elsewhere).len(),
            1
        );
    }
    for destination in [
        RequestDestination::Empty,
        RequestDestination::Font,
        RequestDestination::Image,
        RequestDestination::Media,
    ] {
        let policies = [policy("default-src 'nonce-abc'")];
        assert_eq!(
            violations_of(&policies, destination, "abc", false, "https://a.example/x").len(),
            1,
            "{destination:?}"
        );
    }
}

/// A sound's request is asked of `media-src`, or of `default-src` without one.
#[test]
fn a_sound_is_asked_of_media_src() {
    let song = url("https://b.example/song.mp3");
    let refused = |text| {
        let metadata = FetchMetadata::default();
        let policies = [policy(text)];
        let media = RequestDestination::Media;
        let violations = violations_of_request(&policies, media, &metadata, &song, &song, false);
        violations
            .first()
            .map(|violation| violation.effective_directive)
    };
    assert_eq!(refused("media-src 'self'"), Some(Directive::MediaSrc));
    assert_eq!(refused("default-src 'self'"), Some(Directive::MediaSrc));
    assert_eq!(refused("default-src 'self'; media-src *"), None);
    assert_eq!(refused("img-src 'self'; connect-src 'self'"), None);
}

/// With `'strict-dynamic'`, a script the parser didn't insert is allowed
/// and one it did is refused, whatever the list's places say; a nonce
/// still allows either. A stylesheet's list's `'strict-dynamic'` counts
/// for nothing.
#[test]
fn strict_dynamic_counts_whether_the_parser_inserted_a_script() {
    let policies = [policy(
        "script-src 'strict-dynamic' 'nonce-abc' https://a.example",
    )];
    let listed = "https://a.example/s.js";
    let other = "https://b.example/s.js";
    let script = RequestDestination::Script;
    assert!(violations_of(&policies, script, "", false, other).is_empty());
    assert!(violations_of(&policies, script, "", false, listed).is_empty());
    assert!(violations_of(&policies, script, "abc", true, other).is_empty());
    let got = violations_of(&policies, script, "", true, other);
    assert_eq!(got.len(), 1);
    assert!(
        got[0].message.ends_with("https://a.example\". Note that 'script-src-elem' was not explicitly set, so 'script-src' is used as a fallback. The action has been blocked."),
        "{}",
        got[0].message
    );
    // One its places allow is refused all the same, and said why.
    let got = violations_of(&policies, script, "", true, listed);
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].message,
        "Loading the script 'https://a.example/s.js' violates the following Content Security Policy directive: \"script-src 'strict-dynamic' 'nonce-abc' https://a.example\". Note that 'strict-dynamic' is present, so host-based allowlisting is disabled. Note that 'script-src-elem' was not explicitly set, so 'script-src' is used as a fallback. The action has been blocked."
    );
    // The fallback's, the governing list's.
    let fallen = [policy("default-src 'strict-dynamic'")];
    assert!(violations_of(&fallen, script, "", false, other).is_empty());
    assert_eq!(violations_of(&fallen, script, "", true, other).len(), 1);
    // Not a stylesheet's.
    let styles = [policy("style-src 'strict-dynamic' https://a.example")];
    let style = RequestDestination::Style;
    assert_eq!(
        violations_of(&styles, style, "", false, "https://b.example/s.css").len(),
        1
    );
    assert!(violations_of(&styles, style, "", true, "https://a.example/s.css").is_empty());
    // Nor any other kind's.
    let connects = [policy("default-src 'strict-dynamic' https://a.example")];
    assert!(
        violations_of(
            &connects,
            RequestDestination::Empty,
            "",
            true,
            "https://a.example/x"
        )
        .is_empty()
    );
}

/// A worker's script is never the parser's: `'strict-dynamic'` in the list
/// that governs `worker-src` allows it whatever its URL, in `worker-src`
/// itself or a list it falls back to.
#[test]
fn strict_dynamic_allows_a_worker() {
    let worker = RequestDestination::Worker;
    let other = "https://b.example/w.js";
    for text in [
        "worker-src 'strict-dynamic' https://a.example",
        "script-src 'strict-dynamic' 'nonce-abc'",
        "default-src 'strict-dynamic'",
    ] {
        assert!(
            violations_of(&[policy(text)], worker, "", false, other).is_empty(),
            "{text}"
        );
    }
    // Not where the governing list is another without it.
    let got = violations_of(
        &[policy(
            "worker-src https://a.example; script-src 'strict-dynamic'",
        )],
        worker,
        "",
        false,
        other,
    );
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].message,
        "Creating a worker from 'https://b.example/w.js' violates the following Content Security Policy directive: \"worker-src https://a.example\". The action has been blocked."
    );
}

/// What each directive's message starts with, as Chromium has it.
#[test]
fn each_directive_has_chromiums_words_for_its_load() {
    for (directive, words) in [
        (Directive::BaseUri, "Setting the document's base URI to '"),
        (Directive::ConnectSrc, "Connecting to '"),
        (Directive::DefaultSrc, "Fetching content from '"),
        (Directive::FontSrc, "Loading the font '"),
        (Directive::FormAction, "Sending form data to '"),
        (Directive::ImgSrc, "Loading the image '"),
        (Directive::ManifestSrc, "Loading a manifest from '"),
        (Directive::MediaSrc, "Loading media from  '"),
        (Directive::ObjectSrc, "Loading plugin data from '"),
        (Directive::ScriptSrc, "Loading the script '"),
        (Directive::ScriptSrcAttr, "Loading the script '"),
        (Directive::ScriptSrcElem, "Loading the script '"),
        (Directive::StyleSrc, "Loading the stylesheet '"),
        (Directive::StyleSrcAttr, "Loading the stylesheet '"),
        (Directive::StyleSrcElem, "Loading the stylesheet '"),
        (Directive::WorkerSrc, "Creating a worker from '"),
    ] {
        assert_eq!(loading_what(directive), words, "{directive:?}");
    }
}

/// A URL of up to 1024 bytes is shown whole; a longer one as its first
/// 511 and last 510 around three dots (1024 in all).
#[test]
fn a_long_url_is_elided_in_the_middle() {
    let of_length = |length: usize| {
        let head = "https://a.example/";
        format!("{head}{}", "x".repeat(length - head.len() - 1)) + "z"
    };
    let whole = of_length(1024);
    assert_eq!(elided(&whole), whole);
    let long = of_length(1025);
    let shown = elided(&long);
    assert_eq!(shown.len(), 1024);
    assert_eq!(&shown[..511], &long[..511]);
    assert_eq!(&shown[511..514], "...");
    assert_eq!(&shown[514..], &long[1025 - 510..]);
    assert!(shown.ends_with("xz"));
    let longer = of_length(4000);
    assert_eq!(elided(&longer).len(), 1024);
    assert_eq!(&elided(&longer)[514..], &longer[4000 - 510..]);
    // In a message too.
    let target = url(&long);
    let got = violations_of_request(
        &[policy("img-src 'none'")],
        RequestDestination::Image,
        &FetchMetadata::default(),
        &target,
        &target,
        false,
    );
    assert!(got[0].message.contains(&*shown), "{}", got[0].message);
    assert!(!got[0].message.contains(&long));
}

/// A report tells of an HTTP(S) or WebSocket URL without its fragment and
/// credentials, and of any other by its scheme alone.
#[test]
fn a_url_is_stripped_for_a_report() {
    for (given, told) in [
        (
            "https://user:secret@a.example:8443/p/q?x=1#frag",
            "https://a.example:8443/p/q?x=1",
        ),
        ("http://a.example/", "http://a.example/"),
        ("http://user@a.example/#", "http://a.example/"),
        ("ws://a.example/s#f", "ws://a.example/s"),
        ("wss://u:p@a.example/s", "wss://a.example/s"),
        ("data:image/png;base64,AAAA", "data"),
        ("blob:https://a.example/1234", "blob"),
        ("about:blank", "about"),
        ("file:///home/me/secret.html", "file"),
        ("ftp://a.example/f", "ftp"),
    ] {
        assert_eq!(strip_url_for_report(&url(given)), told, "{given}");
    }
}

/// A document's `'self'` is its URL's, but for a local scheme's, which
/// is its origin's (none for an opaque one).
#[test]
fn a_documents_self_is_its_urls_or_its_origins() {
    let parent = url("https://a.example:8443/page").origin();
    let opaque = url::Origin::new_opaque();
    let own = SelfSource::new("https", "a.example", Some(8443));
    let none = SelfSource::new("", "", None);
    for local in [
        "about:blank",
        "about:srcdoc",
        "blob:https://b.example/1",
        "data:text/html,x",
    ] {
        assert_eq!(
            SelfSource::of_document(&url(local), &parent),
            own,
            "{local}"
        );
        assert_eq!(
            SelfSource::of_document(&url(local), &opaque),
            none,
            "{local}"
        );
    }
    // Its URL's, whatever its origin (a sandboxed document's is opaque).
    for origin in [&parent, &opaque] {
        assert_eq!(
            SelfSource::of_document(&url("http://c.example/x"), origin),
            SelfSource::new("http", "c.example", Some(80))
        );
        assert_eq!(
            SelfSource::of_document(&url("file:///tmp/x.html"), origin),
            SelfSource::new("file", "", None)
        );
    }
}

#[test]
fn an_origins_self_is_its_tuple_and_an_opaque_ones_matches_nothing() {
    let own = SelfSource::of_origin(&url("http://a.example:8080/x").origin());
    assert_eq!(own, SelfSource::new("http", "a.example", Some(8080)));
    let none = SelfSource::of_origin(&url::Origin::new_opaque());
    assert_eq!(none, SelfSource::new("", "", None));
    let policy = Policy::parse(
        "img-src 'self'",
        Disposition::Enforce,
        Delivery::Meta,
        &none,
    );
    for asked in ["data:image/png,x", "https://a.example/x.png", "about:blank"] {
        assert!(
            policy
                .refuses_url(Directive::ImgSrc, &url(asked), false)
                .is_some(),
            "{asked}"
        );
    }
}

/// A `<meta>`'s policies are added while the document has room for all
/// of them; past it, the policy that refuses everything is, once.
#[test]
fn a_metas_policies_are_added_within_the_limit_or_everything_is_refused() {
    let own = SelfSource::new("https", "a.example", Some(443));
    let meta = |text: &str| parse(text, Disposition::Enforce, Delivery::Meta, &own);
    let texts = |policies: &[Policy]| -> Vec<String> {
        policies
            .iter()
            .map(|policy| policy.text().to_owned())
            .collect()
    };
    let deny = deny_all(&own);

    let (added, over) = added_by_meta(&[], meta("img-src a.example, img-src b.example"), &own);
    assert_eq!(texts(&added), ["img-src a.example", "img-src b.example"]);
    assert_eq!(over, None);

    // Exactly the room left, then one more than it.
    let current = meta(&vec!["img-src *"; MAX_POLICIES - 2].join(","));
    assert_eq!(current.len(), MAX_POLICIES - 2);
    let (added, over) = added_by_meta(&current, meta("img-src a.example, img-src b.example"), &own);
    assert_eq!(added.len(), 2);
    assert_eq!(over, None);
    let (added, over) = added_by_meta(
        &current,
        meta("img-src a.example, img-src b.example, img-src c.example"),
        &own,
    );
    assert_eq!(added, std::slice::from_ref(&deny));
    assert_eq!(over, Some(OverLimit::TooManyPolicies));

    // Full, and more than full (the list with the one that refuses
    // everything in it): nothing wraps, nothing more is added.
    let mut full = meta(&vec!["img-src *"; MAX_POLICIES].join(","));
    let (added, over) = added_by_meta(&full, meta("img-src a.example"), &own);
    assert_eq!(added, std::slice::from_ref(&deny));
    assert_eq!(over, Some(OverLimit::TooManyPolicies));
    full.extend(added);
    let (added, over) = added_by_meta(&full, meta("img-src a.example"), &own);
    assert!(added.is_empty());
    assert_eq!(over, Some(OverLimit::TooManyPolicies));
    assert!(deny_all_once(&full, &own).is_empty());
    assert_eq!(
        deny_all_once(&full[..MAX_POLICIES], &own),
        std::slice::from_ref(&deny)
    );
    assert_eq!(deny_all_once(&[], &own), std::slice::from_ref(&deny));

    // One too long, with room.
    let long = format!("img-src {}", "a".repeat(MAX_POLICY_TEXT_BYTES));
    let (added, over) = added_by_meta(&[], meta(&long), &own);
    assert_eq!(added, [deny]);
    assert_eq!(over, Some(OverLimit::PolicyTooLong));
    // Nothing given, nothing added, however full.
    assert_eq!(added_by_meta(&full, Vec::new(), &own), (Vec::new(), None));
}

#[test]
fn report_to_and_report_uri_parsing_override_and_serializers() {
    let base = Url::parse("https://example.test/page.html").unwrap();
    let self_source = SelfSource::of_url(&base);

    // report-to single token, multiple tokens (first wins + warning), empty (warning), invalid token.
    let p_one = Policy::parse(
        "img-src 'none'; report-to csp-group",
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_one.report_to(), Some("csp-group"));
    assert!(p_one.errors().is_empty());

    let p_multi = Policy::parse(
        "img-src 'none'; report-to first-ep second-ep",
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_multi.report_to(), Some("first-ep"));
    assert!(
        p_multi
            .errors()
            .iter()
            .any(|e| e.contains("more than one endpoint"))
    );

    let p_empty = Policy::parse(
        "img-src 'none'; report-to   ",
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_empty.report_to(), None);
    assert!(
        p_empty
            .errors()
            .iter()
            .any(|e| e.contains("requires a single token"))
    );

    let p_bad_token = Policy::parse(
        r#"img-src 'none'; report-to "quoted""#,
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_bad_token.report_to(), None);

    // report-to is allowed in <meta>, whereas report-uri is ignored in <meta>.
    let p_meta = Policy::parse(
        "img-src 'none'; report-to meta-ep; report-uri /ignored",
        Disposition::Enforce,
        Delivery::Meta,
        &self_source,
    );
    assert_eq!(p_meta.report_to(), Some("meta-ep"));
    assert!(p_meta.report_uris().is_empty());

    // report-to overrides report-uri regardless of directive order.
    let p_override_1 = Policy::parse(
        "img-src 'none'; report-uri /a /b; report-to ep1",
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_override_1.report_to(), Some("ep1"));
    assert_eq!(p_override_1.report_uris(), ["/a", "/b"]);
    assert!(p_override_1.effective_report_uris().is_empty());

    let p_override_2 = Policy::parse(
        "img-src 'none'; report-to ep1; report-uri /a",
        Disposition::Enforce,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_override_2.report_to(), Some("ep1"));
    assert!(p_override_2.effective_report_uris().is_empty());

    // report-uri without report-to preserves multiple URIs (capped at MAX_REPORT_URIS).
    let many_uris = (0..(MAX_REPORT_URIS + 5))
        .map(|i| format!("/r/{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let p_uris = Policy::parse(
        &format!("img-src 'none'; report-uri {many_uris}"),
        Disposition::Report,
        Delivery::Header,
        &self_source,
    );
    assert_eq!(p_uris.report_to(), None);
    assert_eq!(p_uris.effective_report_uris().len(), MAX_REPORT_URIS);
    assert_eq!(p_uris.effective_report_uris()[0], "/r/0");

    // violations_of_request carries effective reporting targets.
    let blocked = Url::parse("https://example.test/fail.png").unwrap();
    let violations = violations_of_request(
        &[p_override_1, p_uris],
        RequestDestination::Image,
        &FetchMetadata::default(),
        &blocked,
        &blocked,
        false,
    );
    assert_eq!(violations.len(), 2);
    assert_eq!(violations[0].report_to.as_deref(), Some("ep1"));
    assert!(violations[0].report_uris.is_empty());
    assert_eq!(violations[1].report_to, None);
    assert_eq!(violations[1].report_uris.len(), MAX_REPORT_URIS);

    // JSON serializers: Reporting API camelCase & legacy csp-report kebab-case.
    let fields = CspViolationReportFields {
        document_url: "https://example.test/page".to_owned(),
        referrer: String::new(),
        blocked_url: "https://example.test/fail.png".to_owned(),
        effective_directive: "img-src".to_owned(),
        original_policy: "img-src 'none'; report-to \"ep\"".to_owned(),
        source_file: None,
        sample: String::new(),
        disposition: Disposition::Enforce,
        status_code: 200,
        line_number: None,
        column_number: None,
    };
    let api_json = fields.to_reporting_api_json();
    assert_eq!(
        api_json,
        r#"{"documentURL":"https://example.test/page","referrer":"","blockedURL":"https://example.test/fail.png","effectiveDirective":"img-src","originalPolicy":"img-src 'none'; report-to \"ep\"","sourceFile":null,"sample":"","disposition":"enforce","statusCode":200,"lineNumber":null,"columnNumber":null}"#
    );
    let legacy_json = fields.to_legacy_csp_report_json();
    assert_eq!(
        legacy_json,
        r#"{"csp-report":{"document-uri":"https://example.test/page","referrer":"","violated-directive":"img-src","effective-directive":"img-src","original-policy":"img-src 'none'; report-to \"ep\"","disposition":"enforce","blocked-uri":"https://example.test/fail.png","status-code":200,"script-sample":""}}"#
    );

    let with_loc = CspViolationReportFields {
        source_file: Some("https://example.test/a.js".to_owned()),
        disposition: Disposition::Report,
        line_number: Some(12),
        column_number: Some(4),
        ..fields
    };
    let with_loc_api = with_loc.to_reporting_api_json();
    assert!(with_loc_api.contains(r#""sourceFile":"https://example.test/a.js""#));
    assert!(with_loc_api.contains(r#""disposition":"report""#));
    assert!(with_loc_api.contains(r#""lineNumber":12,"columnNumber":4"#));
    let with_loc_legacy = with_loc.to_legacy_csp_report_json();
    assert!(with_loc_legacy.contains(r#""line-number":12,"column-number":4"#));
    assert!(with_loc_legacy.contains(r#""source-file":"https://example.test/a.js""#));
    assert!(with_loc_legacy.contains(r#""disposition":"report""#));
}

#[test]
fn sandbox_directive_parses_tokens_reports_invalid_and_unions_policies() {
    use crate::sandbox::SandboxFlags as F;

    let own = SelfSource::new("https", "a.example", Some(443));

    // Empty `sandbox` restricts everything and produces no parse errors.
    let all = Policy::parse("sandbox", Disposition::Enforce, Delivery::Header, &own);
    assert_eq!(all.sandbox_flags(), F::ALL);
    assert!(all.errors().is_empty());

    // Valid tokens lift their corresponding flags.
    let scripts_and_origin = Policy::parse(
        "sandbox allow-scripts allow-same-origin",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    assert!(!scripts_and_origin.sandbox_flags().contains(F::SCRIPTS));
    assert!(
        !scripts_and_origin
            .sandbox_flags()
            .contains(F::AUTOMATIC_FEATURES)
    );
    assert!(!scripts_and_origin.sandbox_flags().contains(F::ORIGIN));
    assert!(scripts_and_origin.sandbox_flags().contains(F::FORMS));
    assert!(scripts_and_origin.errors().is_empty());

    // Invalid tokens emit Chromium's console error while valid tokens still apply.
    let with_invalid = Policy::parse(
        "sandbox bogus allow-forms bogus nope",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    assert!(!with_invalid.sandbox_flags().contains(F::FORMS));
    assert!(with_invalid.sandbox_flags().contains(F::SCRIPTS));
    assert_eq!(
        with_invalid.errors(),
        [
            "Error while parsing the 'sandbox' Content Security Policy directive: 'bogus', 'nope' are invalid sandbox flags."
        ]
    );

    // Duplicate `sandbox` in a single policy keeps only the first directive.
    let dup = Policy::parse(
        "sandbox allow-scripts; sandbox",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    assert!(!dup.sandbox_flags().contains(F::SCRIPTS));
    assert_eq!(
        dup.errors(),
        ["Ignoring duplicate Content-Security-Policy directive 'sandbox'."]
    );

    // Multiple policies (comma-separated / multiple headers) take the stricter union
    // across disjoint restrictions (first restricts FORMS, second restricts SCRIPTS,
    // third has no `sandbox` directive so it must not overwrite earlier policies).
    let combined = of_headers(
        &own,
        &[
            (
                "content-security-policy".to_owned(),
                "sandbox allow-scripts allow-same-origin, sandbox allow-forms allow-same-origin, img-src 'self'"
                    .to_owned(),
            ),
            (
                "content-security-policy-report-only".to_owned(),
                "sandbox".to_owned(),
            ),
        ],
    );
    let flags = sandbox_flags_of(&combined);
    assert!(flags.contains(F::SCRIPTS));
    assert!(flags.contains(F::FORMS));
    assert!(!flags.contains(F::ORIGIN));

    // Report-only and `<meta>` policies ignore `sandbox` and contribute NONE.
    let report_only = Policy::parse("sandbox", Disposition::Report, Delivery::Header, &own);
    let meta = Policy::parse("sandbox", Disposition::Enforce, Delivery::Meta, &own);
    assert_eq!(report_only.sandbox_flags(), F::NONE);
    assert_eq!(meta.sandbox_flags(), F::NONE);
    assert_eq!(sandbox_flags_of(&[report_only, meta]), F::NONE);
}

#[test]
fn insecure_requests_policy_of_unions_enforced_directives_and_ignores_report_only() {
    use crate::mixed_content::InsecureRequestPolicy as P;

    let own = SelfSource::new("https", "a.example", Some(443));
    let none = Policy::parse(
        "img-src 'self'",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    let block_header = Policy::parse(
        "block-all-mixed-content",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    let upgrade_meta = Policy::parse(
        "upgrade-insecure-requests",
        Disposition::Enforce,
        Delivery::Meta,
        &own,
    );
    let block_report_only = Policy::parse(
        "block-all-mixed-content",
        Disposition::Report,
        Delivery::Header,
        &own,
    );
    let upgrade_report_only = Policy::parse(
        "upgrade-insecure-requests",
        Disposition::Report,
        Delivery::Header,
        &own,
    );

    assert_eq!(
        insecure_requests_policy_of(std::slice::from_ref(&none)),
        P::LEAVE_INSECURE_REQUESTS_ALONE
    );
    assert_eq!(
        insecure_requests_policy_of(&[block_report_only, upgrade_report_only]),
        P::LEAVE_INSECURE_REQUESTS_ALONE
    );
    assert_eq!(
        insecure_requests_policy_of(std::slice::from_ref(&block_header)),
        P::BLOCK_ALL_MIXED_CONTENT
    );
    assert_eq!(
        insecure_requests_policy_of(std::slice::from_ref(&upgrade_meta)),
        P::UPGRADE_INSECURE_REQUESTS
    );
    assert_eq!(
        insecure_requests_policy_of(&[none, block_header, upgrade_meta]),
        P::BLOCK_ALL_MIXED_CONTENT | P::UPGRADE_INSECURE_REQUESTS
    );
}

#[test]
fn violations_of_block_all_mixed_content_reports_original_url_and_strips_cross_origin_frames() {
    let own = SelfSource::new("https", "a.example", Some(8443));
    let receiver = url("https://a.example:8443/page").origin();
    let enforce = Policy::parse(
        "block-all-mixed-content; report-uri /report",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    let report_only = Policy::parse(
        "block-all-mixed-content; report-to csp-ep",
        Disposition::Report,
        Delivery::Header,
        &own,
    );
    let unrelated = Policy::parse(
        "img-src https:",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    let policies = [unrelated, enforce, report_only];

    // Same-origin frame redirect: reports the full pre-redirect URL (never the redirect target).
    let before = url(
        "https://a.example:8443/common/redirect.py?location=http%3A%2F%2Fa.example%3A8000%2Ffail.html",
    );
    let target = url("http://a.example:8000/fail.html");
    let violations = violations_of_block_all_mixed_content(
        &policies,
        &target,
        &before,
        true,
        true,
        Some(&receiver),
    );
    assert_eq!(violations.len(), 2);
    assert_eq!(
        violations[0].effective_directive,
        Directive::BlockAllMixedContent
    );
    assert_eq!(violations[0].disposition, Disposition::Enforce);
    assert_eq!(violations[0].blocked, Blocked::Url(before.clone()));
    assert!(violations[0].message.is_empty());
    assert_eq!(violations[0].report_uris, ["/report"]);
    assert_eq!(violations[1].disposition, Disposition::Report);
    assert_eq!(violations[1].report_to.as_deref(), Some("csp-ep"));

    // Cross-origin frame redirect: strips pre-redirect URL to its origin.
    let cross_before = url("https://b.example:8443/secret?token=1");
    let cross_violations = violations_of_block_all_mixed_content(
        &policies,
        &target,
        &cross_before,
        true,
        true,
        Some(&receiver),
    );
    assert_eq!(
        cross_violations[0].blocked,
        Blocked::Url(url("https://b.example:8443/"))
    );

    // Non-redirected subresource block: reports the target URL directly.
    let sub_violations = violations_of_block_all_mixed_content(
        &policies,
        &target,
        &target,
        false,
        false,
        Some(&receiver),
    );
    assert_eq!(sub_violations[0].blocked, Blocked::Url(target));
}

#[test]
fn report_only_policies_evaluate_pre_upgrade_url_while_enforce_evaluates_upgraded() {
    let own = SelfSource::new("https", "a.example", Some(443));
    let enforce = Policy::parse(
        "img-src https:; frame-src https:",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    );
    let report_only = Policy::parse(
        "img-src https:; frame-src https:",
        Disposition::Report,
        Delivery::Header,
        &own,
    );
    let policies = [enforce, report_only];
    let orig = Url::parse("http://a.example/pic.png").unwrap();
    let upgraded = Url::parse("https://a.example/pic.png").unwrap();

    let req_violations = violations_of_request_with_pre_upgrade(
        &policies,
        RequestDestination::Image,
        &FetchMetadata::default(),
        &upgraded,
        &upgraded,
        Some(&orig),
        false,
    );
    assert_eq!(req_violations.len(), 1);
    assert_eq!(req_violations[0].disposition, Disposition::Report);
    assert!(!req_violations[0].blocks());
    assert_eq!(req_violations[0].blocked, Blocked::Url(orig.clone()));

    let receiver = Url::parse("https://a.example/").unwrap().origin();
    let nav_violations = violations_of_navigation_with_pre_upgrade(
        &policies,
        NavigationCheck::Frame,
        &upgraded,
        &upgraded,
        Some(&orig),
        false,
        &receiver,
    );
    assert_eq!(nav_violations.len(), 1);
    assert_eq!(nav_violations[0].disposition, Disposition::Report);
    assert!(!nav_violations[0].blocks());
    assert_eq!(
        nav_violations[0].blocked,
        Blocked::Url(Url::parse("http://a.example/").unwrap())
    );
}

/// A hash source's digest, as the content's would be.
fn digest_of(source: &str) -> Hash {
    parse_hash(source).unwrap()
}

/// `content` of `kind` asked of `policies`, with `nonce`, `parser_inserted`
/// and `digests`; its SHA-256 for a message `bhHH…` (`alert(1)`'s).
fn inline_violations(
    policies: &[Policy],
    kind: InlineType,
    nonce: &str,
    parser_inserted: bool,
    digests: &[Hash],
) -> Vec<Violation> {
    let check = InlineCheck {
        kind,
        nonce,
        parser_inserted,
        digests,
        source: "alert(1)",
    };
    violations_of_inline(policies, &check, || {
        digest_of("'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='").digest
    })
}

fn inline_refused(text: &str, kind: InlineType) -> bool {
    !inline_violations(&[policy(text)], kind, "", true, &[]).is_empty()
}

/// Inline content is asked of its kind's directive, which falls back along
/// its chain; a policy that says nothing of it lets it be.
#[test]
fn inline_content_is_asked_of_its_kinds_directive() {
    assert_eq!(InlineType::Script.directive(), Directive::ScriptSrcElem);
    assert_eq!(InlineType::Navigation.directive(), Directive::ScriptSrcElem);
    assert_eq!(
        InlineType::ScriptAttribute.directive(),
        Directive::ScriptSrcAttr
    );
    assert_eq!(InlineType::Style.directive(), Directive::StyleSrcElem);
    assert_eq!(
        InlineType::StyleAttribute.directive(),
        Directive::StyleSrcAttr
    );
    for (kind, directives, not_of) in [
        (
            InlineType::Script,
            ["script-src-elem", "script-src", "default-src"],
            "img-src 'none'; script-src-attr 'none'; style-src-attr 'none'",
        ),
        (
            InlineType::Navigation,
            ["script-src-elem", "script-src", "default-src"],
            "img-src 'none'; script-src-attr 'none'; style-src-attr 'none'",
        ),
        (
            InlineType::ScriptAttribute,
            ["script-src-attr", "script-src", "default-src"],
            "img-src 'none'; script-src-elem 'none'; style-src-attr 'none'",
        ),
        (
            InlineType::Style,
            ["style-src-elem", "style-src", "default-src"],
            "img-src 'none'; script-src-attr 'none'; style-src-attr 'none'",
        ),
        (
            InlineType::StyleAttribute,
            ["style-src-attr", "style-src", "default-src"],
            "img-src 'none'; script-src-attr 'none'; style-src-elem 'none'",
        ),
    ] {
        for (at, name) in directives.iter().enumerate() {
            // Each one governs, though another the chain has after it
            // would allow.
            let allowing = directives
                .get(at + 1..)
                .unwrap_or_default()
                .iter()
                .map(|after| format!("; {after} 'unsafe-inline'"))
                .collect::<String>();
            let got = inline_violations(
                &[policy(&format!("{name} 'self'{allowing}"))],
                kind,
                "",
                true,
                &[],
            );
            let [violation] = got.as_slice() else {
                panic!("{name} governs {kind:?}: {got:?}");
            };
            assert_eq!(violation.effective_directive, kind.directive());
            assert_eq!(violation.blocked, Blocked::Inline);
        }
        assert!(!inline_refused(not_of, kind), "{kind:?} isn't of these");
    }
    assert!(!inline_refused("script-src 'none'", InlineType::Style));
    assert!(!inline_refused("style-src 'none'", InlineType::Script));
}

/// `'unsafe-inline'` lets inline content be, unless the list has a nonce
/// or a hash, or (for a script, whatever directive governs it)
/// `'strict-dynamic'`.
#[test]
fn unsafe_inline_counts_unless_a_nonce_or_a_hash_is_there() {
    for kind in [
        InlineType::Script,
        InlineType::ScriptAttribute,
        InlineType::Navigation,
        InlineType::Style,
        InlineType::StyleAttribute,
    ] {
        assert!(!inline_refused("default-src 'unsafe-inline'", kind));
        assert!(!inline_refused("default-src 'UNSAFE-INLINE'", kind));
        assert!(inline_refused(
            "default-src 'unsafe-inline' 'nonce-abc'",
            kind
        ));
        // A hash, though not of this content.
        assert!(inline_refused(
            "default-src 'unsafe-inline' 'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='",
            kind
        ));
    }
    for (kind, refused) in [
        (InlineType::Script, true),
        (InlineType::ScriptAttribute, true),
        (InlineType::Navigation, true),
        (InlineType::Style, false),
        (InlineType::StyleAttribute, false),
    ] {
        assert_eq!(
            inline_refused("default-src 'unsafe-inline' 'strict-dynamic'", kind),
            refused,
            "{kind:?}"
        );
    }
}

/// The element's nonce, one the list has, lets its content be; an element
/// with none (or one not nonceable, which the caller gives as none)
/// matches no nonce.
#[test]
fn a_nonce_lets_inline_content_be() {
    let policies = [policy("script-src 'nonce-abc'; style-src 'nonce-def'")];
    for (kind, nonce, refused) in [
        (InlineType::Script, "abc", false),
        (InlineType::Script, " abc ", false),
        (InlineType::Script, "def", true),
        (InlineType::Script, "", true),
        (InlineType::Style, "def", false),
        (InlineType::Style, "abc", true),
        // An attribute's or a URL's content has no element's nonce to
        // count, whatever it is given.
        (InlineType::ScriptAttribute, "abc", true),
        (InlineType::Navigation, "abc", true),
        (InlineType::StyleAttribute, "def", true),
    ] {
        assert_eq!(
            !inline_violations(&policies, kind, nonce, true, &[]).is_empty(),
            refused,
            "{kind:?} with {nonce:?}"
        );
    }
}

/// A digest of the content one of the list's hashes is lets it be, any
/// of the three algorithms, the hash written in base64 or base64url; one
/// of another algorithm or content doesn't.
#[test]
fn a_hash_of_the_content_lets_it_be() {
    let sha256 = digest_of("'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='");
    let sha384 =
        digest_of("'sha384-HT2E9NfWiuQ/w1PRai+hTyqW16NIoCGA/m8VQDUopfAtcz6YQjtsMmQd5uRbVDpW'");
    let sha512 = digest_of(
        "'sha512-+uuYUxxe7oWIShQrWEmMn/fixz/rxDP4qcAZddXLDM3nN8/tpk1ZC2jXQk6N+mXE65jwfzNVUJL/qjA3y9KbuQ=='",
    );
    let all = [sha256.clone(), sha384, sha512];
    for (text, refused) in [
        (
            "script-src 'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='",
            false,
        ),
        // base64url, without its padding.
        (
            "script-src 'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF-pI'",
            false,
        ),
        (
            "script-src 'sha384-HT2E9NfWiuQ/w1PRai+hTyqW16NIoCGA/m8VQDUopfAtcz6YQjtsMmQd5uRbVDpW'",
            false,
        ),
        (
            "script-src 'sha512-+uuYUxxe7oWIShQrWEmMn/fixz/rxDP4qcAZddXLDM3nN8/tpk1ZC2jXQk6N+mXE65jwfzNVUJL/qjA3y9KbuQ=='",
            false,
        ),
        // `p {}`'s.
        (
            "script-src 'sha256-SNJDlN1Iy2mnt7DOjQIyDb2LQE6O5PQiSZomcdzawQ4='",
            true,
        ),
    ] {
        assert_eq!(
            !inline_violations(&[policy(text)], InlineType::Script, "", true, &all).is_empty(),
            refused,
            "{text}"
        );
    }
    // The digest of an algorithm the list's hash isn't: no match.
    let sha256_only = [sha256];
    assert!(
        !inline_violations(
            &[policy(
                "style-src 'sha384-HT2E9NfWiuQ/w1PRai+hTyqW16NIoCGA/m8VQDUopfAtcz6YQjtsMmQd5uRbVDpW'"
            )],
            InlineType::Style,
            "",
            true,
            &sha256_only,
        )
        .is_empty()
    );
}

/// An attribute's or a URL's content is let be by a hash of it only with
/// `'unsafe-hashes'` in the same list (CSP3's unsafe-hashes flag): a
/// `<script>`'s and a `<style>`'s need none.
#[test]
fn a_hash_lets_an_attribute_or_a_url_be_with_unsafe_hashes() {
    let own = [digest_of(
        "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='",
    )];
    let refused =
        |text: &str, kind| !inline_violations(&[policy(text)], kind, "", true, &own).is_empty();
    let hash = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";
    for kind in [
        InlineType::ScriptAttribute,
        InlineType::Navigation,
        InlineType::StyleAttribute,
    ] {
        assert!(refused(&format!("default-src {hash}"), kind), "{kind:?}");
        assert!(
            !refused(&format!("default-src 'unsafe-hashes' {hash}"), kind),
            "{kind:?}"
        );
        assert!(
            !refused(&format!("default-src 'UNSAFE-HASHES' {hash}"), kind),
            "{kind:?}"
        );
        // `'unsafe-hashes'` of a list that doesn't govern counts for nothing.
        assert!(
            refused(
                &format!("default-src {hash}; img-src 'unsafe-hashes'"),
                kind
            ),
            "{kind:?}"
        );
        // Nor does it let what isn't hashed be.
        assert!(refused("default-src 'unsafe-hashes'", kind), "{kind:?}");
    }
    for kind in [InlineType::Script, InlineType::Style] {
        assert!(!refused(&format!("default-src {hash}"), kind), "{kind:?}");
    }
}

/// `'strict-dynamic'` lets a `<script>` the parser didn't insert be, as
/// Blink has it (WPT's `script-src-strict_dynamic_non_parser_inserted`),
/// not one it did, nor a `<style>`, an attribute or a URL.
#[test]
fn strict_dynamic_lets_a_script_the_parser_didnt_insert_be() {
    let policies = [policy("default-src 'strict-dynamic' 'nonce-abc'")];
    assert!(inline_violations(&policies, InlineType::Script, "", false, &[]).is_empty());
    for kind in [
        InlineType::ScriptAttribute,
        InlineType::Navigation,
        InlineType::StyleAttribute,
    ] {
        assert_eq!(
            inline_violations(&policies, kind, "", false, &[]).len(),
            1,
            "{kind:?}"
        );
    }
    assert_eq!(
        inline_violations(&policies, InlineType::Script, "", true, &[]).len(),
        1
    );
    assert_eq!(
        inline_violations(&policies, InlineType::Style, "", false, &[]).len(),
        1
    );
}

/// The digests a check needs are of the algorithms the lists that govern
/// the kind name, each once, in order: none without a hash.
#[test]
fn the_digests_needed_are_of_the_governing_lists_algorithms() {
    let of = |texts: &[&str], kind| {
        let policies: Vec<Policy> = texts.iter().map(|text| policy(text)).collect();
        inline_hash_algorithms(&policies, kind)
    };
    assert_eq!(of(&["script-src 'self'"], InlineType::Script), []);
    assert_eq!(
        of(
            &[
                "script-src 'sha512-AAAA' 'sha256-AAAA'",
                "default-src 'sha256-BBBB' 'sha384-AAAA'"
            ],
            InlineType::Script
        ),
        [
            HashAlgorithm::Sha256,
            HashAlgorithm::Sha384,
            HashAlgorithm::Sha512
        ]
    );
    // `script-src-elem` governs: `script-src`'s hash isn't asked.
    assert_eq!(
        of(
            &["script-src 'sha384-AAAA'; script-src-elem 'sha256-AAAA'"],
            InlineType::Script
        ),
        [HashAlgorithm::Sha256]
    );
    assert_eq!(of(&["script-src 'sha256-AAAA'"], InlineType::Style), []);
    // An attribute's or a URL's need `'unsafe-hashes'` for the hash to
    // count: the lists without it ask for none.
    for kind in [
        InlineType::ScriptAttribute,
        InlineType::Navigation,
        InlineType::StyleAttribute,
    ] {
        assert_eq!(of(&["default-src 'sha256-AAAA'"], kind), [], "{kind:?}");
        assert_eq!(
            of(
                &[
                    "default-src 'sha256-AAAA'",
                    "default-src 'unsafe-hashes' 'sha384-AAAA'"
                ],
                kind
            ),
            [HashAlgorithm::Sha384],
            "{kind:?}"
        );
    }
}

/// An inline violation's message is Blink's `CheckInlineAndReportViolation`'s:
/// the directive that governed as written, what would allow the content
/// (its SHA-256 among it), the fallback to `default-src`, and whether it
/// blocked; `'unsafe-inline'` beside a nonce or a hash said to count for
/// nothing instead.
#[test]
fn an_inline_violation_is_told_as_chromium_tells_it() {
    let message = |policy: Policy, kind| {
        let got = inline_violations(&[policy], kind, "", true, &[]);
        let [violation] = got.as_slice() else {
            panic!("one violation: {got:?}");
        };
        violation.message.clone()
    };
    let hash = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";
    assert_eq!(
        message(policy("script-src 'self'"), InlineType::Script),
        format!(
            "Executing inline script violates the following Content Security Policy directive 'script-src 'self''. Either the 'unsafe-inline' keyword, a hash ({hash}), or a nonce ('nonce-...') is required to enable inline execution. The action has been blocked."
        )
    );
    assert_eq!(
        message(policy("default-src 'self'"), InlineType::Script),
        format!(
            "Executing inline script violates the following Content Security Policy directive 'default-src 'self''. Either the 'unsafe-inline' keyword, a hash ({hash}), or a nonce ('nonce-...') is required to enable inline execution. Note also that 'script-src' was not explicitly set, so 'default-src' is used as a fallback. The action has been blocked."
        )
    );
    assert_eq!(
        message(report_only("default-src 'none'"), InlineType::Style),
        format!(
            "Applying inline style violates the following Content Security Policy directive 'default-src 'none''. Either the 'unsafe-inline' keyword, a hash ({hash}), or a nonce ('nonce-...') is required to enable inline execution. Note also that 'style-src' was not explicitly set, so 'default-src' is used as a fallback. The policy is report-only, so the violation has been logged but no further action has been taken."
        )
    );
    // `script-src` governing `script-src-elem` is no fallback to note.
    assert_eq!(
        message(
            policy("style-src  'unsafe-inline'  'nonce-abc'"),
            InlineType::Style
        ),
        "Applying inline style violates the following Content Security Policy directive 'style-src 'unsafe-inline'  'nonce-abc''. Note that 'unsafe-inline' is ignored if either a hash or nonce value is present in the source list. The action has been blocked."
    );
    // An event handler's and a URL's: no hash of theirs, and the note of
    // `'unsafe-hashes'` while the list hasn't it; a `style` attribute's
    // hash is its own.
    assert_eq!(
        message(policy("script-src 'self'"), InlineType::ScriptAttribute),
        "Executing inline event handler violates the following Content Security Policy directive 'script-src 'self''. Either the 'unsafe-inline' keyword, a hash ('sha256-...'), or a nonce ('nonce-...') is required to enable inline execution. Note that hashes do not apply to event handlers, style attributes and javascript: navigations unless the 'unsafe-hashes' keyword is present. The action has been blocked."
    );
    assert_eq!(
        message(
            policy("default-src 'unsafe-hashes'"),
            InlineType::Navigation
        ),
        "Running the JavaScript URL violates the following Content Security Policy directive 'default-src 'unsafe-hashes''. Either the 'unsafe-inline' keyword, a hash ('sha256-...'), or a nonce ('nonce-...') is required to enable inline execution. Note also that 'script-src' was not explicitly set, so 'default-src' is used as a fallback. The action has been blocked."
    );
    assert_eq!(
        message(policy("style-src-attr 'none'"), InlineType::StyleAttribute),
        format!(
            "Applying inline style violates the following Content Security Policy directive 'style-src-attr 'none''. Either the 'unsafe-inline' keyword, a hash ({hash}), or a nonce ('nonce-...') is required to enable inline execution. Note that hashes do not apply to event handlers, style attributes and javascript: navigations unless the 'unsafe-hashes' keyword is present. The action has been blocked."
        )
    );
    // `'strict-dynamic'` makes `'unsafe-inline'` count for nothing too, but
    // the note is of a nonce or a hash only (Blink's
    // `CSPSourceListIsHashOrNoncePresent`).
    assert_eq!(
        message(
            policy("script-src 'unsafe-inline' 'strict-dynamic'"),
            InlineType::Script
        ),
        format!(
            "Executing inline script violates the following Content Security Policy directive 'script-src 'unsafe-inline' 'strict-dynamic''. Either the 'unsafe-inline' keyword, a hash ({hash}), or a nonce ('nonce-...') is required to enable inline execution. The action has been blocked."
        )
    );
}

/// A message's SHA-256 is the check's own digest of it if it has one, else
/// the one asked for, at most once however many policies are violated,
/// and not at all for none.
#[test]
fn the_messages_digest_is_asked_for_at_most_once() {
    let asked = std::cell::Cell::new(0);
    let check = |policies: &[Policy], digests: &[Hash]| {
        let check = InlineCheck {
            kind: InlineType::Script,
            nonce: "",
            parser_inserted: true,
            digests,
            source: "x",
        };
        violations_of_inline(policies, &check, || {
            asked.set(asked.get() + 1);
            vec![0; 32]
        })
    };
    let two = [
        policy("script-src 'none'"),
        report_only("default-src 'none'"),
    ];
    assert_eq!(check(&two, &[]).len(), 2);
    assert_eq!(asked.get(), 1);
    assert!(check(&[policy("script-src 'unsafe-inline'")], &[]).is_empty());
    assert_eq!(asked.get(), 1);
    let own = digest_of("'sha256-SNJDlN1Iy2mnt7DOjQIyDb2LQE6O5PQiSZomcdzawQ4='");
    let got = check(&[policy("script-src 'sha256-AAAA'")], &[own]);
    assert_eq!(asked.get(), 1, "its own digest told");
    assert!(
        got[0]
            .message
            .contains("'sha256-SNJDlN1Iy2mnt7DOjQIyDb2LQE6O5PQiSZomcdzawQ4='")
    );
    let got = check(&[policy("script-src 'none'")], &[]);
    assert_eq!(asked.get(), 2);
    assert!(
        got[0]
            .message
            .contains("'sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA='"),
        "the one asked for: {}",
        got[0].message
    );
    // An event handler's or a URL's message tells no hash: none asked.
    for kind in [InlineType::ScriptAttribute, InlineType::Navigation] {
        let check = InlineCheck {
            kind,
            nonce: "",
            parser_inserted: true,
            digests: &[],
            source: "x",
        };
        let got = violations_of_inline(&[policy("script-src 'none'")], &check, || {
            asked.set(asked.get() + 1);
            vec![0; 32]
        });
        assert_eq!(got.len(), 1);
        assert_eq!(asked.get(), 2, "{kind:?}");
    }
}

/// An inline violation names `inline`, and with `'report-sample'` in the
/// list that governed, the content's start: without its whitespace, 40
/// characters at most; a policy's reporting targets ride along.
#[test]
fn an_inline_violation_has_a_sample_with_report_sample() {
    let sample = |text: &str, source: &str| {
        let check = InlineCheck {
            kind: InlineType::Style,
            nonce: "",
            parser_inserted: true,
            digests: &[],
            source,
        };
        let got = violations_of_inline(&[policy(text)], &check, || vec![0; 32]);
        let [violation] = got.as_slice() else {
            panic!("one violation: {got:?}");
        };
        assert_eq!(violation.blocked, Blocked::Inline);
        violation.sample.clone()
    };
    assert_eq!(sample("style-src 'none'", "p {}"), "");
    assert_eq!(sample("style-src 'report-sample'", "\n  p {}\n"), "p {}");
    assert_eq!(
        sample("default-src 'self' 'REPORT-SAMPLE'", &"é".repeat(50)),
        "é".repeat(40)
    );
    // `script-src`'s doesn't count for a style.
    assert_eq!(
        sample("script-src 'report-sample'; style-src 'none'", "p {}"),
        ""
    );
    let check = InlineCheck {
        kind: InlineType::Script,
        nonce: "",
        parser_inserted: true,
        digests: &[],
        source: "x",
    };
    let got = violations_of_inline(
        &[policy("script-src 'none'; report-uri /r; report-to g")],
        &check,
        || vec![0; 32],
    );
    assert_eq!(got[0].report_to.as_deref(), Some("g"));
    assert!(got[0].report_uris.is_empty(), "report-to overrides it");
}

/// A string is asked of `script-src` (or `default-src`), never of
/// `script-src-elem` or `-attr`, and let be by `'unsafe-eval'` alone;
/// WebAssembly by `'wasm-unsafe-eval'` too. A policy that says nothing
/// of scripts lets both be.
#[test]
fn a_string_or_wasm_is_asked_of_script_src() {
    let refused = |text: &str, kind| !violations_of_eval(&[policy(text)], kind, "1").is_empty();
    for kind in [EvalKind::Script, EvalKind::Wasm] {
        assert!(refused("script-src 'self'", kind), "{kind:?}");
        assert!(refused("default-src 'self'", kind), "{kind:?}");
        assert!(!refused("script-src 'unsafe-eval'", kind), "{kind:?}");
        assert!(!refused("default-src 'UNSAFE-EVAL'", kind), "{kind:?}");
        assert!(!refused("img-src 'none'", kind), "{kind:?}");
        assert!(
            !refused("script-src 'unsafe-eval'; script-src-elem 'none'", kind),
            "{kind:?}"
        );
        assert!(
            refused("script-src 'self'; script-src-elem 'unsafe-eval'", kind),
            "{kind:?}"
        );
        assert!(
            refused("script-src 'self'; script-src-attr 'unsafe-eval'", kind),
            "{kind:?}"
        );
        // Not even `'unsafe-inline'`, a nonce or a hash.
        assert!(
            refused(
                "script-src 'unsafe-inline' 'nonce-a' 'strict-dynamic'",
                kind
            ),
            "{kind:?}"
        );
    }
    assert!(refused("script-src 'wasm-unsafe-eval'", EvalKind::Script));
    assert!(!refused("script-src 'wasm-unsafe-eval'", EvalKind::Wasm));
    assert!(!refused("default-src 'wasm-unsafe-eval'", EvalKind::Wasm));
}

/// A realm compiles strings unasked unless a policy, a report-only one
/// too, refuses them; WebAssembly doesn't count.
#[test]
fn a_realm_asks_of_strings_while_a_policy_refuses_them() {
    assert!(!refuses_eval(&[], EvalKind::Script));
    assert!(refuses_eval(
        &[policy("script-src 'self'")],
        EvalKind::Script
    ));
    assert!(refuses_eval(
        &[report_only("default-src 'none'")],
        EvalKind::Script
    ));
    assert!(refuses_eval(
        &[policy("img-src 'none'"), report_only("script-src 'self'")],
        EvalKind::Script
    ));
    assert!(!refuses_eval(
        &[policy("script-src 'unsafe-eval'"), policy("img-src 'none'")],
        EvalKind::Script
    ));
    // `script-src-elem`'s doesn't count.
    assert!(refuses_eval(
        &[policy("script-src 'self'; script-src-elem 'unsafe-eval'")],
        EvalKind::Script
    ));
    assert!(!refuses_eval(
        &[policy("script-src 'wasm-unsafe-eval'")],
        EvalKind::Wasm
    ));
    assert!(refuses_eval(&[policy("script-src 'self'")], EvalKind::Wasm));
}

/// A string's violation is told as Chromium tells it: `eval` blocked,
/// `script-src` its effective directive, the directive that governed and
/// its fallback note, a line break before the end; a module's has
/// `wasm-eval` and no line break. The sample is the string's start with
/// `'report-sample'`; each policy's is its own.
#[test]
fn a_string_violation_is_told_as_chromium_tells_it() {
    let [violation] = violations_of_eval(
        &[policy("default-src 'self' 'report-sample'; report-to g")],
        EvalKind::Script,
        "  1 + 1  ",
    )
    .try_into()
    .unwrap();
    assert_eq!(violation.effective_directive, Directive::ScriptSrc);
    assert_eq!(violation.blocked, Blocked::Eval);
    assert_eq!(violation.sample, "1 + 1");
    assert_eq!(violation.report_to.as_deref(), Some("g"));
    assert!(violation.blocks());
    assert_eq!(
        violation.message,
        "Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: \"default-src 'self' 'report-sample'\". Note that 'script-src' was not explicitly set, so 'default-src' is used as a fallback.\n The action has been blocked."
    );
    let [violation] = violations_of_eval(&[report_only("script-src 'self'")], EvalKind::Wasm, "")
        .try_into()
        .unwrap();
    assert_eq!(violation.blocked, Blocked::WasmEval);
    assert_eq!(violation.sample, "");
    assert!(!violation.blocks());
    assert_eq!(
        violation.message,
        "Compiling or instantiating a WebAssembly module violates the following Content Security policy directive because 'unsafe-eval' is not an allowed source of script: \"script-src 'self'\". The policy is report-only, so the violation has been logged but no further action has been taken."
    );
    let got = violations_of_eval(
        &[
            policy("script-src 'self'"),
            policy("script-src 'unsafe-eval'"),
            report_only("default-src 'none'"),
        ],
        EvalKind::Script,
        "x",
    );
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].original_policy, "script-src 'self'");
    assert_eq!(got[0].sample, "", "no 'report-sample'");
    assert_eq!(got[1].original_policy, "default-src 'none'");
    assert_eq!(got[1].disposition, Disposition::Report);
}

#[test]
fn external_script_integrity_hashes_allow_script_src_elem_including_strict_dynamic() {
    let h256 = "sha256-L7/UQ9VWpyG7C9RDEC4ctS5hI3Zcw+ta+haPGlByG9c=";
    let h512 = "sha512-rYCVMxWV5nq8IsMo+UZNObWtEiWGok/vDN8BMoEQi41s0znSes6E1Q2aag3Lw3u2J1w2rqH7uF2ws6FpQhfSOA==";
    let policies = [policy(&format!(
        "script-src 'strict-dynamic' 'ShA256-L7/UQ9VWpyG7C9RDEC4ctS5hI3Zcw+ta+haPGlByG9c=' '{h512}'"
    ))];
    let target = url("https://cdn.example/a.js");

    let check = |dest, raw: &str, redirected: bool| {
        let metadata = FetchMetadata {
            nonce: String::new(),
            parser_inserted: true,
            integrity: crate::sri::parse_metadata(raw),
        };
        violations_of_request(&policies, dest, &metadata, &target, &target, redirected)
    };

    // Single matching hash, multiple matching hashes, and matching + unknown algorithm.
    assert!(check(RequestDestination::Script, h256, false).is_empty());
    assert!(check(RequestDestination::Script, &format!("{h256} {h512}"), false).is_empty());
    assert!(
        check(
            RequestDestination::Script,
            &format!("{h256} sha999-xyz"),
            false
        )
        .is_empty()
    );
    // Allowed across redirects as well.
    assert!(check(RequestDestination::Script, h256, true).is_empty());

    // Empty, mismatched, or partially matching hashes are refused.
    assert_eq!(check(RequestDestination::Script, "", false).len(), 1);
    assert_eq!(
        check(RequestDestination::Script, "sha256-xyz", false).len(),
        1
    );
    assert_eq!(
        check(
            RequestDestination::Script,
            &format!("{h256} sha256-xyz"),
            false
        )
        .len(),
        1
    );

    // Does not apply to stylesheets (`style-src-elem`).
    let style_policies = [policy(&format!("style-src '{h256}'"))];
    let style_meta = FetchMetadata {
        nonce: String::new(),
        parser_inserted: true,
        integrity: crate::sri::parse_metadata(h256),
    };
    assert_eq!(
        violations_of_request(
            &style_policies,
            RequestDestination::Style,
            &style_meta,
            &target,
            &target,
            false,
        )
        .len(),
        1
    );
}
