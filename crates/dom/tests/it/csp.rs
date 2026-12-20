//! A document's Content Security Policy as its requests meet it: checked
//! in the document that asks, before the list of available images its
//! DOM's documents share; a background's request too; a redirect's, told
//! of by the URL first asked for; what a refusal leaves for the console
//! and for the document's `securitypolicyviolation` task. A `fetch()`'s
//! request refused is queued as refused; what the DOM keeps of each
//! request sent is what its redirects are asked of.

use std::sync::Arc;

use dom::{
    ConsoleLevel, ConsoleSource, CspContext, Cx, Dom, ElementTaskKind, FetchHostRequest,
    FetchRequest, ImageState, ImageTaskAction, NodeRef, QualName, RefusedByPolicy, SentRequest,
};
use site::csp::{Delivery, Disposition, FetchMetadata, Policy, RequestDestination, SelfSource};

/// A document with a window, at `https://example.test/page`, with
/// `policies` as its response's.
fn document<'gc>(cx: &Cx<'_, 'gc>, policies: &[(&str, Disposition)]) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, "https://example.test/page");
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: Arc<[Policy]> = policies
        .iter()
        .map(|(text, disposition)| Policy::parse(text, *disposition, Delivery::Header, &own))
        .collect();
    cx.set_document_content_security_policies(document, policies);
    document
}

fn img<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, src: &str) -> NodeRef<'gc> {
    let element = cx.create_element(document, QualName::html("img"));
    cx.set_attribute(element, "src", src);
    element
}

fn image() -> dom::Image {
    dom::Image::Raster(
        gfx::ImageData::new(vec![0u8; 4]),
        gfx::Size {
            width: 1,
            height: 1,
        },
    )
}

fn run_updates(cx: &Cx<'_, '_>) {
    for element in cx.take_image_updates() {
        cx.run_image_update(element, cx.image_src(element));
    }
}

fn fetched_urls(dom: &Dom) -> Vec<String> {
    dom.take_image_fetches()
        .into_iter()
        .map(|fetch| fetch.key.url)
        .collect()
}

/// `document`'s window's tasks, taken: `violation <blocked> <disposition>`
/// for a `securitypolicyviolation`, `load` or `error` for an image's.
fn tasks<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> Vec<String> {
    let window = cx.window_of(document).unwrap();
    crate::run::take_element_tasks(cx, &[cx.window_context(window)])
        .into_iter()
        .map(|(element, kind, _)| match kind {
            ElementTaskKind::SecurityPolicyViolation(values) => {
                assert_eq!(element.map(|e| cx.node_id(e)), Some(cx.node_id(document)));
                format!(
                    "violation {} {}",
                    values.blocked_uri,
                    if values.report_only {
                        "report"
                    } else {
                        "enforce"
                    }
                )
            }
            ElementTaskKind::Image(ImageTaskAction::Event { load, .. }) => {
                if load { "load" } else { "error" }.to_owned()
            }
            other => panic!("an image's or a violation's task: {other:?}"),
        })
        .collect()
}

/// The security messages left for the console, taken: each one's level,
/// document and how its text starts (up to the URL's closing quote).
fn console(dom: &Dom) -> Vec<(ConsoleLevel, Option<dom::NodeId>, String)> {
    dom.take_console_notes()
        .into_iter()
        .filter(|note| note.source == ConsoleSource::Security)
        .map(|note| {
            let start = note.text.split("' violates").next().unwrap().to_owned();
            (note.level, note.document, start)
        })
        .collect()
}

/// The list of available images is every document's of the DOM, and a
/// document's policy is asked before it: an image another document
/// loaded, or is loading, isn't one a document whose policy refuses its
/// URL shows or waits for. Its request is refused in its microtask, as
/// any: `error`, a violation, nothing fetched.
#[test]
fn a_document_isnt_given_what_the_list_has_for_another() {
    let mut dom = crate::run::dom();
    let (free, strict) = dom.mutate(|cx| {
        let free = document(cx, &[]);
        let strict = document(cx, &[("img-src 'none'", Disposition::Enforce)]);
        // One loaded, one loading, for the document without a policy.
        let loaded = img(cx, free, "https://example.test/loaded.png");
        let loading = img(cx, free, "https://example.test/loading.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/loaded.png", Some(image()), true);
        assert!(matches!(
            cx.image_state(loaded),
            Some(ImageState::Loaded(_))
        ));
        assert!(matches!(cx.image_state(loading), Some(ImageState::Loading)));
        assert_eq!(tasks(cx, free), ["load"]);
        (cx.root(free), cx.root(strict))
    });
    assert_eq!(
        fetched_urls(&dom),
        [
            "https://example.test/loaded.png",
            "https://example.test/loading.png"
        ]
    );
    assert!(console(&dom).is_empty());

    let (first, second) = dom.mutate(|cx| {
        let strict = strict.get(cx.gc);
        let first = img(cx, strict, "https://example.test/loaded.png");
        let second = img(cx, strict, "https://example.test/loading.png");
        // Neither taken at once: nothing told yet, their microtasks queued.
        assert!(!matches!(
            cx.image_state(first),
            Some(ImageState::Loaded(_))
        ));
        assert!(cx.image_update_queued(first) && cx.image_update_queued(second));
        assert!(tasks(cx, strict).is_empty());
        (cx.root(first), cx.root(second))
    });
    assert!(console(&dom).is_empty(), "told once, where it is refused");
    let strict_id = dom.mutate(|cx| {
        let strict = strict.get(cx.gc);
        run_updates(cx);
        for element in [first.get(cx.gc), second.get(cx.gc)] {
            assert!(matches!(cx.image_state(element), Some(ImageState::Failed)));
        }
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://example.test/loaded.png enforce",
                "error",
                "violation https://example.test/loading.png enforce",
                "error"
            ]
        );
        // The one loading comes: the other document's, not this one's.
        cx.image_fetched("https://example.test/loading.png", Some(image()), true);
        assert!(matches!(
            cx.image_state(second.get(cx.gc)),
            Some(ImageState::Failed)
        ));
        let contexts =
            [strict, free.get(cx.gc)].map(|d| cx.window_context(cx.window_of(d).unwrap()));
        let due = crate::run::take_element_tasks(cx, &contexts);
        let [(Some(loaded), ElementTaskKind::Image(_), _)] = due.as_slice() else {
            panic!("the other document's `load` alone: {}", due.len());
        };
        assert_eq!(
            cx.node_id(cx.document_of(*loaded)),
            cx.node_id(free.get(cx.gc))
        );
        cx.node_id(strict)
    });
    assert!(fetched_urls(&dom).is_empty());
    assert_eq!(
        console(&dom),
        [
            (
                ConsoleLevel::Error,
                Some(strict_id),
                "Loading the image 'https://example.test/loaded.png".to_owned()
            ),
            (
                ConsoleLevel::Error,
                Some(strict_id),
                "Loading the image 'https://example.test/loading.png".to_owned()
            ),
        ]
    );
}

