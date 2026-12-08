//! Fetch's header rules `protocol::network` holds, which the renderer
//! (`Headers`, `fetch()`) and the network service share: the
//! CORS-safelisted request-headers, those a `no-cors` request may carry,
//! and what a CORS-filtered response keeps.

use protocol::network::{
    CredentialsMode, ReferrerPolicy, cors_filtered_headers, cors_unsafe_request_header_names,
    is_cors_safelisted_method, is_cors_safelisted_request_header,
    is_no_cors_safelisted_request_header, is_privileged_no_cors_request_header_name,
};

/// Each name's rule, its value at most 128 bytes long.
#[test]
fn cors_safelisted_request_headers() {
    let safelisted = [
        ("Accept", "text/html, */*"),
        ("Accept-Language", "en-US;q=0.5, *"),
        ("content-language", "de"),
        ("Content-Type", "text/plain;charset=UTF-8"),
        ("Content-Type", "Multipart/Form-Data; boundary=x"),
        ("Content-Type", "application/x-www-form-urlencoded"),
        ("Range", "bytes=0-"),
        ("Range", "bytes=10-20"),
    ];
    for (name, value) in safelisted {
        assert!(
            is_cors_safelisted_request_header(name, value),
            "{name}: {value}"
        );
    }
    let unsafe_ones = [
        ("Accept", "\""),
        ("Accept", "text/html\u{1}"),
        ("Accept-Language", "en@"),
        ("Content-Language", "de/x"),
        ("Content-Type", "application/json"),
        ("Content-Type", "text/plain(x)"),
        ("Content-Type", "not a type"),
        ("Range", "bytes=-500"),
        ("Range", "bytes=20-10"),
        ("Range", "bytes=-"),
        ("Range", "items=0-1"),
        ("Range", "bytes=0-1,3-4"),
        ("X-Machopo", "1"),
    ];
    for (name, value) in unsafe_ones {
        assert!(
            !is_cors_safelisted_request_header(name, value),
            "{name}: {value}"
        );
    }
    assert!(is_cors_safelisted_request_header(
        "Accept",
        &"a".repeat(128)
    ));
    assert!(!is_cors_safelisted_request_header(
        "Accept",
        &"a".repeat(129)
    ));
}

/// A `no-cors` request's headers: the four names, with safelisted values;
/// `Range` is the browser's own.
#[test]
fn no_cors_safelisted_request_headers() {
    assert!(is_no_cors_safelisted_request_header(
        "Content-Type",
        "text/plain"
    ));
    assert!(!is_no_cors_safelisted_request_header(
        "Content-Type",
        "text/html"
    ));
    assert!(!is_no_cors_safelisted_request_header("Range", "bytes=0-1"));
    assert!(is_privileged_no_cors_request_header_name("RANGE"));
    assert!(!is_privileged_no_cors_request_header_name("Accept"));
    assert!(is_cors_safelisted_method("POST"));
    assert!(!is_cors_safelisted_method("PUT"));
    assert!(!is_cors_safelisted_method("post"));
}

/// The names a preflight asks for: the unsafe ones, lowercase, sorted,
/// once each; all of them once the safelisted values pass 1024 bytes.
#[test]
fn cors_unsafe_request_header_names_of_a_list() {
    let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    assert_eq!(
        cors_unsafe_request_header_names(&[
            pair("X-B", "1"),
            pair("Accept", "*/*"),
            pair("Content-Type", "application/json"),
            pair("x-b", "2"),
        ]),
        ["content-type", "x-b"]
    );
    let long = "a".repeat(100);
    let many: Vec<(String, String)> = (0..11).map(|_| pair("Accept-Language", &long)).collect();
    assert_eq!(cors_unsafe_request_header_names(&many), ["accept-language"]);
    assert!(cors_unsafe_request_header_names(&many[..10]).is_empty());
}

