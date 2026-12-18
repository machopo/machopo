//! Content Security Policy from script: a `<meta>`'s policy enforced from
//! then on and told to the frame's client, an image a policy refuses
//! (never fetched, `error`, the console, a `securitypolicyviolation` at
//! the document), a report-only policy that only tells, and
//! `SecurityPolicyViolationEvent`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dom_api::{DevToolsFrameToken, ScriptEngine};
use site::csp::{Delivery, Disposition, Policy, SelfSource};

use crate::history::Page;

/// What the frame's client was told of the policies `<meta>`s added: the
/// texts, and whether everything is refused in their place.
type Told = Rc<RefCell<Vec<(Vec<String>, bool)>>>;

struct Client(Told);

impl dom_api::FrameClient for Client {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}

    fn child_document_created(&mut self, _: DevToolsFrameToken, _: dom::NodeId) {}

    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }

    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn did_add_content_security_policies(
        &mut self,
        _: dom_api::LocalFrameToken,
        texts: &[String],
        and_deny_all: bool,
    ) {
        self.0.borrow_mut().push((texts.to_vec(), and_deny_all));
    }
}

/// A page at `url` with a `<head>` and a `<body>`, its client's record,
/// and `log`: what the `securitypolicyviolation`s at its window and the
/// images' events wrote.
fn page(url: &str) -> (Page, Told) {
    let mut page = Page::new(url);
    let told = Told::default();
    page.engine.set_frame_client(Box::new(Client(told.clone())));
    page.eval(
        "document.documentElement.insertBefore(document.createElement('head'), document.body); \
         var log = []; \
         addEventListener('securitypolicyviolation', e => log.push( \
           [e.target === document, e.blockedURI, e.effectiveDirective, e.disposition].join(' '))); \
         function meta(content, where, equiv) { var m = document.createElement('meta'); \
           m.httpEquiv = equiv || 'Content-Security-Policy'; m.content = content; \
           (where || document.head).appendChild(m); return m; } \
         function img(src) { var i = new Image(); i.onload = () => log.push('load ' + src); \
           i.onerror = () => log.push('error ' + src); i.src = src; return i; } 0",
    );
    (page, told)
}

fn document(page: &mut Page) -> dom::NodeRoot {
    let top = page.engine.top_frame();
    page.engine.local_root_document(top).expect("its document")
}

fn policies(page: &mut Page) -> Vec<String> {
    let document = document(page);
    page.engine.dom_mut().read(|cx| {
        cx.document_content_security_policies(document.get(cx.gc))
            .iter()
            .map(|policy| policy.text().to_owned())
            .collect()
    })
}

/// The host's turn: the URLs of the images to fetch, the tasks run.
fn turn(page: &mut Page) -> Vec<String> {
    page.engine.perform_microtask_checkpoint();
    let fetches = page
        .engine
        .dom_mut()
        .take_image_fetches()
        .into_iter()
        .map(|fetch| fetch.key.url)
        .collect();
    page.engine.run_all_due_tasks();
    page.engine.perform_microtask_checkpoint();
    fetches
}

fn console(page: &mut Page) -> Vec<(dom::ConsoleLevel, String)> {
    page.engine
        .dom_mut()
        .take_console_notes()
        .into_iter()
        .filter(|note| note.source == dom::ConsoleSource::Security)
        .map(|note| (note.level, note.text))
        .collect()
}

fn log(page: &mut Page) -> String {
    page.eval("var was = log.join('|'); log = []; was")
}

/// A `<meta>` in the `<head>` gives the document its policy from then
/// on: the client is told its text, an image it refuses is never asked
/// for and fires `error`, the console is told as Chromium tells it, and a
/// `securitypolicyviolation` fires at the document, bubbling to the
/// window, before the image's `error`; one it allows is fetched.
#[test]
fn a_metas_policy_refuses_an_image_and_tells_of_it() {
    let (mut page, told) = page("https://example.test/dir/page.html");
    assert!(policies(&mut page).is_empty());
    page.eval("meta(\"img-src 'self'\"); 0");
    assert_eq!(policies(&mut page), ["img-src 'self'"]);
    assert_eq!(*told.borrow(), [(vec!["img-src 'self'".to_owned()], false)]);
    assert!(console(&mut page).is_empty());

    page.eval("img('https://other.test/a.png'); img('/ok.png'); 0");
    assert_eq!(turn(&mut page), ["https://example.test/ok.png"]);
    assert_eq!(
        log(&mut page),
        "true https://other.test/a.png img-src enforce|error https://other.test/a.png"
    );
    assert_eq!(
        console(&mut page),
        [(
            dom::ConsoleLevel::Error,
            "Loading the image 'https://other.test/a.png' violates the following Content Security Policy directive: \"img-src 'self'\". The action has been blocked.".to_owned()
        )]
    );
}