/// A background's request is asked of its document's policy too, before
/// the list: one refused is neither had, waited for nor fetched, and
/// tells each time it is asked for (the caller keeps what was refused);
/// one allowed is.
#[test]
fn a_backgrounds_request_is_asked_of_its_documents_policy() {
    let mut dom = crate::run::dom();
    let (free, strict) = dom.mutate(|cx| {
        let free = document(cx, &[]);
        let strict = document(cx, &[("img-src https://ok.test", Disposition::Enforce)]);
        let (free_id, strict_id) = (cx.node_id(free), cx.node_id(strict));
        // The other document's, loaded.
        let none = dom::ReferrerPolicy::Default;
        let ask = |url: &str, document| cx.background_image_with_policy(url, document, None, none);
        assert!(matches!(
            ask("https://example.test/bg.png", free_id),
            Ok(None)
        ));
        cx.image_fetched("https://example.test/bg.png", Some(image()), true);
        assert!(matches!(
            ask("https://example.test/bg.png", free_id),
            Ok(Some(_))
        ));
        for _ in 0..2 {
            assert!(matches!(
                ask("https://example.test/bg.png", strict_id),
                Err(RefusedByPolicy)
            ));
        }
        assert!(
            cx.background_image("https://example.test/bg.png", strict_id, None)
                .is_none()
        );
        assert!(!cx.background_images_loading());
        assert_eq!(
            tasks(cx, strict),
            ["violation https://example.test/bg.png enforce"; 3]
        );
        assert!(matches!(ask("https://ok.test/bg.png", strict_id), Ok(None)));
        assert!(cx.background_images_loading());
        assert!(tasks(cx, strict).is_empty());
        (free_id, strict_id)
    });
    let _ = free;
    assert_eq!(
        fetched_urls(&dom),
        ["https://example.test/bg.png", "https://ok.test/bg.png"]
    );
    let told = console(&dom);
    assert_eq!(told.len(), 3);
    assert!(told.iter().all(|(level, document, text)| {
        *level == ConsoleLevel::Error
            && *document == Some(strict)
            && text == "Loading the image 'https://example.test/bg.png"
    }));
}

/// A redirect is asked of the policies of the document that sent the
/// request: where it leads is matched without its path, and what is
/// told is the URL first asked for. A report-only policy lets it go on
/// and tells; a URL that doesn't parse goes on (its load fails by
/// itself).
#[test]
fn a_redirect_is_asked_of_the_policy_and_told_by_the_url_first_asked_for() {
    let mut dom = crate::run::dom();
    let strict = dom.mutate(|cx| {
        let strict = document(
            cx,
            &[
                (
                    "img-src https://a.test https://b.test/images/",
                    Disposition::Enforce,
                ),
                ("img-src https://a.test", Disposition::Report),
            ],
        );
        let image = RequestDestination::Image;
        let none = &FetchMetadata::default();
        let asked = "https://a.test/hop?to=1#f";
        // Its path doesn't count once redirected; the report-only policy
        // tells of it.
        assert!(cx.csp_allows_redirect(
            CspContext::document(strict),
            image,
            none,
            asked,
            "https://b.test/elsewhere.png"
        ));
        assert_eq!(
            tasks(cx, strict),
            ["violation https://a.test/hop?to=1 report"]
        );
        assert!(!cx.csp_allows_request(
            CspContext::document(strict),
            image,
            none,
            "https://b.test/elsewhere.png"
        ));
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://b.test/elsewhere.png enforce",
                "violation https://b.test/elsewhere.png report"
            ]
        );
        assert!(!cx.csp_allows_redirect(
            CspContext::document(strict),
            image,
            none,
            asked,
            "https://c.test/images/c.png"
        ));
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://a.test/hop?to=1 enforce",
                "violation https://a.test/hop?to=1 report"
            ]
        );
        assert!(cx.csp_allows_redirect(
            CspContext::document(strict),
            image,
            none,
            asked,
            "https://a.test/there.png"
        ));
        assert!(cx.csp_allows_redirect(
            CspContext::document(strict),
            image,
            none,
            asked,
            "not a url"
        ));
        assert!(cx.csp_allows_request(CspContext::document(strict), image, none, "not a url"));
        // What it asked for told as the redirect's own, were it not to
        // parse.
        assert!(!cx.csp_allows_redirect(
            CspContext::document(strict),
            image,
            none,
            "not a url",
            "https://c.test/c.png"
        ));
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://c.test/c.png enforce",
                "violation https://c.test/c.png report"
            ]
        );
        cx.node_id(strict)
    });
    let told = console(&dom);
    // The console names where the redirect led (the page's own console),
    // an error for what was refused and a note for what was only told.
    assert_eq!(
        told,
        [
            (
                ConsoleLevel::Info,
                Some(strict),
                "Loading the image 'https://b.test/elsewhere.png".to_owned()
            ),
            (
                ConsoleLevel::Error,
                Some(strict),
                "Loading the image 'https://b.test/elsewhere.png".to_owned()
            ),
            (
                ConsoleLevel::Info,
                Some(strict),
                "Loading the image 'https://b.test/elsewhere.png".to_owned()
            ),
            (
                ConsoleLevel::Error,
                Some(strict),
                "Loading the image 'https://c.test/images/c.png".to_owned()
            ),
            (
                ConsoleLevel::Info,
                Some(strict),
                "Loading the image 'https://c.test/images/c.png".to_owned()
            ),
            (
                ConsoleLevel::Error,
                Some(strict),
                "Loading the image 'https://c.test/c.png".to_owned()
            ),
            (
                ConsoleLevel::Info,
                Some(strict),
                "Loading the image 'https://c.test/c.png".to_owned()
            ),
        ]
    );
}