/// A CORS-filtered response keeps the safelisted headers and those the
/// server exposes, by name in any case; all of them for `*`, unless the
/// request's credentials are included.
#[test]
fn a_cors_filtered_responses_headers() {
    let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let headers = |expose: &str| {
        vec![
            pair("content-type", "text/plain"),
            pair("cache-control", "no-store"),
            pair("x-secret", "1"),
            pair("x-other", "2"),
            pair("access-control-expose-headers", expose),
        ]
    };
    let names = |headers: Vec<(String, String)>| -> Vec<String> {
        headers.into_iter().map(|(name, _)| name).collect()
    };
    let same_origin = CredentialsMode::SameOrigin;
    assert_eq!(
        names(cors_filtered_headers(headers(""), same_origin)),
        ["content-type", "cache-control"]
    );
    assert_eq!(
        names(cors_filtered_headers(headers(" X-Secret , "), same_origin)),
        ["content-type", "cache-control", "x-secret"]
    );
    assert_eq!(
        names(cors_filtered_headers(headers("*"), same_origin)).len(),
        5
    );
    assert_eq!(
        names(cors_filtered_headers(
            headers("*"),
            CredentialsMode::Include
        )),
        ["content-type", "cache-control"]
    );
    assert_eq!(
        names(cors_filtered_headers(
            headers("*, x-other"),
            CredentialsMode::Include
        )),
        ["content-type", "cache-control", "x-other"]
    );
}

#[test]
fn referrer_policy_parsing_and_round_trip() {
    assert_eq!(std::mem::size_of::<ReferrerPolicy>(), 1);
    assert_eq!(ReferrerPolicy::default(), ReferrerPolicy::Default);
    assert_eq!(
        ReferrerPolicy::Default.effective(),
        ReferrerPolicy::StrictOriginWhenCrossOrigin
    );
    assert_eq!(
        ReferrerPolicy::Default.or_fallback(ReferrerPolicy::Origin),
        ReferrerPolicy::Origin
    );
    assert_eq!(
        ReferrerPolicy::SameOrigin.or_fallback(ReferrerPolicy::Origin),
        ReferrerPolicy::SameOrigin
    );

    let all = [
        (ReferrerPolicy::NoReferrer, "no-referrer"),
        (
            ReferrerPolicy::NoReferrerWhenDowngrade,
            "no-referrer-when-downgrade",
        ),
        (ReferrerPolicy::SameOrigin, "same-origin"),
        (ReferrerPolicy::Origin, "origin"),
        (ReferrerPolicy::StrictOrigin, "strict-origin"),
        (
            ReferrerPolicy::OriginWhenCrossOrigin,
            "origin-when-cross-origin",
        ),
        (
            ReferrerPolicy::StrictOriginWhenCrossOrigin,
            "strict-origin-when-cross-origin",
        ),
        (ReferrerPolicy::UnsafeUrl, "unsafe-url"),
    ];
    assert_eq!(ReferrerPolicy::Default.as_str(), "");
    assert_eq!(ReferrerPolicy::parse_token(""), None);
    assert_eq!(
        ReferrerPolicy::parse_exact(""),
        Some(ReferrerPolicy::Default)
    );
    assert_eq!(ReferrerPolicy::KEYWORDS.len(), all.len() + 1);
    for (policy, text) in all {
        assert_eq!(policy.as_str(), text);
        assert_eq!(policy.effective(), policy);
        assert_eq!(ReferrerPolicy::parse_token(text), Some(policy));
        assert_eq!(
            ReferrerPolicy::parse_token(&text.to_ascii_uppercase()),
            Some(policy)
        );
        assert_eq!(ReferrerPolicy::parse_exact(text), Some(policy));
        assert_eq!(
            ReferrerPolicy::parse_exact(&text.to_ascii_uppercase()),
            None
        );
        assert_eq!(ReferrerPolicy::parse_meta_token(text), Some(policy));
        assert!(ReferrerPolicy::KEYWORDS.contains(&text));
        let json = serde_json::to_string(&policy).expect("serialize");
        let back: ReferrerPolicy = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, policy);
    }

    assert_eq!(
        ReferrerPolicy::parse_meta_token("  NEVER \t"),
        Some(ReferrerPolicy::NoReferrer)
    );
    assert_eq!(
        ReferrerPolicy::parse_meta_token("always"),
        Some(ReferrerPolicy::UnsafeUrl)
    );
    assert_eq!(
        ReferrerPolicy::parse_meta_token("default"),
        Some(ReferrerPolicy::StrictOriginWhenCrossOrigin)
    );
    assert_eq!(
        ReferrerPolicy::parse_meta_token("origin-when-crossorigin"),
        Some(ReferrerPolicy::OriginWhenCrossOrigin)
    );
    assert_eq!(ReferrerPolicy::parse_meta_token(""), None);
    assert_eq!(ReferrerPolicy::parse_meta_token("unknown"), None);
    assert_eq!(ReferrerPolicy::parse_token("never"), None);
}