/// The event's members: the document's URL and referrer, the URL asked
/// for without its fragment and credentials, the directive under both
/// names, the policy as it was written, and what a URL's violation
/// doesn't have (a sample). It bubbles and is composed, isn't
/// cancelable, and is trusted.
#[test]
fn a_violations_event_says_what_was_refused_and_by_which_policy() {
    let (mut page, _) = page("https://user:pw@example.test/dir/page.html?q=1#top");
    let document = document(&mut page);
    page.engine.dom_mut().mutate(|cx| {
        cx.set_document_referrer(document.get(cx.gc), "https://from.test/");
    });
    page.eval(
        "meta(\"default-src   'none'\"); var seen; \
         document.addEventListener('securitypolicyviolation', e => seen = e); \
         img('https://u:p@other.test/a.png?x#frag'); 0",
    );
    assert!(turn(&mut page).is_empty());
    for (member, value) in [
        ("seen instanceof SecurityPolicyViolationEvent", "true"),
        ("seen.type", "securitypolicyviolation"),
        ("seen.documentURI", "https://example.test/dir/page.html?q=1"),
        ("seen.referrer", "https://from.test/"),
        ("seen.blockedURI", "https://other.test/a.png?x"),
        ("seen.effectiveDirective", "img-src"),
        ("seen.violatedDirective", "img-src"),
        ("seen.originalPolicy", "default-src   'none'"),
        ("seen.disposition", "enforce"),
        ("seen.sample", ""),
        ("seen.statusCode", "0"),
        (
            "[seen.bubbles, seen.composed, seen.cancelable, seen.isTrusted].join()",
            "true,true,false,true",
        ),
        ("seen.target === document", "true"),
    ] {
        assert_eq!(page.eval(member), value, "{member}");
    }
    // A URL that isn't HTTP(S)'s is told by its scheme alone.
    page.eval("img('data:image/png;base64,AAAA'); 0");
    assert!(turn(&mut page).is_empty());
    assert_eq!(page.eval("seen.blockedURI"), "data");
    assert!(
        console(&mut page)[0]
            .1
            .ends_with("Note that 'img-src' was not explicitly set, so 'default-src' is used as a fallback. The action has been blocked.")
    );
}

/// A policy that only reports refuses nothing: the image is fetched, the
/// console has a note of it, and the event says `report`. With an
/// enforced one beside it, each tells and the image isn't fetched.
#[test]
fn a_report_only_policy_tells_and_refuses_nothing() {
    let (mut page, _) = page("https://example.test/");
    let own = SelfSource::new("https", "example.test", Some(443));
    let report: Arc<[Policy]> = [Policy::parse(
        "img-src 'none'",
        Disposition::Report,
        Delivery::Header,
        &own,
    )]
    .into();
    let document = document(&mut page);
    page.engine.dom_mut().mutate(|cx| {
        cx.set_document_content_security_policies(document.get(cx.gc), report);
    });
    page.eval("img('https://example.test/a.png'); 0");
    assert_eq!(turn(&mut page), ["https://example.test/a.png"]);
    assert_eq!(
        log(&mut page),
        "true https://example.test/a.png img-src report"
    );
    assert_eq!(
        console(&mut page),
        [(
            dom::ConsoleLevel::Info,
            "Loading the image 'https://example.test/a.png' violates the following Content Security Policy directive: \"img-src 'none'\". The policy is report-only, so the violation has been logged but no further action has been taken.".to_owned()
        )]
    );

    page.eval("meta('img-src https://b.test'); img('https://c.test/c.png'); 0");
    assert!(turn(&mut page).is_empty());
    assert_eq!(
        log(&mut page),
        "true https://c.test/c.png img-src report|true https://c.test/c.png img-src enforce|error https://c.test/c.png"
    );
    let levels: Vec<_> = console(&mut page)
        .into_iter()
        .map(|(level, _)| level)
        .collect();
    assert_eq!(levels, [dom::ConsoleLevel::Info, dom::ConsoleLevel::Error]);
}