/// Asking whether a request would be allowed tells nothing; only an
/// enforced policy's refusal counts. A document without a policy allows
/// everything, with nothing parsed or told.
#[test]
fn asking_whether_a_request_would_be_allowed_tells_nothing() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let image = RequestDestination::Image;
        let none = &FetchMetadata::default();
        let strict = document(cx, &[("img-src 'none'", Disposition::Enforce)]);
        let reported = document(cx, &[("img-src 'none'", Disposition::Report)]);
        let free = document(cx, &[]);
        assert!(!cx.csp_would_allow_request(strict, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(reported, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(free, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(strict, image, "not a url"));
        assert!(cx.csp_allows_request(
            CspContext::document(free),
            image,
            none,
            "https://a.test/a.png"
        ));
        for document in [strict, reported, free] {
            assert!(tasks(cx, document).is_empty());
        }
    });
    assert!(console(&dom).is_empty());
}

/// A violation's event values: the document's URL and the blocked one
/// stripped for a report, the document's referrer, the directive asked
/// of under both names, the policy's text. A document no window shows
/// is refused the same and its console told, with no event.
#[test]
fn a_violation_is_queued_with_what_the_event_tells() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let strict = document(cx, &[("default-src 'self'", Disposition::Enforce)]);
        cx.set_document_url(strict, "https://u:p@example.test/page?q#frag");
        cx.set_document_referrer(strict, "https://from.test/x");
        let image = RequestDestination::Image;
        let none = &FetchMetadata::default();
        assert!(!cx.csp_allows_request(
            CspContext::document(strict),
            image,
            none,
            "https://u:p@a.test/a.png?x#y"
        ));
        let window = cx.window_of(strict).unwrap();
        let taken = crate::run::take_element_tasks(cx, &[cx.window_context(window)]);
        let [(_, ElementTaskKind::SecurityPolicyViolation(values), _)] = taken.as_slice() else {
            panic!("one violation: {}", taken.len());
        };
        assert_eq!(
            **values,
            dom::SecurityPolicyViolationEventValues {
                document_uri: "https://example.test/page?q".to_owned(),
                referrer: "https://from.test/x".to_owned(),
                blocked_uri: "https://a.test/a.png?x".to_owned(),
                effective_directive: "img-src".to_owned(),
                violated_directive: "img-src".to_owned(),
                original_policy: "default-src 'self'".to_owned(),
                source_file: String::new(),
                sample: String::new(),
                report_only: false,
                status_code: 0,
                line_number: 0,
                column_number: 0,
            }
        );

        // No window: refused, told to the console, no task to queue.
        let detached = cx.create_document(true);
        cx.set_document_url(detached, "https://example.test/detached");
        cx.set_document_content_security_policies(
            detached,
            cx.document_content_security_policies(strict),
        );
        assert!(!cx.csp_allows_request(
            CspContext::document(detached),
            image,
            none,
            "https://a.test/a.png"
        ));
    });
    let told = dom.take_console_notes();
    assert_eq!(told.len(), 2);
    assert_eq!(told[0].url, "https://u:p@example.test/page?q#frag");
    assert_eq!(told[1].url, "https://example.test/detached");
    assert!(told.iter().all(|note| note.line.is_none()));
}

/// A `<meta>` gives its policy to a document a window shows; one no
/// window shows (a `DOMParser`'s) enforces nothing and is given none.
#[test]
fn a_meta_gives_no_policy_to_a_document_without_a_window() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let with_meta = |windowed: bool| {
            let document = cx.create_document(true);
            if windowed {
                cx.create_window(document);
            }
            cx.set_document_url(document, "https://example.test/page");
            let html = cx.create_element(document, QualName::html("html"));
            let head = cx.create_element(document, QualName::html("head"));
            let meta = cx.create_element(document, QualName::html("meta"));
            cx.set_attribute(meta, "http-equiv", "Content-Security-Policy");
            cx.set_attribute(meta, "content", "img-src 'none'");
            cx.append_child(document, html).unwrap();
            cx.append_child(html, head).unwrap();
            cx.append_child(head, meta).unwrap();
            cx.document_content_security_policies(document)
        };
        let shown = with_meta(true);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].text(), "img-src 'none'");
        assert_eq!(shown[0].delivery(), Delivery::Meta);
        assert!(with_meta(false).is_empty());
    });
}

