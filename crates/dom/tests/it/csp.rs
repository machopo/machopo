//! A document's Content Security Policy as its requests meet it: checked
//! in the document that asks, before the list of available images its
//! DOM's documents share; a background's request too; a redirect's, told
//! of by the URL first asked for; what a refusal leaves for the console
//! and for the document's `securitypolicyviolation` task.

use std::sync::Arc;

use dom::{
    ConsoleLevel, ConsoleSource, Cx, Dom, ElementTaskKind, ImageState, ImageTaskAction, NodeRef,
    QualName, RefusedByPolicy,
};
use site::csp::{Delivery, Disposition, Policy, RequestDestination, SelfSource};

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
        let asked = "https://a.test/hop?to=1#f";
        // Its path doesn't count once redirected; the report-only policy
        // tells of it.
        assert!(cx.csp_allows_redirect(strict, image, asked, "https://b.test/elsewhere.png"));
        assert_eq!(
            tasks(cx, strict),
            ["violation https://a.test/hop?to=1 report"]
        );
        assert!(!cx.csp_allows_request(strict, image, "https://b.test/elsewhere.png"));
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://b.test/elsewhere.png enforce",
                "violation https://b.test/elsewhere.png report"
            ]
        );
        assert!(!cx.csp_allows_redirect(strict, image, asked, "https://c.test/images/c.png"));
        assert_eq!(
            tasks(cx, strict),
            [
                "violation https://a.test/hop?to=1 enforce",
                "violation https://a.test/hop?to=1 report"
            ]
        );
        assert!(cx.csp_allows_redirect(strict, image, asked, "https://a.test/there.png"));
        assert!(cx.csp_allows_redirect(strict, image, asked, "not a url"));
        assert!(cx.csp_allows_request(strict, image, "not a url"));
        // What it asked for told as the redirect's own, were it not to
        // parse.
        assert!(!cx.csp_allows_redirect(strict, image, "not a url", "https://c.test/c.png"));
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
        let strict = document(cx, &[("img-src 'none'", Disposition::Enforce)]);
        let reported = document(cx, &[("img-src 'none'", Disposition::Report)]);
        let free = document(cx, &[]);
        assert!(!cx.csp_would_allow_request(strict, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(reported, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(free, image, "https://a.test/a.png"));
        assert!(cx.csp_would_allow_request(strict, image, "not a url"));
        assert!(cx.csp_allows_request(free, image, "https://a.test/a.png"));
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
        assert!(!cx.csp_allows_request(strict, image, "https://u:p@a.test/a.png?x#y"));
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
        assert!(!cx.csp_allows_request(detached, image, "https://a.test/a.png"));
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