/// A `<meta>` gives a policy only in a `<head>` of a document a window
/// shows, enforced: one outside it, one named as the report-only header,
/// one in a shadow tree and one of a document script parsed give none
/// (the first two say so). Its `content` changed adds what it says now
/// to what it said; its `http-equiv` given later counts from then.
#[test]
fn a_meta_gives_a_policy_only_where_it_may() {
    let (mut page, told) = page("https://example.test/");
    page.eval(
        "meta('img-src https://a.test', document.body); \
         meta('img-src https://b.test', null, 'Content-Security-Policy-Report-Only'); \
         meta('img-src https://c.test', document.body.attachShadow({mode: 'open'})); \
         new DOMParser().parseFromString( \
           '<head><meta http-equiv=content-security-policy content=\"img-src https://d.test\">', 'text/html'); 0",
    );
    assert!(policies(&mut page).is_empty());
    assert!(told.borrow().is_empty());
    assert_eq!(
        console(&mut page),
        [
            (
                dom::ConsoleLevel::Error,
                "The Content Security Policy 'img-src https://a.test' was delivered via a <meta> element outside the document's <head>, which is disallowed. The policy has been ignored.".to_owned()
            ),
            (
                dom::ConsoleLevel::Error,
                "The report-only Content Security Policy 'img-src https://b.test' was delivered via a <meta> element, which is disallowed. The policy has been ignored.".to_owned()
            ),
        ]
    );

    // In a `<head>`, however deep; the name in any case; two policies of
    // one content, each told by its own text.
    page.eval(
        "var div = document.head.appendChild(document.createElement('div')); \
         var m = meta('img-src https://e.test , img-src https://f.test;', div, 'CONTENT-security-POLICY'); 0",
    );
    assert_eq!(
        policies(&mut page),
        ["img-src https://e.test", "img-src https://f.test;"]
    );
    assert_eq!(
        told.borrow_mut().split_off(0),
        [(
            vec![
                "img-src https://e.test".to_owned(),
                "img-src https://f.test;".to_owned()
            ],
            false
        )]
    );
    // Changed, it adds: what it gave stays.
    page.eval("m.content = 'img-src *'; 0");
    assert_eq!(
        policies(&mut page),
        [
            "img-src https://e.test",
            "img-src https://f.test;",
            "img-src *"
        ]
    );
    assert_eq!(
        told.borrow_mut().split_off(0),
        [(vec!["img-src *".to_owned()], false)]
    );
    // No `content`, and an empty one: nothing.
    page.eval(
        "var bare = document.createElement('meta'); bare.httpEquiv = 'content-security-policy'; \
         document.head.appendChild(bare); meta(' '); 0",
    );
    assert_eq!(policies(&mut page).len(), 3);
    assert!(told.borrow().is_empty());
    // Its `http-equiv` given once it is connected.
    page.eval(
        "var late = document.createElement('meta'); late.content = \"img-src 'none'\"; \
         document.head.appendChild(late); 0",
    );
    assert_eq!(policies(&mut page).len(), 3);
    page.eval("late.httpEquiv = 'content-security-policy'; 0");
    assert_eq!(policies(&mut page).len(), 4);
    assert!(console(&mut page).is_empty());
}

/// What a `<meta>`'s policy has that isn't a policy's is told to the
/// console, and the rest stands.
#[test]
fn a_metas_policys_errors_are_told() {
    let (mut page, _) = page("https://example.test/");
    page.eval("meta('img-src https://a.test; bogus-src x; frame-ancestors *'); 0");
    assert_eq!(
        policies(&mut page),
        ["img-src https://a.test; bogus-src x; frame-ancestors *"]
    );
    let told = console(&mut page);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told.iter()
            .all(|(level, _)| *level == dom::ConsoleLevel::Error)
    );
    assert!(told[0].1.contains("bogus-src"), "{told:?}");
    assert!(told[1].1.contains("frame-ancestors"), "{told:?}");
    page.eval("img('https://b.test/b.png'); 0");
    assert!(turn(&mut page).is_empty());
}