fn fetch_request(id: u64, document: Option<dom::NodeId>, url: &str) -> FetchRequest {
    FetchRequest {
        id,
        document,
        url: url.into(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        mode: dom::RequestMode::Cors,
        credentials: dom::RequestCredentials::SameOrigin,
        redirect: dom::RequestRedirect::Follow,
        cache: dom::RequestCache::Default,
        initiator: "https://example.test".into(),
        referrer: None,
        referrer_policy: dom::ReferrerPolicy::Default,
        keepalive: false,
        use_cors_preflight: false,
        is_xhr: false,
        is_beacon: false,
        integrity: String::new(),
        upgrade_if_insecure: false,
    }
}

/// A worker's global is asked of its own policies as a document is of its
/// document's: a violation is queued at its context as a task of no
/// element's, telling the global's URL, stripped, as the document's, with
/// no referrer nor status; its console note is of no document, at the
/// global's URL. A window's context is asked of its document's.
#[test]
fn a_workers_violation_is_queued_at_its_global() {
    let mut dom = crate::run::dom();
    let url = "https://u:p@example.test/w.js?q#frag";
    dom.mutate(|cx| {
        let global = cx.create_worker_global(
            url::Url::parse(url).unwrap(),
            url::Url::parse(url).unwrap().origin(),
            dom::DomString::new(""),
        );
        let own = SelfSource::new("https", "example.test", Some(443));
        cx.set_worker_global_content_security_policies(
            global,
            [Policy::parse(
                "connect-src 'self'",
                Disposition::Enforce,
                Delivery::Header,
                &own,
            )]
            .into(),
        );
        let context = cx.worker_global_context(global);
        let at = cx.csp_context(context).unwrap();
        let connect = RequestDestination::Empty;
        let none = &FetchMetadata::default();
        assert!(cx.csp_allows_request(at, connect, none, "https://example.test/data"));
        assert!(!cx.csp_allows_request(at, connect, none, "https://other.test/data"));
        let taken = crate::run::take_element_tasks(cx, &[context]);
        let [(None, ElementTaskKind::SecurityPolicyViolation(values), None)] = taken.as_slice()
        else {
            panic!("one violation of no element's: {}", taken.len());
        };
        assert_eq!(
            **values,
            dom::SecurityPolicyViolationEventValues {
                document_uri: "https://example.test/w.js?q".to_owned(),
                referrer: String::new(),
                blocked_uri: "https://other.test/data".to_owned(),
                effective_directive: "connect-src".to_owned(),
                violated_directive: "connect-src".to_owned(),
                original_policy: "connect-src 'self'".to_owned(),
                source_file: String::new(),
                sample: String::new(),
                report_only: false,
                status_code: 0,
                line_number: 0,
                column_number: 0,
            }
        );

        // A window's: its document's policies, its violation at it.
        let strict = document(cx, &[("connect-src 'none'", Disposition::Enforce)]);
        let window = cx.window_context(cx.window_of(strict).unwrap());
        let at = cx.csp_context(window).unwrap();
        assert!(!cx.csp_allows_request(at, connect, none, "https://example.test/data"));
        assert_eq!(
            tasks(cx, strict),
            ["violation https://example.test/data enforce"]
        );
    });
    let notes: Vec<_> = dom
        .take_console_notes()
        .into_iter()
        .map(|note| (note.document.is_some(), note.url))
        .collect();
    assert_eq!(
        notes,
        [
            (false, url.to_owned()),
            (true, "https://example.test/page".to_owned())
        ]
    );
}

/// A `fetch()`'s request its document's policy refuses (`connect-src`,
/// falling back to `default-src`) is queued as refused, never to be
/// sent, and told; one it allows, a report-only one's, one of a worker
/// whose own policies allow it (its creator's aren't asked) and an abort
/// are queued as they were asked for.
#[test]
fn a_fetch_a_policy_refuses_is_queued_as_refused_and_told() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let strict = document(
            cx,
            &[
                ("default-src 'self'", Disposition::Enforce),
                ("connect-src 'none'", Disposition::Report),
            ],
        );
        let id = Some(cx.node_id(strict));
        let context = cx.window_context(cx.window_of(strict).unwrap());
        let worker = cx.create_worker_global(
            url::Url::parse("https://example.test/w.js").unwrap(),
            url::Url::parse("https://example.test/").unwrap().origin(),
            dom::DomString::new(""),
        );
        let worker_context = cx.worker_global_context(worker);
        cx.request_fetch(context, fetch_request(1, id, "https://other.test/data"));
        cx.request_fetch(context, fetch_request(2, id, "https://example.test/data"));
        cx.request_fetch(
            worker_context,
            fetch_request(3, None, "https://other.test/data"),
        );
        cx.cancel_fetch_request(2);
        let queued: Vec<String> = cx
            .take_fetch_requests()
            .into_iter()
            .map(|request| match request {
                FetchHostRequest::Start(start) => format!("start {}", start.id),
                FetchHostRequest::Refused(refused, _) => format!("refused {}", refused.id),
                FetchHostRequest::Cancel(id) => format!("cancel {id}"),
            })
            .collect();
        assert_eq!(queued, ["refused 1", "start 2", "start 3", "cancel 2"]);
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://other.test/data enforce",
                "violation https://other.test/data report",
                "violation https://example.test/data report",
            ]
        );
        assert!(!cx.csp_allows_fetch(context, &fetch_request(4, id, "https://other.test/")));
        assert!(cx.csp_allows_fetch(
            worker_context,
            &fetch_request(5, None, "https://other.test/")
        ));
    });
    let told = console(&dom);
    assert_eq!(told.len(), 5, "{told:?}");
    assert_eq!(
        told[0].2, "Connecting to 'https://other.test/data",
        "{told:?}"
    );
}

/// A script's request is asked with what it carries, as it is made and
/// at each redirect: its nonce lets it go anywhere; under
/// `'strict-dynamic'` one the parser inserted is refused wherever it
/// goes, one a script inserted allowed.
#[test]
fn a_requests_nonce_and_parser_metadata_are_asked_at_each_hop() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let nonced = document(
            cx,
            &[("script-src 'self' 'nonce-abc'", Disposition::Enforce)],
        );
        let dynamic = document(
            cx,
            &[(
                "script-src 'strict-dynamic' https://other.test",
                Disposition::Enforce,
            )],
        );
        let script = RequestDestination::Script;
        let none = &FetchMetadata::default();
        let with_nonce = &FetchMetadata {
            nonce: "abc".into(),
            parser_inserted: false,
            integrity: Vec::new(),
        };
        let parsers = &FetchMetadata {
            nonce: String::new(),
            parser_inserted: true,
            integrity: Vec::new(),
        };
        let (asked, elsewhere) = ("https://example.test/a.js", "https://other.test/b.js");

        assert!(cx.csp_allows_request(CspContext::document(nonced), script, with_nonce, elsewhere));
        assert!(!cx.csp_allows_request(CspContext::document(nonced), script, none, elsewhere));
        assert!(cx.csp_allows_redirect(
            CspContext::document(nonced),
            script,
            with_nonce,
            asked,
            elsewhere
        ));
        assert!(!cx.csp_allows_redirect(
            CspContext::document(nonced),
            script,
            none,
            asked,
            elsewhere
        ));

        assert!(cx.csp_allows_request(CspContext::document(dynamic), script, none, asked));
        assert!(!cx.csp_allows_request(CspContext::document(dynamic), script, parsers, elsewhere));
        assert!(cx.csp_allows_redirect(
            CspContext::document(dynamic),
            script,
            none,
            elsewhere,
            asked
        ));
        assert!(!cx.csp_allows_redirect(
            CspContext::document(dynamic),
            script,
            parsers,
            elsewhere,
            elsewhere
        ));
    });
}

/// What the DOM keeps of each request its host sent tells what its
/// redirects are asked of: the document, the directive's destination,
/// what it carries and the URL it asked for.
#[test]
fn a_sent_requests_redirects_are_asked_by_what_it_is_for() {
    let mut dom = crate::run::dom();
    let (document, link) = dom.mutate(|cx| {
        let document = document(cx, &[]);
        let link = cx.create_element(document, QualName::html("link"));
        (cx.node_id(document), cx.root(link))
    });
    let carried = FetchMetadata {
        nonce: "abc".into(),
        parser_inserted: true,
        integrity: Vec::new(),
    };
    dom.note_image_sent(
        1,
        dom::SentImage {
            key: dom::ImageCacheKey {
                url: "https://a.test/i.png".into(),
                cors: None,
                origin: dom::ImageOriginKey::Document(document),
            },
            document,
        },
    );
    dom.note_script_sent(
        2,
        dom::SentScript {
            url: "https://a.test/s.js".into(),
            key: 7,
            document,
            charset: None,
            module: false,
            wasm: false,
            metadata: carried.clone(),
            integrity: String::new(),
        },
    );
    dom.mutate(|cx| {
        cx.sheet_sent(
            link.get(cx.gc),
            3,
            dom::SentSheet {
                link: cx.node_id(link.get(cx.gc)),
                document,
                url: "https://a.test/s.css".into(),
                blocks_render: false,
                blocks_scripts: false,
                metadata: FetchMetadata {
                    nonce: "def".into(),
                    parser_inserted: false,
                    integrity: Vec::new(),
                },
                integrity: String::new(),
            },
        );
    });
    dom.note_fetch_sent(
        4,
        dom::SentFetch {
            fetch: 9,
            document,
            url: "https://a.test/data".into(),
            keepalive: false,
            is_xhr: true,
            is_beacon: false,
        },
    );
    let sent = |destination, resource_kind, metadata, url: &str| SentRequest {
        document,
        destination,
        resource_kind,
        metadata,
        url: url.into(),
    };
    assert_eq!(
        dom.sent_request(1),
        Some(sent(
            RequestDestination::Image,
            site::mixed_content::ResourceKind::Image,
            FetchMetadata::default(),
            "https://a.test/i.png"
        ))
    );
    assert_eq!(
        dom.sent_request(2),
        Some(sent(
            RequestDestination::Script,
            site::mixed_content::ResourceKind::Script,
            carried,
            "https://a.test/s.js"
        ))
    );
    assert_eq!(
        dom.sent_request(3),
        Some(sent(
            RequestDestination::Style,
            site::mixed_content::ResourceKind::Style,
            FetchMetadata {
                nonce: "def".into(),
                parser_inserted: false,
                integrity: Vec::new(),
            },
            "https://a.test/s.css"
        ))
    );
    assert_eq!(
        dom.sent_request(4),
        Some(sent(
            RequestDestination::Empty,
            site::mixed_content::ResourceKind::Xhr,
            FetchMetadata::default(),
            "https://a.test/data"
        ))
    );
    assert_eq!(dom.sent_request(5), None);
}