/// More policies than a document carries: the policy that refuses
/// everything stands for them, once, the console says so and the client
/// is told that and no text.
#[test]
fn metas_past_the_limit_refuse_everything() {
    let (mut page, told) = page("https://example.test/");
    let many = vec!["img-src *"; site::csp::MAX_POLICIES].join(",");
    page.eval(&format!("meta({many:?}); 0"));
    assert_eq!(policies(&mut page).len(), site::csp::MAX_POLICIES);
    assert_eq!(told.borrow_mut().split_off(0).len(), 1);
    page.eval("img('https://example.test/a.png'); 0");
    assert_eq!(turn(&mut page), ["https://example.test/a.png"]);
    assert!(console(&mut page).is_empty());

    page.eval("meta('img-src *'); 0");
    let all = policies(&mut page);
    assert_eq!(all.len(), site::csp::MAX_POLICIES + 1);
    assert_eq!(
        all.last().map(String::as_str),
        Some("default-src 'none'; base-uri 'none'; form-action 'none'")
    );
    assert_eq!(told.borrow_mut().split_off(0), [(Vec::new(), true)]);
    assert_eq!(
        console(&mut page),
        [(
            dom::ConsoleLevel::Error,
            "The Content Security Policy 'img-src *' is more than a document carries (TooManyPolicies). Everything is refused in its place.".to_owned()
        )]
    );
    page.eval("img('https://example.test/b.png'); 0");
    assert!(turn(&mut page).is_empty());
    console(&mut page);

    // Again: told again, added once.
    page.eval("meta('img-src *'); 0");
    assert_eq!(policies(&mut page).len(), site::csp::MAX_POLICIES + 1);
    assert_eq!(told.borrow_mut().split_off(0), [(Vec::new(), true)]);
    // One policy too long, with room for it.
    let (mut page, told) = self::page("https://example.test/");
    let long = format!("img-src {}", "a".repeat(site::csp::MAX_POLICY_TEXT_BYTES));
    page.eval(&format!("meta({long:?}); 0"));
    assert_eq!(
        policies(&mut page),
        ["default-src 'none'; base-uri 'none'; form-action 'none'"]
    );
    assert_eq!(*told.borrow(), [(Vec::new(), true)]);
    assert!(console(&mut page)[0].1.contains("(PolicyTooLong)"));
}

/// `'self'` in a `<meta>`'s policy is the document's URL's origin; a
/// document of a `data:` URL, whose origin is opaque, has none, and its
/// `'self'` matches nothing, its own scheme's URLs neither.
#[test]
fn self_in_a_metas_policy_is_the_documents() {
    let (mut page, _) = page("https://example.test:8443/dir/page.html");
    page.eval(
        "meta(\"img-src 'self'\"); img('https://example.test:8443/a.png'); \
         img('https://example.test/b.png'); 0",
    );
    assert_eq!(turn(&mut page), ["https://example.test:8443/a.png"]);
    assert!(log(&mut page).ends_with("|error https://example.test/b.png"));

    let (mut page, _) = self::page("data:text/html,x");
    page.eval("meta(\"img-src 'self'\"); img('data:image/png;base64,AAAA'); 0");
    assert!(turn(&mut page).is_empty());
    assert_eq!(
        log(&mut page),
        "true data img-src enforce|error data:image/png;base64,AAAA"
    );
}

/// `new SecurityPolicyViolationEvent()`: every member has a default, a
/// `disposition` that isn't the enumeration's is a `TypeError`.
#[test]
fn the_events_constructor() {
    let (mut page, _) = page("https://example.test/");
    for (script, value) in [
        (
            "var e = new SecurityPolicyViolationEvent('x'); \
             [e.documentURI, e.referrer, e.blockedURI, e.effectiveDirective, e.violatedDirective, \
              e.originalPolicy, e.sourceFile, e.sample, e.disposition, e.statusCode, e.lineNumber, \
              e.columnNumber, e.bubbles, e.composed, e.cancelable, e.isTrusted].join()",
            ",,,,,,,,enforce,0,0,0,false,false,false,false",
        ),
        (
            "e = new SecurityPolicyViolationEvent('y', {documentURI: 'd', referrer: 'r', \
               blockedURI: 'b', effectiveDirective: 'e', violatedDirective: 'v', originalPolicy: 'o', \
               sourceFile: 's', sample: 'm', disposition: 'report', statusCode: 65536 + 404, \
               lineNumber: 7, columnNumber: 9, bubbles: true, composed: true, cancelable: true}); \
             [e.type, e.documentURI, e.referrer, e.blockedURI, e.effectiveDirective, \
              e.violatedDirective, e.originalPolicy, e.sourceFile, e.sample, e.disposition, \
              e.statusCode, e.lineNumber, e.columnNumber, e.bubbles, e.composed, e.cancelable].join()",
            "y,d,r,b,e,v,o,s,m,report,404,7,9,true,true,true",
        ),
        (
            "new SecurityPolicyViolationEvent('z', {disposition: 'block'})",
            "!TypeError",
        ),
        ("new SecurityPolicyViolationEvent()", "!TypeError"),
        (
            "typeof document.onsecuritypolicyviolation + typeof window.onsecuritypolicyviolation",
            "objectobject",
        ),
    ] {
        assert_eq!(page.eval(script), value, "{script}");
    }
}