#[test]
fn mixed_content_images_autoupgrade_before_csp_and_respect_block_all_and_cors() {
    use dom::RefusalReason;
    use site::mixed_content::InsecureRequestPolicy;

    let mut dom = crate::run::dom();
    let (doc, head, img_ok) = dom.mutate(|cx| {
        let doc = document(cx, &[("img-src https:", Disposition::Enforce)]);
        let html = cx.create_element(doc, QualName::html("html"));
        let head = cx.create_element(doc, QualName::html("head"));
        let body = cx.create_element(doc, QualName::html("body"));
        let _ = cx.append_child(doc, html);
        let _ = cx.append_child(html, head);
        let _ = cx.append_child(html, body);
        cx.set_document_prohibits_mixed_security_contexts(doc, true);
        let element = img(cx, doc, "http://cdn.test/a.png");
        let _ = cx.append_child(body, element);
        (cx.root(doc), cx.root(head), cx.root(element))
    });

    // 1. Plain `no-cors` <img> autoupgrades before CSP (`img-src https:` passes),
    // logs a Security Warning, fetches over https://, and preserves original currentSrc.
    dom.mutate(run_updates);
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].key.url, "https://cdn.test/a.png");
    let notes = dom.take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, ConsoleSource::Security);
    assert_eq!(notes[0].level, ConsoleLevel::Warning);
    assert!(notes[0].text.contains("automatically upgraded"));

    // Complete fetch and confirm element matches upgraded fetch key while keeping original URL.
    dom.mutate(|cx| cx.image_fetched_for(&fetches[0].key, Some(image()), true));
    dom.read(|cx| {
        let element = img_ok.get(cx.gc);
        assert_eq!(
            cx.image_request(element).map(|(_, url)| url),
            Some("http://cdn.test/a.png".to_owned())
        );
        assert!(matches!(
            cx.image_state(element),
            Some(ImageState::Loaded(_))
        ));
    });

    // 2. `<img crossorigin="anonymous">` autoupgrades per Mixed Content Level 2 §4.1,
    // while raw IP and `<picture>` (`imageset`) are NOT autoupgraded and are blocked.
    dom.mutate(|cx| {
        let document = doc.get(cx.gc);
        let cors_img = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(cors_img, "crossorigin", "anonymous");
        cx.set_attribute(cors_img, "src", "http://cdn.test/cors.png");

        let ip_img = img(cx, document, "http://192.0.2.1/ip.png");
        let _ = ip_img;

        let picture = cx.create_element(document, QualName::html("picture"));
        let pic_img = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(pic_img, "src", "http://cdn.test/pic.png");
        let _ = cx.append_child(picture, pic_img);
        run_updates(cx);
    });
    assert_eq!(fetched_urls(&dom), ["https://cdn.test/cors.png"]);
    let notes = dom.take_console_notes();
    assert!(notes.iter().any(|n| n.source == ConsoleSource::Security
        && n.level == ConsoleLevel::Warning
        && n.text.contains("http://cdn.test/cors.png")));
    assert!(notes.iter().any(|n| n.source == ConsoleSource::Security
        && n.level == ConsoleLevel::Error
        && n.text.contains("http://192.0.2.1/ip.png")));

    // 3. CSS background-image autoupgrades to https:// and `cached_image_for` finds it under http://.
    let doc_id = dom.read(|cx| cx.node_id(doc.get(cx.gc)));
    let bg_res = dom.mutate(|cx| {
        cx.background_image_with_policy(
            "http://cdn.test/bg.png",
            doc_id,
            None,
            dom::ReferrerPolicy::Default,
        )
    });
    assert!(matches!(bg_res, Ok(None)));
    let bg_fetches = dom.take_image_fetches();
    assert_eq!(bg_fetches.len(), 1);
    assert_eq!(bg_fetches[0].key.url, "https://cdn.test/bg.png");
    dom.mutate(|cx| cx.image_fetched_for(&bg_fetches[0].key, Some(image()), true));
    assert!(dom.read(|cx| {
        cx.cached_image_for(doc.get(cx.gc), "http://cdn.test/bg.png", None)
            .is_some()
    }));
    // `imageset` lookup does not alias to the autoupgraded HTTPS entry.
    assert!(dom.read(|cx| {
        cx.cached_image_for_kind(
            doc.get(cx.gc),
            "http://cdn.test/bg.png",
            None,
            site::mixed_content::ResourceKind::ImageSet,
        )
        .is_none()
    }));
    let _ = dom.take_console_notes();

    // 4. `<meta http-equiv="Content-Security-Policy" content="block-all-mixed-content">`
    // updates `insecure_requests_policy`; per Mixed Content Level 2 §4.1/§5 plain `<img>`
    // and CSS background images still autoupgrade, while blocked mixed content triggers
    // `block-all-mixed-content` CSP violation reporting (with pre-redirect URL on redirects).
    dom.mutate(|cx| {
        let document = doc.get(cx.gc);
        let meta = cx.create_element(document, QualName::html("meta"));
        cx.set_attribute(meta, "http-equiv", "Content-Security-Policy");
        cx.set_attribute(meta, "content", "block-all-mixed-content");
        let _ = cx.append_child(head.get(cx.gc), meta);
        assert!(
            cx.document_insecure_requests_policy(document)
                .blocks_all_mixed_content()
        );

        let _upgraded = img(cx, document, "http://cdn.test/after-bamc.png");
        run_updates(cx);
    });
    assert_eq!(fetched_urls(&dom), ["https://cdn.test/after-bamc.png"]);
    let bg_upgraded = dom.mutate(|cx| {
        cx.background_image_with_policy(
            "http://cdn.test/bg-after-bamc.png",
            doc_id,
            None,
            dom::ReferrerPolicy::Default,
        )
    });
    assert!(matches!(bg_upgraded, Ok(None)));
    assert_eq!(fetched_urls(&dom), ["https://cdn.test/bg-after-bamc.png"]);
    let _ = dom.take_console_notes();

    // Blocked mixed content redirect reports `block-all-mixed-content` with pre-redirect URL
    // and emits only a single security console error (no empty duplicate CSP note).
    dom.mutate(|cx| {
        let document = doc.get(cx.gc);
        let allowed = cx.mixed_content_allows_redirect(
            dom::CspContext::document(document),
            site::mixed_content::ResourceKind::Fetch,
            "https://a.test/start?x=1",
            "http://insecure.test/target",
        );
        assert!(!allowed);
        // Clear policies for step 5 below.
        cx.set_document_content_security_policies(document, Arc::default());
        cx.set_document_insecure_requests_policy(
            document,
            InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
        );
    });
    let notes = dom.take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, ConsoleSource::Security);
    assert_eq!(notes[0].level, ConsoleLevel::Error);
    assert!(notes[0].text.contains("http://insecure.test/target"));

    // 5. Fetch refusal distinguishes CSP vs MixedContent reasons (Fetch §4.1: CSP first).
    let (csp_reason, mixed_reason) = dom.mutate(|cx| {
        let document = doc.get(cx.gc);
        let window = cx.window_of(document).unwrap();
        let context = cx.window_context(window);
        let own = SelfSource::new("https", "example.test", Some(443));
        let policies: Arc<[Policy]> = vec![Policy::parse(
            "connect-src http://allowed-by-csp.test",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        )]
        .into();
        cx.set_document_content_security_policies(document, policies);
        cx.request_fetch(
            context,
            fetch_request(10, Some(doc_id), "http://denied-by-csp.test/a"),
        );
        cx.request_fetch(
            context,
            fetch_request(11, Some(doc_id), "http://allowed-by-csp.test/b"),
        );
        let reqs = cx.take_fetch_requests();
        match reqs.as_slice() {
            [
                FetchHostRequest::Refused(_, r1),
                FetchHostRequest::Refused(_, r2),
            ] => (*r1, *r2),
            other => panic!("expected two Refused requests, got {other:?}"),
        }
    });
    assert_eq!(csp_reason, RefusalReason::Csp);
    assert_eq!(mixed_reason, RefusalReason::MixedContent);
}

#[test]
fn upgrade_insecure_requests_upgrades_subresources_reports_pre_upgrade_and_supports_meta() {
    use site::mixed_content::InsecureRequestPolicy;

    let mut dom = crate::run::dom();
    let (doc, doc_id) = dom.mutate(|cx| {
        let doc = document(
            cx,
            &[
                (
                    "upgrade-insecure-requests; block-all-mixed-content; img-src https: http://localhost; connect-src https: http://localhost:8080",
                    Disposition::Enforce,
                ),
                (
                    "img-src https:; connect-src https:",
                    Disposition::Report,
                ),
            ],
        );
        cx.set_document_prohibits_mixed_security_contexts(doc, true);
        cx.set_document_insecure_requests_policy(
            doc,
            InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS
                | InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT,
        );
        let html = cx.create_element(doc, QualName::html("html"));
        let body = cx.create_element(doc, QualName::html("body"));
        let _ = cx.append_child(doc, html);
        let _ = cx.append_child(html, body);

        // 1. Plain <img>, crossorigin <img>, raw IP <img>, https <img>, and http://localhost <img>.
        let plain = img(cx, doc, "http://cdn.test/plain.png");
        let cors = cx.create_element(doc, QualName::html("img"));
        cx.set_attribute(cors, "crossorigin", "anonymous");
        cx.set_attribute(cors, "src", "http://cdn.test/cors.png");
        let ip = img(cx, doc, "http://192.0.2.1/ip.png");
        let secure = img(cx, doc, "https://cdn.test/https.png");
        let local = img(cx, doc, "http://localhost/local.png");
        for el in [plain, cors, ip, secure, local] {
            let _ = cx.append_child(body, el);
        }
        (cx.root(doc), cx.node_id(doc))
    });

    dom.mutate(run_updates);
    let fetches = dom.take_image_fetches();
    let urls: Vec<(&str, bool)> = fetches
        .iter()
        .map(|f| (f.key.url.as_str(), f.upgrade_if_insecure))
        .collect();
    assert_eq!(
        urls,
        [
            ("https://cdn.test/plain.png", true),
            ("https://cdn.test/cors.png", true),
            ("https://192.0.2.1/ip.png", true),
            ("https://cdn.test/https.png", true),
            ("http://localhost/local.png", true),
        ],
        "UIR must upgrade plain/cors/IP even under block-all-mixed-content, skip localhost, and set upgrade_if_insecure even for https hop 0"
    );

    // Report-Only CSP must report the pre-upgrade http:// URLs (plain, cors, ip, local),
    // never the already-https URL, and Enforce CSP must not block any of them.
    let notes = dom.take_console_notes();
    assert!(
        notes
            .iter()
            .any(|n| n.text.contains("http://cdn.test/plain.png") && n.text.contains("report-only")),
        "missing Report-Only note for upgraded plain img: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.text.contains("http://cdn.test/cors.png") && n.text.contains("report-only")),
        "missing Report-Only note for upgraded cors img: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.text.contains("http://192.0.2.1/ip.png") && n.text.contains("report-only")),
        "missing Report-Only note for upgraded IP img: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .all(|n| !n.text.contains("https://cdn.test/https.png")),
        "already-https img must not violate Report-Only img-src https:"
    );

    // 2. CSS background-image upgrades, reports pre-upgrade URL, and `cached_image_for` finds it.
    let bg_res = dom.mutate(|cx| {
        cx.background_image_with_policy(
            "http://cdn.test/bg.png",
            doc_id,
            None,
            dom::ReferrerPolicy::Default,
        )
    });
    assert!(matches!(bg_res, Ok(None)));
    let bg_fetches = dom.take_image_fetches();
    assert_eq!(bg_fetches.len(), 1);
    assert_eq!(bg_fetches[0].key.url, "https://cdn.test/bg.png");
    assert!(bg_fetches[0].upgrade_if_insecure);
    dom.mutate(|cx| cx.image_fetched_for(&bg_fetches[0].key, Some(image()), true));
    assert!(dom.read(|cx| {
        cx.cached_image_for(doc.get(cx.gc), "http://cdn.test/bg.png", None)
            .is_some()
    }));
    let bg_notes = dom.take_console_notes();
    assert!(
        bg_notes
            .iter()
            .any(|n| n.text.contains("http://cdn.test/bg.png") && n.text.contains("report-only")),
        "background-image must report pre-upgrade URL to Report-Only CSP: {bg_notes:?}"
    );

    // 3. `fetch()` upgrades, preserves `upgrade_if_insecure`, passes Enforce CSP, and reports pre-upgrade.
    let fetch_reqs = dom.mutate(|cx| {
        let document = doc.get(cx.gc);
        let window = cx.window_of(document).unwrap();
        let context = cx.window_context(window);
        cx.request_fetch(
            context,
            fetch_request(20, Some(doc_id), "http://api.test/v1"),
        );
        cx.request_fetch(
            context,
            fetch_request(21, Some(doc_id), "http://localhost:8080/local"),
        );
        cx.take_fetch_requests()
    });
    match fetch_reqs.as_slice() {
        [FetchHostRequest::Start(r1), FetchHostRequest::Start(r2)] => {
            assert_eq!(r1.url, "https://api.test/v1");
            assert!(r1.upgrade_if_insecure);
            assert_eq!(r2.url, "http://localhost:8080/local");
            assert!(r2.upgrade_if_insecure);
        }
        other => panic!("expected two started fetches, got {other:?}"),
    }
    let fetch_notes = dom.take_console_notes();
    assert!(
        fetch_notes
            .iter()
            .any(|n| n.text.contains("http://api.test/v1") && n.text.contains("report-only")),
        "fetch() must report pre-upgrade URL to Report-Only CSP: {fetch_notes:?}"
    );

    // 4. Dynamic `<meta http-equiv="Content-Security-Policy" content="upgrade-insecure-requests">`
    // immediately activates upgrading on a document that started without it.
    let mut dom2 = crate::run::dom();
    dom2.mutate(|cx| {
        let doc2 = document(cx, &[]);
        let html = cx.create_element(doc2, QualName::html("html"));
        let head = cx.create_element(doc2, QualName::html("head"));
        let body = cx.create_element(doc2, QualName::html("body"));
        let _ = cx.append_child(doc2, html);
        let _ = cx.append_child(html, head);
        let _ = cx.append_child(html, body);
        assert!(
            !cx.document_insecure_requests_policy(doc2)
                .upgrades_insecure_requests()
        );
        let meta = cx.create_element(doc2, QualName::html("meta"));
        cx.set_attribute(meta, "http-equiv", "Content-Security-Policy");
        cx.set_attribute(meta, "content", "upgrade-insecure-requests");
        let _ = cx.append_child(head, meta);
        assert!(
            cx.document_insecure_requests_policy(doc2)
                .upgrades_insecure_requests()
        );
        let i = img(cx, doc2, "http://meta.test/a.png");
        let _ = cx.append_child(body, i);
        run_updates(cx);
    });
    let meta_fetches = dom2.take_image_fetches();
    assert_eq!(meta_fetches.len(), 1);
    assert_eq!(meta_fetches[0].key.url, "https://meta.test/a.png");
    assert!(meta_fetches[0].upgrade_if_insecure);
}

#[test]
fn image_loading_for_resolves_upgraded_background_url() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let doc = document(cx, &[]);
        cx.set_document_url(doc, "https://app.test/");
        cx.set_document_prohibits_mixed_security_contexts(doc, true);
        let doc_id = cx.node_id(doc);

        assert!(
            cx.background_image("http://cdn.test/bg.png", doc_id, None)
                .is_none()
        );
        assert!(
            cx.image_loading_for(doc, "http://cdn.test/bg.png", None),
            "autoupgraded background image must stay recognized as loading by its authored HTTP URL"
        );
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].key.url, "https://cdn.test/bg.png");

    let mut dom_uir = crate::run::dom();
    dom_uir.mutate(|cx| {
        let doc = document(cx, &[("upgrade-insecure-requests", Disposition::Enforce)]);
        cx.set_document_url(doc, "http://app.test/");
        cx.set_document_insecure_requests_policy(
            doc,
            site::mixed_content::InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
        );
        let doc_id = cx.node_id(doc);

        assert!(
            cx.background_image("http://cdn.test/uir.png", doc_id, None)
                .is_none()
        );
        assert!(
            cx.image_loading_for(doc, "http://cdn.test/uir.png", None),
            "upgrade-insecure-requests background image must stay recognized as loading by its authored HTTP URL"
        );
    });
    let uir_fetches = dom_uir.take_image_fetches();
    assert_eq!(uir_fetches.len(), 1);
    assert_eq!(uir_fetches[0].key.url, "https://cdn.test/uir.png");
}
