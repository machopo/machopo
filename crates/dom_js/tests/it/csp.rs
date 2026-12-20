//! Content Security Policy from script: a `<meta>`'s policy enforced from
//! then on and told to the frame's client, an image a policy refuses
//! (never fetched, `error`, the console, a `securitypolicyviolation` at
//! the document), a report-only policy that only tells, and
//! `SecurityPolicyViolationEvent`. What `connect-src` refuses never
//! leaves; a script or a stylesheet `script-src-elem` or `style-src-elem`
//! refuses is handed to the host refused, a nonce or `'strict-dynamic'`
//! letting one through.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dom_api::{DevToolsFrameToken, ScriptEngine};
use site::csp::{Blocked, Delivery, Directive, Disposition, Policy, SelfSource, Violation};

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

/// What `log` has, emptied. Read by a script, not `eval` (which a policy
/// may refuse), as the other helpers' are.
fn log(page: &mut Page) -> String {
    page.value("log.splice(0).join('|')")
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
        assert_eq!(page.value(member), value, "{member}");
    }
    // A URL that isn't HTTP(S)'s is told by its scheme alone.
    page.exec("img('data:image/png;base64,AAAA')");
    assert!(turn(&mut page).is_empty());
    assert_eq!(page.value("seen.blockedURI"), "data");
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
    page.exec("img('https://example.test/b.png')");
    assert!(turn(&mut page).is_empty());
    console(&mut page);

    // Again: told again, added once.
    page.exec("meta('img-src *')");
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

/// What `connect-src` refuses never leaves: a `fetch()`'s, an XHR's (a
/// synchronous one's before it blocks: a `NetworkError`) and a beacon's
/// requests are handed to the host as refused (a beacon still says it was
/// queued), an `EventSource` and a `WebSocket` as refused connections;
/// each told. What it allows goes as ever.
#[test]
fn connect_src_refuses_fetches_and_connections_before_they_leave() {
    let (mut page, _) = page("https://example.test/page");
    let sink = crate::fetch::Sink::on(&mut page);
    let sources = Rc::new(RefCell::new(Vec::new()));
    let sockets = Rc::new(RefCell::new(Vec::new()));
    {
        let sources = sources.clone();
        page.engine
            .dom_mut()
            .set_event_source_submitter(Box::new(move |command| {
                sources.borrow_mut().push(command);
            }));
        let sockets = sockets.clone();
        page.engine
            .dom_mut()
            .set_websocket_submitter(Box::new(move |command| {
                sockets.borrow_mut().push(command);
            }));
    }
    page.eval("meta(\"connect-src 'self'\"); 0");
    assert_eq!(
        page.eval(
            "fetch('https://other.test/a').catch(() => {}); fetch('/b'); \
             var x = new XMLHttpRequest(); x.open('GET', 'https://other.test/x'); x.send(); \
             var beacon = navigator.sendBeacon('https://other.test/beacon', 'x'); \
             var y = new XMLHttpRequest(); y.open('GET', 'https://other.test/sync', false); \
             try { y.send(); } catch (e) { log.push(e.name); } \
             var z = new XMLHttpRequest(); z.open('GET', '/sync', false); \
             try { z.send(); } catch (e) { log.push(e.name); } \
             new EventSource('https://other.test/es'); new EventSource('/es'); \
             new WebSocket('wss://other.test/ws'); new WebSocket('wss://example.test/ws'); \
             String(beacon)"
        ),
        "true"
    );
    let sent: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::Fetch(request, _) => format!("sent {}", request.url),
            crate::fetch::Sent::RefusedFetch(request) => format!("refused {}", request.url),
            crate::fetch::Sent::Sync(url) => format!("sync {url}"),
            other => panic!("a fetch's: {other:?}"),
        })
        .collect();
    assert_eq!(
        sent,
        [
            "refused https://other.test/a",
            "sent https://example.test/b",
            "refused https://other.test/x",
            "refused https://other.test/beacon",
            "sync https://example.test/sync",
        ]
    );
    let sources: Vec<String> = sources
        .take()
        .into_iter()
        .map(|command| match command {
            dom::EventSourceCommand::Connect { url, .. } => format!("connect {url}"),
            dom::EventSourceCommand::Refused { .. } => "refused".to_owned(),
            other => panic!("a connection's: {other:?}"),
        })
        .collect();
    assert_eq!(sources, ["refused", "connect https://example.test/es"]);
    let sockets: Vec<String> = sockets
        .take()
        .into_iter()
        .map(|command| match command {
            dom::WebSocketCommand::Open { url, .. } => format!("open {url}"),
            dom::WebSocketCommand::Refused { .. } => "refused".to_owned(),
            other => panic!("a connection's: {other:?}"),
        })
        .collect();
    assert_eq!(sockets, ["refused", "open wss://example.test/ws"]);
    turn(&mut page);
    let blocked = [
        "https://other.test/a",
        "https://other.test/x",
        "https://other.test/beacon",
        "https://other.test/sync",
        "https://other.test/es",
        "wss://other.test/ws",
    ];
    assert_eq!(
        log(&mut page),
        std::iter::once("NetworkError".to_owned())
            .chain(std::iter::once("NetworkError".to_owned()))
            .chain(
                blocked
                    .iter()
                    .map(|url| format!("true {url} connect-src enforce"))
            )
            .collect::<Vec<_>>()
            .join("|")
    );
    let told = console(&mut page);
    assert_eq!(told.len(), blocked.len());
    assert!(
        told.iter()
            .zip(blocked)
            .all(|((_, text), url)| text.starts_with(&format!("Connecting to '{url}'"))),
        "{told:?}"
    );
}

/// A violation of the page's `connect-src 'self'` at a redirect to
/// `https://other.test/x` of a request for `asked`, as the browser finds
/// one.
fn found_at_a_redirect(asked: &str, disposition: Disposition) -> Violation {
    Violation {
        effective_directive: Directive::ConnectSrc,
        original_policy: "connect-src 'self'".to_owned(),
        disposition,
        blocked: Blocked::Url(url::Url::parse(asked).unwrap()),
        sample: String::new(),
        message: "Connecting to 'https://other.test/x' violates the browser's.".to_owned(),
        report_to: None,
        report_uris: Vec::new(),
    }
}

/// A sync load whose answer is `answers`', one at a time, as the browser
/// would give it after following its redirects.
#[derive(Clone, Default)]
struct Answering(Rc<RefCell<Vec<dom_api::SyncXhrAnswer>>>);

impl dom_api::LoadSink for Answering {
    fn start_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn register_blob_url(&self, _: dom_api::FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: dom_api::FrameId) {}

    fn fetch_sync(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> dom_api::SyncXhrAnswer {
        self.0.borrow_mut().remove(0)
    }
}

/// What the browser found at the redirects of a synchronous XHR it
/// followed is told as of its document, as the page's own checks are: the
/// console has the browser's words, and a `securitypolicyviolation` fires
/// naming the URL first asked for, after the call returns or throws. One
/// only reported, with the load gone on, too.
#[test]
fn what_the_browser_found_at_a_sync_xhrs_redirects_is_told_of_its_document() {
    let (mut page, _) = page("https://example.test/page");
    let answers = Answering::default();
    page.engine.set_load_sink(Box::new(answers.clone()));
    answers.0.borrow_mut().extend([
        dom_api::SyncXhrAnswer {
            outcome: dom_api::SyncXhrOutcome::NetworkError,
            csp_violations: vec![found_at_a_redirect(
                "https://example.test/refused",
                Disposition::Enforce,
            )],
        },
        dom_api::SyncXhrAnswer {
            outcome: dom_api::SyncXhrOutcome::Response {
                head: dom_api::XhrResponseHead {
                    tainting: protocol::network::ResponseTainting::Basic,
                    url: "https://other.test/x".to_owned(),
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                },
                body: b"ok".to_vec(),
            },
            csp_violations: vec![found_at_a_redirect(
                "https://example.test/reported",
                Disposition::Report,
            )],
        },
    ]);
    page.eval(
        "meta(\"connect-src 'self'\"); \
         var y = new XMLHttpRequest(); y.open('GET', '/refused', false); \
         try { y.send(); } catch (e) { log.push(e.name); } \
         var z = new XMLHttpRequest(); z.open('GET', '/reported', false); \
         z.send(); log.push(z.status); 0",
    );
    assert!(answers.0.borrow().is_empty());
    let told = console(&mut page);
    assert_eq!(
        told,
        [
            (
                dom::ConsoleLevel::Error,
                "Connecting to 'https://other.test/x' violates the browser's.".to_owned()
            ),
            (
                dom::ConsoleLevel::Info,
                "Connecting to 'https://other.test/x' violates the browser's.".to_owned()
            ),
        ]
    );
    turn(&mut page);
    assert_eq!(
        log(&mut page),
        "NetworkError|200|true https://example.test/refused connect-src enforce|\
         true https://example.test/reported connect-src report"
    );
}

/// What the browser found at the redirect of an `EventSource`'s request
/// it followed is told as of the `EventSource`'s document; for one closed
/// since, nothing is.
#[test]
fn what_the_browser_found_at_an_event_sources_redirect_is_told_of_its_document() {
    let (mut page, _) = page("https://example.test/page");
    let sources = Rc::new(RefCell::new(Vec::new()));
    {
        let sources = sources.clone();
        page.engine
            .dom_mut()
            .set_event_source_submitter(Box::new(move |command| {
                sources.borrow_mut().push(command);
            }));
    }
    page.eval(
        "meta(\"connect-src 'self'\"); var a = new EventSource('/a'); new EventSource('/b'); 0",
    );
    let connections: Vec<u64> = sources
        .take()
        .into_iter()
        .filter_map(|command| match command {
            dom::EventSourceCommand::Connect { connection_id, .. } => Some(connection_id),
            _ => None,
        })
        .collect();
    let [a, b] = connections[..] else {
        panic!("{connections:?}");
    };
    page.eval("a.close(); 0");
    page.engine.dom_mut().mutate(|cx| {
        for (connection, asked) in [(a, "https://example.test/a"), (b, "https://example.test/b")] {
            cx.report_event_source_csp_violations(
                connection,
                vec![found_at_a_redirect(asked, Disposition::Enforce)],
            );
        }
    });
    assert_eq!(
        console(&mut page),
        [(
            dom::ConsoleLevel::Error,
            "Connecting to 'https://other.test/x' violates the browser's.".to_owned()
        )]
    );
    turn(&mut page);
    assert_eq!(
        log(&mut page),
        "true https://example.test/b connect-src enforce"
    );
}

/// A script `script-src-elem` (or what it falls back to) refuses is
/// handed to the host refused, its request never made, and told; its
/// element's nonce lets one through, as does `'strict-dynamic'` for one
/// script inserted; a module's graph and an `import()` too.
#[test]
fn script_src_refuses_a_script_a_nonce_or_strict_dynamic_allows() {
    let (mut page, _) = page("https://example.test/page");
    let sink = crate::fetch::Sink::on(&mut page);
    page.eval(
        "meta(\"script-src 'self' 'nonce-abc'\"); \
         function script(src, nonce, type) { var s = document.createElement('script'); \
           s.src = src; if (nonce) s.setAttribute('nonce', nonce); if (type) s.type = type; \
           s.onerror = () => log.push('error ' + src); document.body.appendChild(s); } \
         script('https://other.test/a.js'); script('https://other.test/b.js', 'abc'); \
         script('/c.js'); script('https://other.test/m.mjs', '', 'module'); \
         script('https://other.test/n.mjs', ' abc ', 'module'); 0",
    );
    let sent = |sink: &crate::fetch::Sink| -> Vec<String> {
        let mut sent: Vec<String> = sink
            .take()
            .into_iter()
            .map(|sent| match sent {
                crate::fetch::Sent::Script(request, _) => format!("sent {}", request.url),
                crate::fetch::Sent::Refused(url) => format!("refused {url}"),
                other => panic!("a script's: {other:?}"),
            })
            .collect();
        sent.sort();
        sent
    };
    assert_eq!(
        sent(&sink),
        [
            "refused https://other.test/a.js",
            "refused https://other.test/m.mjs",
            "sent https://example.test/c.js",
            "sent https://other.test/b.js",
            "sent https://other.test/n.mjs",
        ]
    );
    // What each kept carries, for its redirects to be asked of: a refused
    // one's too, until it fails.
    let kept: Vec<(String, String)> = (1..=5)
        .filter_map(|id| page.engine.dom_mut().sent_request(id))
        .map(|sent| (sent.url, sent.metadata.nonce))
        .collect();
    assert_eq!(
        kept,
        [
            ("https://other.test/a.js".to_owned(), String::new()),
            ("https://other.test/b.js".to_owned(), "abc".to_owned()),
            ("https://example.test/c.js".to_owned(), String::new()),
            ("https://other.test/m.mjs".to_owned(), String::new()),
            ("https://other.test/n.mjs".to_owned(), " abc ".to_owned()),
        ]
    );
    turn(&mut page);
    let told = log(&mut page);
    assert!(
        told.contains("true https://other.test/a.js script-src-elem enforce")
            && told.contains("true https://other.test/m.mjs script-src-elem enforce"),
        "{told}"
    );

    // `'strict-dynamic'`: what script inserts goes, whatever its URL; the
    // places listed count for nothing.
    let (mut dynamic, _) = self::page("https://example.test/page");
    let sink = crate::fetch::Sink::on(&mut dynamic);
    dynamic.eval(
        "meta(\"script-src 'strict-dynamic' https://example.test\"); \
         var s = document.createElement('script'); s.src = 'https://other.test/d.js'; \
         document.body.appendChild(s); 0",
    );
    assert_eq!(sent(&sink), ["sent https://other.test/d.js"]);
    assert!(console(&mut dynamic).is_empty());
}

/// A form's `javascript:` action, which goes to no browser, is asked of
/// its document's `form-action` as the form is submitted: one it refuses
/// doesn't run and is told as Blink tells it; one it allows runs. An
/// action of another scheme is the browser's to ask.
#[test]
fn form_action_refuses_a_javascript_action_before_it_runs() {
    let (mut page, _) = page("https://example.test/page");
    page.load();
    page.eval(
        "document.body.innerHTML = \
           '<form id=f action=\"javascript:log.push(\\'ran\\')\"></form>' + \
           '<form id=g action=\"https://other.test/x\"></form>'; \
         document.getElementById('f').submit(); 0",
    );
    turn(&mut page);
    assert_eq!(log(&mut page), "ran", "no policy: it runs");

    page.eval("meta(\"form-action 'self'\"); document.getElementById('f').submit(); 0");
    turn(&mut page);
    assert_eq!(log(&mut page), "true javascript form-action enforce");
    assert_eq!(
        console(&mut page),
        [(
            dom::ConsoleLevel::Error,
            "Sending form data to 'javascript:log.push('ran')' violates the following Content Security Policy directive: \"form-action 'self'\". The action has been blocked.".to_owned()
        )]
    );

    page.eval("document.getElementById('g').submit(); 0");
    turn(&mut page);
    assert_eq!(log(&mut page), "", "the browser's to ask");
    assert!(console(&mut page).is_empty());
}

/// What the browser found of a navigation of a child frame of the
/// document is told as the document's own: the console has the
/// browser's words, and the event names a frame of another origin by
/// that origin alone (Blink's cut), one of the document's own whole.
#[test]
fn what_the_browser_found_of_a_frames_navigation_is_told_of_its_parent() {
    let (mut page, _) = page("https://example.test/page");
    let document = document(&mut page);
    let found = |blocked: &str| Violation {
        effective_directive: Directive::FrameSrc,
        original_policy: "frame-src 'none'".to_owned(),
        disposition: Disposition::Enforce,
        blocked: Blocked::Url(url::Url::parse(blocked).unwrap()),
        sample: String::new(),
        message: format!("Framing '{blocked}' violates the browser's.\n"),
        report_to: None,
        report_uris: Vec::new(),
    };
    page.engine.dom_mut().mutate(|cx| {
        cx.report_csp_violations(
            dom::CspContext::document(document.get(cx.gc)),
            vec![
                found("https://other.test/"),
                found("https://example.test/child?q#f"),
            ],
        );
    });
    assert_eq!(
        console(&mut page),
        [
            (
                dom::ConsoleLevel::Error,
                "Framing 'https://other.test/' violates the browser's.\n".to_owned()
            ),
            (
                dom::ConsoleLevel::Error,
                "Framing 'https://example.test/child?q#f' violates the browser's.\n".to_owned()
            ),
        ]
    );
    turn(&mut page);
    assert_eq!(
        log(&mut page),
        "true https://other.test frame-src enforce|\
         true https://example.test/child?q frame-src enforce"
    );
}

/// `text`, an enforced (or report-only) policy as a response's header
/// gives it, the page's document's.
fn header_policy(page: &mut Page, text: &str, disposition: Disposition) {
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: Arc<[Policy]> = [Policy::parse(text, disposition, Delivery::Header, &own)].into();
    let document = document(page);
    page.engine.dom_mut().mutate(|cx| {
        cx.set_document_content_security_policies(document.get(cx.gc), policies);
    });
}

/// The page's helpers for inline content: `ran`, what inline scripts ran;
/// `told`, what the `securitypolicyviolation`s said (their target's name,
/// `blockedURI`, `effectiveDirective`, `disposition`, `sample`, and where);
/// `inline` and `style`, an element of the text inserted.
fn inline_page(url: &str) -> (Page, Told) {
    let (mut page, told) = page(url);
    page.eval(
        "var ran = []; var told = []; \
         addEventListener('securitypolicyviolation', e => told.push([e.target.nodeName, \
           e.blockedURI, e.effectiveDirective, e.disposition, JSON.stringify(e.sample), \
           e.sourceFile, e.lineNumber, e.columnNumber].join(' '))); \
         function inline(text, nonce, type) { var s = document.createElement('script'); \
           if (nonce) s.setAttribute('nonce', nonce); if (type) s.type = type; s.text = text; \
           document.body.appendChild(s); return s; } \
         function style(text, nonce) { var s = document.createElement('style'); \
           if (nonce) s.setAttribute('nonce', nonce); s.textContent = text; \
           s.onerror = () => ran.push('error'); document.body.appendChild(s); return s; } 0",
    );
    (page, told)
}

fn told(page: &mut Page) -> String {
    page.value("told.splice(0).join('|')")
}

fn ran(page: &mut Page) -> String {
    page.value("ran.splice(0).join()")
}

/// An inline script runs only if its document's policy lets it: its
/// element's nonce, a hash of its text (UTF-8's; SHA-256, -384 or -512),
/// `'unsafe-inline'` with neither in the list. One refused doesn't run, and fires no `error`: a
/// `securitypolicyviolation` at it says `inline`, the console as Chromium
/// says it. A module's too.
#[test]
fn an_inline_script_runs_only_as_its_documents_policy_lets_it() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"script-src 'nonce-abc' \
           'sha384-chdkw5b6dNk1L/P2uylhlBcNOjp/H3NOOFWTyAR5sHreXMaio04cMBek1BovjwCa' \
           'sha256-xETDhijO2z32O/iU//UA4rFdF1aW0z4ABLfDyXjgRWQ=' \
           'sha512-3ghAGikdgBUiYrK8p/4DUM7qj0JWN5j2qjOaJ4VCzJ0U9ChGbmrpRHuQ/dIhj/3PCZ91mhgUcefMpbu6pxy1+A==' \
           'unsafe-inline'\"); \
         inline('ran.push(1)', 'abc'); inline('ran.push(2)'); inline('ran.push(3)'); \
         inline('ran.push(4)', 'def'); inline('ran.push(\"é\")'); \
         inline('ran.push(6)', 'abc', 'module'); inline('ran.push(7)', '', 'module'); \
         inline('ran.push(8)'); 0",
    );
    turn(&mut page);
    // A module's runs in a task of its own, after.
    assert_eq!(ran(&mut page), "1,3,é,8,6");
    assert_eq!(
        told(&mut page),
        ["SCRIPT inline script-src-elem enforce \"\"  0 0"; 3].join("|")
    );
    let console = console(&mut page);
    assert_eq!(console.len(), 3);
    assert_eq!(
        console[0],
        (
            dom::ConsoleLevel::Error,
            "Executing inline script violates the following Content Security Policy directive 'script-src 'nonce-abc' 'sha384-chdkw5b6dNk1L/P2uylhlBcNOjp/H3NOOFWTyAR5sHreXMaio04cMBek1BovjwCa' 'sha256-xETDhijO2z32O/iU//UA4rFdF1aW0z4ABLfDyXjgRWQ=' 'sha512-3ghAGikdgBUiYrK8p/4DUM7qj0JWN5j2qjOaJ4VCzJ0U9ChGbmrpRHuQ/dIhj/3PCZ91mhgUcefMpbu6pxy1+A==' 'unsafe-inline''. Note that 'unsafe-inline' is ignored if either a hash or nonce value is present in the source list. The action has been blocked.".to_owned()
        )
    );
    assert_eq!(
        page.value("log.filter(l => l.startsWith('error')).length"),
        "0"
    );
}

/// `'strict-dynamic'` lets an inline script that script inserted run, not
/// one the parser did (that is the parser's, which the nonce is for). A
/// policy that only reports lets it run and tells, its sample with
/// `'report-sample'`: its text without the whitespace around it, 40
/// characters at most.
#[test]
fn strict_dynamic_and_report_only_let_an_inline_script_run() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval("meta(\"script-src 'strict-dynamic' 'nonce-abc'\"); inline('ran.push(1)'); 0");
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert_eq!(told(&mut page), "");

    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'none' 'report-sample'",
        Disposition::Report,
    );
    page.exec("inline('\\n  ran.push(1); /* past forty characters, it is cut */  \\n')");
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert_eq!(
        told(&mut page),
        "SCRIPT inline script-src-elem report \"ran.push(1); /* past forty characters, i\"  0 0"
    );
    assert_eq!(console(&mut page)[0].0, dom::ConsoleLevel::Info);
}

/// An inline style its document's policy refuses has no sheet, and an
/// `error` event, each time its text changes and is still refused (as
/// Chrome, which WPT tests); one of another type is asked nothing. A
/// nonce, or a hash of its text, lets it be.
#[test]
fn an_inline_style_its_policy_refuses_has_no_sheet_and_an_error() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"style-src 'nonce-abc' 'sha256-SNJDlN1Iy2mnt7DOjQIyDb2LQE6O5PQiSZomcdzawQ4='\"); \
         var a = style('q {}', 'abc'), b = style('q {}'), c = style('p {}'); 0",
    );
    assert_eq!(
        page.eval("[a.sheet !== null, b.sheet !== null, c.sheet !== null].join()"),
        "true,false,true"
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "error");
    assert_eq!(
        told(&mut page),
        "STYLE inline style-src-elem enforce \"\"  0 0"
    );
    let console = console(&mut page);
    assert_eq!(
        console,
        [(
            dom::ConsoleLevel::Error,
            "Applying inline style violates the following Content Security Policy directive 'style-src 'nonce-abc' 'sha256-SNJDlN1Iy2mnt7DOjQIyDb2LQE6O5PQiSZomcdzawQ4=''. Either the 'unsafe-inline' keyword, a hash ('sha256-tkEwFriqLJdxxjcMQ1vSu1PG4/QcbFJwRUvd9tjHLvk='), or a nonce ('nonce-...') is required to enable inline execution. The action has been blocked.".to_owned()
        )]
    );
    // Its text changed: asked again, refused again; the hash's text: let be.
    page.eval("b.firstChild.data = 'r {}'; 0");
    assert_eq!(page.eval("String(b.sheet)"), "null");
    turn(&mut page);
    assert_eq!(ran(&mut page), "error");
    page.eval("b.firstChild.data = 'p {}'; 0");
    assert_eq!(page.eval("String(b.sheet !== null)"), "true");
    turn(&mut page);
    assert_eq!(ran(&mut page), "");
    told(&mut page);
    // `textContent` takes its text out, then puts the new in: each change
    // asks (DOM's "replace all"; Chrome sets a lone text's data instead).
    page.eval("b.textContent = 'r {}'; 0");
    turn(&mut page);
    assert_eq!(ran(&mut page), "error,error");
    // Of another type: no sheet anyway, nothing asked; of CSS's again:
    // asked.
    told(&mut page);
    page.eval("b.type = 'text/plain'; b.textContent = 'z {}'; 0");
    turn(&mut page);
    assert_eq!(
        (ran(&mut page), told(&mut page)),
        (String::new(), String::new())
    );
    page.eval("b.type = 'text/css'; 0");
    assert_eq!(page.eval("String(b.sheet)"), "null");
    turn(&mut page);
    assert_eq!(ran(&mut page), "error");
}

/// A violation by an element that left its document before the event's
/// task ran is told at the document.
#[test]
fn a_violation_by_an_element_gone_is_told_at_its_document() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval("meta(\"style-src 'none'\"); style('p {}').remove(); 0");
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "#document inline style-src-elem enforce \"\"  0 0"
    );
}

/// An element's nonce is its own (`nonce`): its attribute sets it, script
/// sets it alone. In a document whose policy came with its response, the
/// attribute of one connected is emptied, the nonce kept (and counted);
/// a clone has the nonce. One a `<meta>` gave hides nothing.
#[test]
fn a_nonce_is_hidden_from_the_attribute_and_kept() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'nonce-abc'", Disposition::Enforce);
    page.exec(
        "var s = document.createElement('script'); s.setAttribute('nonce', 'abc'); \
         s.text = 'ran.push(1)'; var before = [s.getAttribute('nonce'), s.nonce]; \
         document.body.appendChild(s); var c = s.cloneNode(true);",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert_eq!(
        page.value(
            "[before, s.getAttribute('nonce'), s.nonce, c.getAttribute('nonce'), c.nonce].join('/')"
        ),
        "abc,abc//abc//abc"
    );
    page.exec("s.nonce = 'def'");
    assert_eq!(
        page.value("[s.getAttribute('nonce'), s.nonce].join('/')"),
        "/def"
    );
    // Script's nonce, with no attribute: counted.
    page.exec(
        "var t = document.createElement('script'); t.nonce = 'abc'; t.text = 'ran.push(2)'; \
               document.body.appendChild(t);",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "2");
    // An SVG element's too.
    page.exec(
        "var g = document.createElementNS('http://www.w3.org/2000/svg', 'g'); \
         g.setAttribute('nonce', 'x'); document.body.appendChild(g);",
    );
    assert_eq!(
        page.value("[g.getAttribute('nonce'), g.nonce].join('/')"),
        "/x"
    );

    // An attribute already empty is left as it is: no mutation record.
    page.exec(
        "var records = 0; var e = document.createElement('div'); e.setAttribute('nonce', ''); \
         new MutationObserver(r => records += r.length).observe(e, { attributes: true }); \
         document.body.appendChild(e); var f = document.createElement('div'); \
         f.setAttribute('nonce', 'abc'); \
         new MutationObserver(r => records += 10 * r.length).observe(f, { attributes: true }); \
         document.body.appendChild(f);",
    );
    turn(&mut page);
    assert_eq!(page.value("records"), "10");

    let (mut page, _) = inline_page("https://example.test/page");
    page.eval("meta(\"script-src 'nonce-abc'\"); var s = inline('ran.push(1)', 'abc'); 0");
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert_eq!(page.value("s.getAttribute('nonce')"), "abc");
}

/// A script's nonce counts for nothing if an attribute of it has `<script`,
/// `<style` or `<link` in its name or value: markup injected before it may
/// have swallowed its start tag.
#[test]
fn a_nonce_of_a_script_an_attribute_may_have_swallowed_counts_for_nothing() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"script-src 'nonce-abc'\"); \
         inline('ran.push(1)', 'abc').setAttribute('x', 1); \
         var s = document.createElement('script'); s.setAttribute('nonce', 'abc'); \
         s.setAttribute('data', 'a<Style'); s.text = 'ran.push(2)'; document.body.appendChild(s); 0",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    // An external one's request carries no nonce, and is refused.
    let sink = crate::fetch::Sink::on(&mut page);
    page.exec(
        "var t = document.createElement('script'); t.setAttribute('nonce', 'abc'); \
         t.setAttribute('data', '<link'); t.src = 'https://other.test/a.js'; \
         document.body.appendChild(t);",
    );
    let sent: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::Refused(url) => format!("refused {url}"),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(sent, ["refused https://other.test/a.js"]);
}

/// A violation by inline content is reported over the network as one of a
/// URL is, `blockedURI` `inline`; two of different texts at the same place
/// (here none: script made them) are two reports, the same text again
/// none more.
#[test]
fn inline_violations_are_reported_once_each() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'none' 'report-sample'; report-uri /r",
        Disposition::Enforce,
    );
    page.exec("inline('a()'); inline('b()'); inline('a()');");
    turn(&mut page);
    let reports: Vec<(String, String, Option<String>)> = page
        .engine
        .dom_mut()
        .take_pending_csp_reports()
        .into_iter()
        .map(|report| {
            (
                report.fields.blocked_url,
                report.fields.sample,
                report.fields.source_file,
            )
        })
        .collect();
    assert_eq!(
        reports,
        [
            ("inline".to_owned(), "a()".to_owned(), None),
            ("inline".to_owned(), "b()".to_owned(), None),
        ]
    );
}

/// Inline content its document's parser made is told where it is: the
/// document's URL, the line its start tag ends on, column 1 (the parser
/// gives no column). A script the parser inserted isn't let be by
/// `'strict-dynamic'`: the nonce is for it.
#[test]
fn inline_content_the_parser_made_is_told_where_it_is() {
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><meta http-equiv=content-security-policy \
         content=\"script-src 'strict-dynamic' 'nonce-abc'; style-src 'none'\">\n\
         <script nonce=abc>var ran = [], told = []; addEventListener('securitypolicyviolation', \
           e => told.push([e.target.nodeName, e.sourceFile, e.lineNumber, e.columnNumber].join(' ')));\
         </script>\n\n<script>ran.push(1)</script><style\n>p {}</style>",
    );
    page.tasks();
    assert_eq!(page.eval("ran.join()"), "");
    assert_eq!(
        page.eval("told.join('|')"),
        "SCRIPT https://example.test/a/ 4 1|STYLE https://example.test/a/ 5 1"
    );
}

/// A nonce the parser gives the document's `<body>` or `<html>` with the
/// attributes of a second start tag of it is hidden as one connected is:
/// markup injected before a nonced script, the tag left open, would give
/// the script's nonce to it so, for a selector to find.
#[test]
fn a_nonce_the_parser_merges_into_the_body_is_hidden() {
    let mut page = crate::document_write::Page::new();
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: Arc<[Policy]> = [Policy::parse(
        "script-src 'nonce-secret'",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    )]
    .into();
    page.with_document(|cx, document| {
        cx.set_document_content_security_policies(document, policies);
    });
    page.body(
        "<!DOCTYPE html><body>\n<body\n<script nonce=\"secret\"></script>\
         <html\n<script nonce=\"secret\"></script>",
        true,
    );
    page.parse();
    assert_eq!(
        page.eval(
            "[document.body.getAttribute('nonce'), document.body.nonce, \
              document.documentElement.getAttribute('nonce'), document.documentElement.nonce].join()"
        ),
        ",secret,,secret"
    );
}

/// An event handler attribute is asked of its document's policy as it is
/// set (`script-src-attr`): one refused isn't the handler, which stays as
/// it was (an IDL attribute's function here), and is told whether or not
/// its event ever fires, nowhere (a script set it); a hash of it counts
/// with `'unsafe-hashes'`, of an element not in the document too.
#[test]
fn an_event_handler_attribute_is_asked_as_it_is_set() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"script-src 'nonce-abc' 'unsafe-hashes' \
           'sha256-QiN+QjvRibImKZfRLE+3QYCGUQS4drSk6oCRYwSoMTY='\"); \
         var d = document.body.appendChild(document.createElement('div')); \
         d.setAttribute('onclick', 'ran.push(1)'); var none = d.onclick === null; \
         d.onclick = () => ran.push('idl'); d.setAttribute('onclick', 'ran.push(2)'); d.click(); \
         var e = document.createElement('div'); e.setAttribute('onclick', 'ran.push(3)'); e.click(); \
         ran.push(none); 0",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "idl,3,true");
    assert_eq!(
        told(&mut page),
        ["DIV inline script-src-attr enforce \"\"  0 0"; 2].join("|")
    );
    let console = console(&mut page);
    assert_eq!(console.len(), 2);
    assert!(
        console[0]
            .1
            .starts_with("Executing inline event handler violates"),
        "{console:?}"
    );
}

/// What lets an event handler be is `script-src-attr`'s, not
/// `script-src-elem`'s; a report-only policy's refusal is told once, as
/// it is set, not again as it is compiled: where the script that set it
/// is (V8's column of the call's name).
#[test]
fn an_event_handler_is_asked_of_script_src_attr_once() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"script-src 'none'; script-src-attr 'unsafe-inline'\"); \
         var d = document.body.appendChild(document.createElement('div')); \
         d.setAttribute('onclick', 'ran.push(1)'); d.click(); 0",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert_eq!(told(&mut page), "");

    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'none'", Disposition::Report);
    page.exec(
        "var d = document.body.appendChild(document.createElement('div')); \
         d.setAttribute('onclick', 'ran.push(1)'); d.click(); d.click();",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "1,1");
    assert_eq!(
        told(&mut page),
        "DIV inline script-src-attr report \"\" https://example.test/ 1 69"
    );
}

/// An event handler not asked of its document's policy as it was set, a
/// clone's or one set where no window shows the document (one
/// `createHTMLDocument` made), is asked as it is first compiled, of the
/// document it is in then: here one a `<meta>` gave a policy after they
/// were set. Refused, it is null from then on.
#[test]
fn an_event_handler_set_without_asking_is_asked_as_it_is_compiled() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "var w = document.implementation.createHTMLDocument('').createElement('div'); \
         w.setAttribute('onclick', 'ran.push(1)'); \
         var c = document.createElement('div'); c.setAttribute('onclick', 'ran.push(2)'); \
         var k = c.cloneNode(); \
         meta(\"script-src 'nonce-abc'\"); \
         document.body.append(w, k); w.click(); w.click(); k.click(); k.click(); \
         ran.push(w.onclick === null, k.onclick === null); 0",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "true,true");
    assert_eq!(
        told(&mut page),
        ["DIV inline script-src-attr enforce \"\"  0 0"; 2].join("|")
    );

    // Told where the script that fired the event is, not where a listener
    // after the handler runs.
    let (mut page, _) = inline_page("https://example.test/page");
    page.exec(
        "var c = document.createElement('div'); c.setAttribute('onclick', 'ran.push(1)'); \
         var k = c.cloneNode(); meta(\"script-src 'nonce-abc'\");",
    );
    page.exec(
        "document.body.append(k); k.addEventListener('click', () => document.createElement('p'));\n\
         k.click();",
    );
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "DIV inline script-src-attr enforce \"\" https://example.test/ 2 3"
    );
}

/// The parser's event handler attribute is refused whether or not its
/// event fires, and told nowhere, as Chromium tells it (WPT's
/// `targeting-for-inline-handler-in-markup.html` wants line 0).
#[test]
fn the_parsers_event_handler_is_refused_as_it_is_set() {
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><meta http-equiv=content-security-policy \
         content=\"script-src 'nonce-abc'\">\n\
         <script nonce=abc>var told = []; addEventListener('securitypolicyviolation', \
           e => told.push([e.target.nodeName, e.effectiveDirective, e.sourceFile, \
             e.lineNumber, e.columnNumber].join(' ')));\
         </script>\n\n<a onclick=\"void 0\"></a>",
    );
    page.tasks();
    assert_eq!(
        page.eval("told.join('|') + ' ' + (document.querySelector('a').onclick === null)"),
        "A script-src-attr  0 0 true"
    );
}

/// A `style` attribute its document's policy refuses (`style-src-attr`)
/// gives its element no declarations, not even those it had (CSSOM's,
/// one let be before); the attribute stays. CSSOM's are let be, and
/// written to the attribute; a hash counts with `'unsafe-hashes'`. A
/// clone has the original's lot, unasked.
#[test]
fn a_style_attribute_its_policy_refuses_has_no_declarations() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"style-src 'self' 'unsafe-hashes' \
           'sha256-HLYQotPQVFHlyWBffjUNhxiEp+gC3dhxk60JPorML7M='\"); \
         var d = document.body.appendChild(document.createElement('div')); \
         function at(e) { ran.push(e.style.color + '/' + e.getAttribute('style')); } \
         d.setAttribute('style', 'color: red'); at(d); \
         d.style.color = 'blue'; at(d); \
         d.setAttribute('style', 'color: green'); at(d); \
         d.setAttribute('style', 'color: red'); at(d); \
         var k = d.cloneNode(); at(k); \
         d.style.color = 'blue'; at(d.cloneNode()); \
         d.removeAttribute('style'); d.setAttribute('style', 'color: green'); at(d); 0",
    );
    turn(&mut page);
    assert_eq!(
        ran(&mut page),
        "/color: red,blue/color: blue;,green/color: green,/color: red,/color: red,\
         blue/color: blue;,green/color: green"
    );
    assert_eq!(
        told(&mut page),
        ["DIV inline style-src-attr enforce \"\"  0 0"; 2].join("|")
    );
    let console = console(&mut page);
    assert!(
        console[0].1.starts_with(
            "Applying inline style violates the following Content Security Policy directive 'style-src 'self'"
        ),
        "{console:?}"
    );
}

/// The parser's `style` attribute is told where the parser was; one in a
/// user agent's shadow tree (a text field's placeholder's) isn't asked.
#[test]
fn the_parsers_style_attribute_is_told_where_it_is() {
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><meta http-equiv=content-security-policy \
         content=\"script-src 'nonce-abc'; style-src 'none'\">\n\
         <script nonce=abc>var told = []; addEventListener('securitypolicyviolation', \
           e => told.push([e.target.nodeName, e.effectiveDirective, e.sourceFile, \
             e.lineNumber, e.columnNumber].join(' ')));\
         </script>\n\n<p style=\"color: red\"></p><input placeholder=x>",
    );
    // What a style update makes first: the field's shadow tree, its
    // placeholder's `style` set, then set again as its value is.
    page.with_document(|cx, _| cx.create_scheduled_shadow_trees());
    page.tasks();
    page.eval("(document.querySelector('input').value = 'y', 0)");
    page.with_document(|cx, _| cx.create_scheduled_shadow_trees());
    page.tasks();
    assert_eq!(
        page.eval("told.join('|') + ' ' + document.querySelector('p').style.color"),
        "P style-src-attr https://example.test/a/ 4 1 "
    );
}

/// A `javascript:` URL is asked of the policy of the document that
/// navigates as the navigation starts, and of the one navigated's as it
/// runs (here the same document, which a `<meta>` gave a policy between
/// the two): the URL percent-decoded, `javascript:` and all, its hash with
/// `'unsafe-hashes'`. One refused doesn't run.
#[test]
fn a_javascript_url_is_asked_as_it_starts_and_as_it_runs() {
    let (mut page, _) = inline_page("https://example.test/page");
    page.eval(
        "meta(\"script-src 'nonce-abc' 'unsafe-hashes' \
           'sha256-2nNNz5hGQsxM5i9ojLEEwOjmmO/MNANm4LEfjwKgnug='\"); \
         location.href = 'javascript:ran.push(1)'; \
         var a = document.body.appendChild(document.createElement('a')); \
         a.href = 'javascript:ran.push(2)'; a.click(); \
         location.href = 'javascript:ran.push(%33)'; 0",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "3");
    assert_eq!(
        told(&mut page),
        ["#document inline script-src-elem enforce \"\"  0 0"; 2].join("|")
    );
    let console = console(&mut page);
    assert!(
        console[0]
            .1
            .starts_with("Running the JavaScript URL violates"),
        "{console:?}"
    );

    let (mut page, _) = inline_page("https://example.test/page");
    page.eval("location.href = 'javascript:ran.push(4)'; meta(\"script-src 'none'\"); 0");
    turn(&mut page);
    assert_eq!(ran(&mut page), "");
    assert_eq!(
        told(&mut page),
        "#document inline script-src-elem enforce \"\"  0 0"
    );

    // Refused as it starts: told where the script that started it is.
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'self'", Disposition::Enforce);
    page.exec("ran.push(0);\n  location.href = 'javascript:ran.push(5)';");
    turn(&mut page);
    assert_eq!(ran(&mut page), "0");
    assert_eq!(
        told(&mut page),
        "#document inline script-src-elem enforce \"\" https://example.test/ 2 17"
    );
}

/// An iframe's `javascript:` `src` its document's policy refuses goes
/// nowhere, told at the iframe; one it lets be commits. A parent's policy
/// refuses its child's navigation to one whatever the child's own (none
/// here), told at the iframe too.
#[test]
fn an_iframes_javascript_src_is_asked_of_its_documents_policy() {
    let mut engine = crate::frames::engine();
    crate::frames::run(
        &mut engine,
        "document.documentElement.insertBefore(document.createElement('head'), document.body); \
         var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; \
         m.content = \"script-src 'unsafe-hashes' \
           'sha256-2nNNz5hGQsxM5i9ojLEEwOjmmO/MNANm4LEfjwKgnug='\"; document.head.appendChild(m); \
         addEventListener('securitypolicyviolation', e => log.push(e.target.nodeName)); \
         for (var src of ['javascript:ran.push(3)', 'javascript:ran.push(4)']) { \
           var f = document.createElement('iframe'); f.src = src; document.body.appendChild(f); }",
    );
    let made = crate::frames::created(&mut engine, &[]);
    let [(allowed, _), (refused, _)] = made[..] else {
        panic!("{made:?}");
    };
    assert!(engine.take_commit_here(allowed).is_some());
    assert_eq!(engine.take_commit_here(refused), None);
    engine.run_all_due_tasks();
    assert_eq!(crate::frames::log(&mut engine), "IFRAME");

    engine.dom_mut().mutate(|cx| {
        let document = dom_api::frame_tree::document(cx, refused).expect("its document");
        cx.set_document_content_security_policies(document, Arc::from([]));
    });
    crate::frames::run(
        &mut engine,
        "f.contentWindow.location.href = 'javascript:parent.log.push(1)'",
    );
    engine.run_all_due_tasks();
    assert_eq!(crate::frames::log(&mut engine), "IFRAME");
}

/// What `eval` with a policy's refusal throws, and its message (V8's).
const REFUSED_EVAL: &str = "EvalError: Code generation from strings disallowed for this context";

/// A string compiled as script (`eval`, `Function`) is asked of
/// `script-src`: one refused throws V8's `EvalError` and is told at the
/// document, where the script that asked is (V8's column of the call), as
/// Chromium tells it; a value that isn't a string is no code and is let
/// through, unasked. A policy that only reports lets it run and tells,
/// its sample with `'report-sample'`.
#[test]
fn a_string_compiled_as_script_is_asked_of_script_src() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'self'", Disposition::Enforce);
    assert_eq!(page.value("eval(5)"), "5");
    assert_eq!(told(&mut page), "");
    page.exec(
        "var thrown = []; try { eval('ran.push(1)'); } catch (e) { thrown.push(String(e)); }\n\
         try { new Function('ran.push(2)'); } catch (e) { thrown.push(String(e)); }",
    );
    assert_eq!(page.value("thrown.join('|')"), [REFUSED_EVAL; 2].join("|"));
    turn(&mut page);
    assert_eq!(ran(&mut page), "");
    assert_eq!(
        told(&mut page),
        "#document eval script-src enforce \"\" https://example.test/ 1 24|\
         #document eval script-src enforce \"\" https://example.test/ 2 7"
    );
    let console = console(&mut page);
    assert_eq!(
        console[0],
        (
            dom::ConsoleLevel::Error,
            "Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: \"script-src 'self'\".\n The action has been blocked.".to_owned()
        )
    );
    assert_eq!(console.len(), 2);

    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'self' 'report-sample'",
        Disposition::Report,
    );
    page.exec("var got = eval(' 6 * 7 ');");
    assert_eq!(page.value("got"), "42");
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "#document eval script-src report \"6 * 7\" https://example.test/ 1 11"
    );
    assert_eq!(self::console(&mut page)[0].0, dom::ConsoleLevel::Info);
}

/// A realm asks its policies of strings from the moment one refuses them
/// (a `<meta>`'s added, the document's set again) till none does: a script
/// inserted with the `<meta>` in one operation asks, as does the next
/// script of the parser's `<meta>`'s document.
#[test]
fn a_realm_asks_of_strings_while_a_policy_refuses_them() {
    let (mut page, _) = inline_page("https://example.test/page");
    assert_eq!(page.value("eval('1')"), "1");
    page.exec("meta(\"script-src 'self' 'unsafe-eval'\")");
    assert_eq!(page.value("eval('2')"), "2");
    page.exec("meta(\"default-src 'self'\")");
    assert_eq!(page.value("eval('3')"), "!EvalError");
    let document = document(&mut page);
    page.engine.dom_mut().mutate(|cx| {
        cx.set_document_content_security_policies(document.get(cx.gc), Arc::from([]));
    });
    assert_eq!(page.value("eval('4')"), "4");
    header_policy(&mut page, "script-src 'self'", Disposition::Report);
    assert_eq!(page.value("eval('5')"), "5");
    turn(&mut page);
    assert_eq!(told(&mut page).matches("eval").count(), 2);

    // A `<meta>` and a script inserted at once: the script's steps come
    // after the policy, its `eval` refused.
    let (mut page, _) = inline_page("https://example.test/page");
    page.exec(
        "var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; \
         m.content = \"script-src 'self' 'unsafe-inline'\"; \
         var s = document.createElement('script'); \
         s.text = 'try { eval(\"1\"); ran.push(\"ran\"); } catch (e) { ran.push(e.name); }'; \
         document.head.append(m, s);",
    );
    assert_eq!(ran(&mut page), "EvalError");

    // The parser's `<meta>`: its document's next script asks.
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><meta http-equiv=content-security-policy \
         content=\"script-src 'nonce-abc'\">\n\
         <script nonce=abc>var got; try { eval('1'); got = 'ran'; } catch (e) { got = e.name; }\
         </script>",
    );
    page.tasks();
    assert_eq!(page.eval("got"), "EvalError");

    // The parser's `<meta>` and a timer set before it: the realm asks from
    // the `<meta>`'s insertion, not only from the next script element.
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><script>var got = 'none'; setTimeout(() => { \
         try { eval('1'); got = 'ran'; } catch (e) { got = e.name; } });</script>\
         <meta http-equiv=content-security-policy content=\"script-src 'nonce-abc'\">",
    );
    page.tasks();
    assert_eq!(page.eval("got"), "EvalError");
}

/// A string timer is asked as it is made: one refused is none, its id 0,
/// as Blink has it; one a policy only reports runs. A function's is asked
/// nothing.
#[test]
fn a_string_timer_is_asked_as_it_is_made() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'self' 'report-sample'",
        Disposition::Enforce,
    );
    assert_eq!(
        page.value(
            "[setTimeout('ran.push(1)'), setInterval('ran.push(2)', 1), \
             setTimeout(() => ran.push(3)) > 0].join()"
        ),
        "0,0,true"
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "3");
    let told = told(&mut page);
    assert!(
        told.starts_with(
            "#document eval script-src enforce \"ran.push(1)\" https://example.test/ 1 "
        ) && told.contains("|#document eval script-src enforce \"ran.push(2)\" "),
        "{told}"
    );

    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'self'", Disposition::Report);
    assert_eq!(page.value("setTimeout('ran.push(1)') > 0"), "true");
    turn(&mut page);
    assert_eq!(ran(&mut page), "1");
    assert!(self::told(&mut page).starts_with("#document eval script-src report"));
}

/// A string timer's script is fetched with the options of the script that
/// made the timer (HTML's timer initialization steps): an `import()` in
/// it carries that script's nonce, which one made without gets none.
#[test]
fn a_string_timers_import_carries_its_makers_nonce() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'nonce-abc' 'unsafe-eval'",
        Disposition::Enforce,
    );
    let sink = crate::fetch::Sink::on(&mut page);
    page.exec(
        "inline(\"setTimeout(\\\"import('https://other.test/a.mjs')\\\")\", 'abc'); \
         setTimeout(\"import('https://other.test/b.mjs')\");",
    );
    turn(&mut page);
    let mut sent: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::Script(request, _) => format!("sent {}", request.url),
            crate::fetch::Sent::Refused(url) => format!("refused {url}"),
            other => format!("{other:?}"),
        })
        .collect();
    sent.sort();
    assert_eq!(
        sent,
        [
            "refused https://other.test/b.mjs",
            "sent https://other.test/a.mjs"
        ]
    );
}

/// WebAssembly is asked of `script-src` as it is compiled: `'unsafe-eval'`
/// or `'wasm-unsafe-eval'` lets it be; refused, it throws V8's
/// `CompileError` and is told as Chromium tells it, `wasm-eval`.
#[test]
fn webassembly_is_asked_of_script_src() {
    const MODULE: &str = "new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]))";
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "script-src 'self'", Disposition::Enforce);
    assert_eq!(
        page.value(&format!("{MODULE} && 'compiled'")),
        "!CompileError"
    );
    turn(&mut page);
    let told = told(&mut page);
    assert!(
        told.starts_with("#document wasm-eval script-src enforce \"\" https://example.test/ 1 "),
        "{told}"
    );
    assert_eq!(
        console(&mut page)[0].1,
        "Compiling or instantiating a WebAssembly module violates the following Content Security policy directive because 'unsafe-eval' is not an allowed source of script: \"script-src 'self'\". The action has been blocked."
    );

    for allowed in ["script-src 'wasm-unsafe-eval'", "script-src 'unsafe-eval'"] {
        let (mut page, _) = inline_page("https://example.test/page");
        header_policy(&mut page, allowed, Disposition::Enforce);
        assert_eq!(
            page.value(&format!("{MODULE} && 'compiled'")),
            "compiled",
            "{allowed}"
        );
        let eval = if allowed.contains("wasm") {
            "!EvalError"
        } else {
            "1"
        };
        assert_eq!(page.value("eval('1')"), eval, "{allowed}");
    }
}

/// Inline content script made, not the parser, is told where the script
/// that made it is: a script element as it is connected, a `style`
/// attribute as it is set.
#[test]
fn inline_content_script_made_is_told_where_the_script_is() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(
        &mut page,
        "script-src 'self'; style-src 'self'",
        Disposition::Enforce,
    );
    page.exec(
        "var s = document.createElement('script'); s.text = 'ran.push(1)';\n\
         document.body.appendChild(s);\n  document.body.setAttribute('style', 'color: red');",
    );
    turn(&mut page);
    assert_eq!(ran(&mut page), "");
    assert_eq!(
        told(&mut page),
        "SCRIPT inline script-src-elem enforce \"\" https://example.test/ 2 15|\
         BODY inline style-src-attr enforce \"\" https://example.test/ 3 17"
    );
}

/// A `<base>`'s URL is asked of `base-uri` as it comes, goes or changes
/// its `href`: one refused leaves the base URL the fallback and is told at
/// the document, where the script is, each time it is asked (a `data:`
/// one isn't asked); a report-only policy tells and lets it be; a policy added later leaves a
/// `<base>` there be; the next `<base>` is asked as a refused first one
/// goes.
#[test]
fn a_base_url_is_asked_of_base_uri_as_the_base_comes() {
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "base-uri 'self'", Disposition::Enforce);
    page.exec(
        "var b = document.createElement('base'); b.href = 'https://other.test/x/#f';\n\
         document.head.appendChild(b);",
    );
    assert_eq!(page.value("document.baseURI"), "https://example.test/page");
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "#document https://other.test/x/ base-uri enforce \"\" https://example.test/ 2 15"
    );
    page.exec("b.href = 'https://example.test/b/';");
    assert_eq!(page.value("document.baseURI"), "https://example.test/b/");
    page.exec("b.href = 'https://other.test/x/';");
    assert_eq!(page.value("document.baseURI"), "https://example.test/page");
    turn(&mut page);
    assert_eq!(told(&mut page).matches("base-uri enforce").count(), 1);
    // A `data:` one is never a base URL, and not asked.
    page.exec("b.href = 'data:text/html,x';");
    assert_eq!(page.value("document.baseURI"), "https://example.test/page");
    turn(&mut page);
    assert_eq!(told(&mut page), "");
    page.exec("b.href = 'https://other.test/x/';");
    turn(&mut page);
    told(&mut page);

    // Another `<base>` coming after it asks the refused first one again;
    // the next is asked as the first goes.
    page.exec(
        "var c = document.createElement('base'); c.href = 'https://example.test/c/';\n\
         document.head.appendChild(c); b.remove();",
    );
    assert_eq!(page.value("document.baseURI"), "https://example.test/c/");
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "#document https://other.test/x/ base-uri enforce \"\" https://example.test/ 2 15"
    );

    // Report-only: told, and let be.
    let (mut page, _) = inline_page("https://example.test/page");
    header_policy(&mut page, "base-uri 'none'", Disposition::Report);
    page.exec(
        "var b = document.createElement('base'); b.href = '/r/'; document.head.appendChild(b);",
    );
    assert_eq!(page.value("document.baseURI"), "https://example.test/r/");
    turn(&mut page);
    assert_eq!(
        told(&mut page),
        "#document https://example.test/r/ base-uri report \"\" https://example.test/ 1 71"
    );

    // A policy added later leaves the `<base>` there be.
    let (mut page, _) = inline_page("https://example.test/page");
    page.exec(
        "var b = document.createElement('base'); b.href = 'https://other.test/';\n\
         document.head.appendChild(b);",
    );
    header_policy(&mut page, "base-uri 'self'", Disposition::Enforce);
    assert_eq!(page.value("document.baseURI"), "https://other.test/");
    turn(&mut page);
    assert_eq!(told(&mut page), "");
}

/// The parser's `<base>` is asked as the parser inserts it, after the
/// `<meta>` before it, and told where the parser is.
#[test]
fn the_parsers_base_is_asked_as_it_is_inserted() {
    let mut page = crate::document_write::Page::load(
        "<!DOCTYPE html><script>var told = []; addEventListener('securitypolicyviolation', \
         e => told.push([e.blockedURI, e.sourceFile, e.lineNumber].join(' ')));</script>\n\
         <meta http-equiv=content-security-policy content=\"base-uri 'self'\">\n\
         <base href=https://other.test/>\n\
         <script>var base = document.baseURI;</script>",
    );
    page.tasks();
    assert_eq!(page.eval("base"), "https://example.test/a/");
    assert_eq!(
        page.eval("told.join('|')"),
        "https://other.test/ https://example.test/a/ 3"
    );
}

/// An iframe's initial `about:blank` has its parent's policies as it is
/// made, and asks them of strings from the first; one made before its
/// parent had any keeps none.
#[test]
fn an_about_blank_iframe_asks_of_strings_as_its_parent() {
    let mut engine = crate::frames::engine();
    crate::frames::run(
        &mut engine,
        "var before = document.body.appendChild(document.createElement('iframe')); \
         document.documentElement.insertBefore(document.createElement('head'), document.body); \
         var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; \
         m.content = \"script-src 'self'\"; document.head.appendChild(m); \
         var f = document.body.appendChild(document.createElement('iframe')); \
         for (var w of [f.contentWindow, before.contentWindow]) { \
           try { log.push(w.eval('1')); } catch (e) { log.push(e.name); } }",
    );
    assert_eq!(crate::frames::log(&mut engine), "EvalError / 1");
}

/// An iframe's initial `about:blank` asks its `<base>` of the policies it
/// has from its parent, its base URL falling back to its parent's.
#[test]
fn an_about_blank_iframes_base_is_asked_of_its_parents_policies() {
    let mut engine = crate::frames::engine();
    crate::frames::run(
        &mut engine,
        "document.documentElement.insertBefore(document.createElement('head'), document.body); \
         var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; \
         m.content = \"base-uri 'none'\"; document.head.appendChild(m); \
         var f = document.body.appendChild(document.createElement('iframe')); \
         var d = f.contentDocument; var b = d.createElement('base'); \
         b.href = 'https://other.test/'; d.head.appendChild(b); \
         log.push(d.baseURI === document.baseURI);",
    );
    assert_eq!(crate::frames::log(&mut engine), "true");
}

#[test]
fn mixed_content_blocks_blockable_subresources_and_autoupgrades_images() {
    #[derive(Default)]
    struct CountingWorkerHost {
        started: RefCell<usize>,
        refused: RefCell<usize>,
        started_shared: RefCell<usize>,
        refused_shared: RefCell<usize>,
    }
    struct CountingOwner(Rc<CountingWorkerHost>);
    impl dom_api::WorkerHost for CountingOwner {
        fn start_worker(&self, _: dom_api::WorkerStart) -> u64 {
            let mut n = self.0.started.borrow_mut();
            *n += 1;
            *n as u64
        }
        fn refuse_worker(&self) -> u64 {
            let mut n = self.0.refused.borrow_mut();
            *n += 1;
            100 + *n as u64
        }
        fn start_shared_worker(&self, _: dom_api::SharedWorkerStart) -> Option<u64> {
            let mut n = self.0.started_shared.borrow_mut();
            *n += 1;
            Some(*n as u64)
        }
        fn refuse_shared_worker(&self, _: dom_api::SharedWorkerStart) -> Option<u64> {
            let mut n = self.0.refused_shared.borrow_mut();
            *n += 1;
            Some(200 + *n as u64)
        }
        fn post_to_worker(&self, _: u64, _: dom::SerializedMessage) {}
        fn terminate_worker(&self, _: u64) {}
    }

    let (mut page, _told) = page("https://example.test/dir/page.html");
    let doc = document(&mut page);
    page.engine
        .dom_mut()
        .mutate(|cx| cx.set_document_prohibits_mixed_security_contexts(doc.get(cx.gc), true));
    let sink = crate::fetch::Sink::on(&mut page);
    let sources = Rc::new(RefCell::new(Vec::new()));
    let sockets = Rc::new(RefCell::new(Vec::new()));
    let workers = Rc::new(CountingWorkerHost::default());
    page.engine
        .set_worker_host(Box::new(CountingOwner(workers.clone())));
    {
        let sources = sources.clone();
        page.engine
            .dom_mut()
            .set_event_source_submitter(Box::new(move |command| {
                sources.borrow_mut().push(command);
            }));
        let sockets = sockets.clone();
        page.engine
            .dom_mut()
            .set_websocket_submitter(Box::new(move |command| {
                sockets.borrow_mut().push(command);
            }));
    }

    page.eval(
        "fetch('http://insecure.test/f').catch(() => {}); \
         fetch('https://other.test/ok').catch(() => {}); \
         var x = new XMLHttpRequest(); x.open('GET', 'http://insecure.test/x'); x.send(); \
         navigator.sendBeacon('http://insecure.test/b', 'data'); \
         var s = new XMLHttpRequest(); s.open('GET', 'http://insecure.test/sync', false); \
         try { s.send(); } catch (e) { log.push('sync:' + e.name); } \
         new EventSource('http://insecure.test/es'); \
         new WebSocket('ws://insecure.test/ws'); \
         new WebSocket('wss://insecure.test/ws'); \
         new Worker('http://insecure.test/w.js'); \
         new SharedWorker('http://insecure.test/sw.js'); \
         var sc = document.createElement('script'); sc.src = 'http://insecure.test/s.js'; document.head.appendChild(sc); \
         img('http://insecure.test/auto.png'); \
         var ci = new Image(); ci.crossOrigin = 'anonymous'; ci.onerror = () => log.push('cors-err'); ci.src = 'http://insecure.test/cors.png'; \
         var si = document.createElement('img'); si.srcset = 'http://insecure.test/srcset.png 1x'; si.onerror = () => log.push('srcset-err'); document.body.appendChild(si); \
         img('http://192.0.2.1/ip.png'); \
         0",
    );

    let _ = turn(&mut page);

    let recorded: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::Fetch(request, _) => format!("sent {}", request.url),
            crate::fetch::Sent::RefusedFetch(request) => format!("refused-fetch {}", request.url),
            crate::fetch::Sent::Refused(url) => format!("refused-sub {}", url),
            crate::fetch::Sent::Image(url, _, _) => format!("img {url}"),
            other => format!("other {other:?}"),
        })
        .collect();
    assert_eq!(
        recorded,
        [
            "refused-fetch http://insecure.test/f",
            "sent https://other.test/ok",
            "refused-fetch http://insecure.test/x",
            "refused-fetch http://insecure.test/b",
            "refused-sub http://insecure.test/s.js",
            "img https://insecure.test/auto.png",
            "img https://insecure.test/cors.png",
        ]
    );
    let es_cmds: Vec<_> = sources
        .take()
        .into_iter()
        .map(|cmd| match cmd {
            dom::EventSourceCommand::Refused { reason, .. } => reason,
            other => panic!("expected refused EventSource, got {other:?}"),
        })
        .collect();
    assert_eq!(es_cmds, [dom::RefusalReason::MixedContent]);
    let ws_cmds: Vec<_> = sockets
        .take()
        .into_iter()
        .map(|cmd| match cmd {
            dom::WebSocketCommand::Refused { .. } => "refused".to_owned(),
            dom::WebSocketCommand::Open { url, .. } => format!("open {url}"),
            other => panic!("unexpected ws cmd {other:?}"),
        })
        .collect();
    assert_eq!(ws_cmds, ["refused", "open wss://insecure.test/ws"]);
    assert_eq!(*workers.started.borrow(), 0);
    assert_eq!(*workers.refused.borrow(), 1);
    assert_eq!(*workers.started_shared.borrow(), 0);
    assert_eq!(*workers.refused_shared.borrow(), 1);

    // Mixed Content produces zero `securitypolicyviolation` events.
    let events = log(&mut page);
    assert!(
        !events.contains("enforce"),
        "unexpected CSP event: {events}"
    );
    assert!(events.contains("sync:NetworkError"), "{events}");
    assert!(!events.contains("cors-err"), "{events}");
    assert!(events.contains("srcset-err"), "{events}");
    assert!(events.contains("error http://192.0.2.1/ip.png"), "{events}");

    let notes = console(&mut page);
    assert!(
        notes
            .iter()
            .any(|(level, text)| *level == dom::ConsoleLevel::Warning
                && text.contains("http://insecure.test/auto.png")
                && text.contains("automatically upgraded")),
        "missing autoupgrade warning: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|(level, text)| *level == dom::ConsoleLevel::Warning
                && text.contains("http://insecure.test/cors.png")
                && text.contains("automatically upgraded")),
        "missing CORS image autoupgrade warning: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .filter(|(level, _)| *level == dom::ConsoleLevel::Error)
            .count()
            >= 10,
        "expected security errors for every blocked resource: {notes:?}"
    );

    // Dynamic `<meta http-equiv="Content-Security-Policy" content="block-all-mixed-content">`:
    // per Mixed Content Level 2 §4.1/§5 plain `<img>` still autoupgrades, while blocked
    // mixed content fires a `securitypolicyviolation` for `block-all-mixed-content`.
    page.eval(
        "meta('block-all-mixed-content'); \
         img('http://insecure.test/after-meta.png'); \
         fetch('http://insecure.test/after-meta-fetch').catch(() => {}); 0",
    );
    let _ = turn(&mut page);
    let after_sent: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::RefusedFetch(request) => format!("refused-fetch {}", request.url),
            crate::fetch::Sent::Image(url, _, _) => format!("img {url}"),
            other => format!("other {other:?}"),
        })
        .collect();
    assert_eq!(
        after_sent,
        [
            "refused-fetch http://insecure.test/after-meta-fetch",
            "img https://insecure.test/after-meta.png",
        ]
    );
    let after_events = log(&mut page);
    assert!(
        after_events.contains("block-all-mixed-content")
            && after_events.contains("http://insecure.test/after-meta-fetch"),
        "expected block-all-mixed-content violation event: {after_events}"
    );
    let after_notes = console(&mut page);
    assert_eq!(after_notes.len(), 2);
    assert!(
        after_notes
            .iter()
            .any(|(level, text)| *level == dom::ConsoleLevel::Warning
                && text.contains("http://insecure.test/after-meta.png"))
    );
    assert!(
        after_notes
            .iter()
            .any(|(level, text)| *level == dom::ConsoleLevel::Error
                && text.contains("http://insecure.test/after-meta-fetch"))
    );
}

#[test]
fn mixed_content_blocks_worker_import_scripts_fetch_and_dynamic_import() {
    use dom_api::{
        ClassicScript, EngineSettings, WorkerEngine, WorkerGlobalHost, WorkerGlobalParams,
    };

    #[derive(Default)]
    struct WorkerRec {
        refused_fetches: RefCell<Vec<(String, dom::RefusalReason)>>,
        refused_modules: RefCell<Vec<(String, dom::RefusalReason)>>,
        imported: RefCell<Vec<String>>,
    }
    struct RecHost(Rc<WorkerRec>);
    impl WorkerGlobalHost for RecHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn fetch_script(&self, url: &url::Url) -> dom_api::FetchedScript {
            self.0.imported.borrow_mut().push(url.to_string());
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {
            panic!("insecure fetch must not start");
        }
        fn refuse_fetch(&self, request: &dom::FetchRequest, reason: dom::RefusalReason) {
            self.0
                .refused_fetches
                .borrow_mut()
                .push((request.url.clone(), reason));
        }
        fn cancel_fetch(&self, _: u64) {}
        fn start_module_fetch(
            &self,
            _: &url::Url,
            _: dom::ModuleType,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            panic!("insecure dynamic import must not start");
        }
        fn refuse_module_fetch(&self, url: &url::Url, reason: dom::RefusalReason) -> u64 {
            let mut m = self.0.refused_modules.borrow_mut();
            m.push((url.to_string(), reason));
            100 + m.len() as u64
        }
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
    }

    let mut engine = dom_js::V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let rec = Rc::new(WorkerRec::default());
    let url = url::Url::parse("https://example.test/w.js").unwrap();
    engine.create_global(
        WorkerGlobalParams {
            url: url.clone(),
            origin: url.origin(),
            name: String::new(),
            time_origin: std::time::Instant::now(),
            user_agent: "Machopo/1".to_owned(),
            webdriver: false,
            module: false,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: Arc::default(),
        },
        Box::new(RecHost(rec.clone())),
    );
    engine.run_classic_script(&ClassicScript {
        source: "var res = []; \
                 try { importScripts('http://insecure.test/s.js'); res.push('ok'); } catch (e) { res.push(e.name); } \
                 fetch('http://insecure.test/data').catch(() => {}); \
                 import('http://insecure.test/m.js').catch(() => {}); \
                 testRunner.reportHarnessResults(res.join(','));",
        url: url.as_str(),
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    assert!(rec.imported.borrow().is_empty());
    assert_eq!(
        *rec.refused_fetches.borrow(),
        [(
            "http://insecure.test/data".to_owned(),
            dom::RefusalReason::MixedContent
        )]
    );
    assert_eq!(
        *rec.refused_modules.borrow(),
        [(
            "http://insecure.test/m.js".to_owned(),
            dom::RefusalReason::MixedContent
        )]
    );
    let notes = engine.take_console_notes();
    assert_eq!(notes.len(), 3);
    assert!(
        notes.iter().all(
            |n| n.source == dom::ConsoleSource::Security && n.level == dom::ConsoleLevel::Error
        )
    );
}

#[test]
fn upgrade_insecure_requests_upgrades_window_and_worker_apis_and_reports_pre_upgrade() {
    use dom_api::{
        ClassicScript, EngineSettings, WorkerEngine, WorkerGlobalHost, WorkerGlobalParams,
    };
    use site::csp::{Delivery, Disposition, Policy, SelfSource};
    use site::mixed_content::InsecureRequestPolicy;

    #[derive(Default)]
    struct RecordingWorkerHost {
        started: RefCell<Vec<String>>,
        started_shared: RefCell<Vec<String>>,
    }
    struct RecordingOwner(Rc<RecordingWorkerHost>);
    impl dom_api::WorkerHost for RecordingOwner {
        fn start_worker(&self, start: dom_api::WorkerStart) -> u64 {
            let mut s = self.0.started.borrow_mut();
            s.push(start.url.to_string());
            s.len() as u64
        }
        fn refuse_worker(&self) -> u64 {
            panic!("upgraded Worker must not be refused");
        }
        fn start_shared_worker(&self, start: dom_api::SharedWorkerStart) -> Option<u64> {
            let mut s = self.0.started_shared.borrow_mut();
            s.push(start.url.to_string());
            Some(s.len() as u64)
        }
        fn refuse_shared_worker(&self, _: dom_api::SharedWorkerStart) -> Option<u64> {
            panic!("upgraded SharedWorker must not be refused");
        }
        fn post_to_worker(&self, _: u64, _: dom::SerializedMessage) {}
        fn terminate_worker(&self, _: u64) {}
    }

    let (mut page, _told) = page("https://example.test/dir/page.html");
    let doc = document(&mut page);
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: Arc<[Policy]> = vec![
        Policy::parse(
            "upgrade-insecure-requests; default-src https: wss: http://localhost ws://localhost",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        ),
        Policy::parse(
            "default-src https: wss:",
            Disposition::Report,
            Delivery::Header,
            &own,
        ),
    ]
    .into();
    page.engine.dom_mut().mutate(|cx| {
        let d = doc.get(cx.gc);
        cx.set_document_content_security_policies(d, policies);
        cx.set_document_prohibits_mixed_security_contexts(d, true);
        cx.set_document_insecure_requests_policy(
            d,
            InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
        );
    });
    let sink = crate::fetch::Sink::on(&mut page);
    let sources = Rc::new(RefCell::new(Vec::new()));
    let sockets = Rc::new(RefCell::new(Vec::new()));
    let workers = Rc::new(RecordingWorkerHost::default());
    page.engine
        .set_worker_host(Box::new(RecordingOwner(workers.clone())));
    {
        let sources = sources.clone();
        page.engine
            .dom_mut()
            .set_event_source_submitter(Box::new(move |command| {
                sources.borrow_mut().push(command);
            }));
        let sockets = sockets.clone();
        page.engine
            .dom_mut()
            .set_websocket_submitter(Box::new(move |command| {
                sockets.borrow_mut().push(command);
            }));
    }

    page.exec(
        "fetch('http://remote.test/f').catch(() => {}); \
         var x = new XMLHttpRequest(); x.open('GET', 'http://remote.test/x'); x.send(); \
         navigator.sendBeacon('http://remote.test/b', 'data'); \
         var s = new XMLHttpRequest(); s.open('GET', 'http://remote.test/sync', false); \
         try { s.send(); } catch (e) {} \
         new EventSource('http://remote.test/es'); \
         new WebSocket('ws://remote.test/ws'); \
         new WebSocket('ws://localhost/local-ws'); \
         new Worker('http://example.test/w.js'); \
         new SharedWorker('http://example.test/sw.js'); \
         var sc = document.createElement('script'); sc.src = 'http://remote.test/s.js'; document.head.appendChild(sc);",
    );
    let _ = turn(&mut page);

    let recorded: Vec<String> = sink
        .take()
        .into_iter()
        .map(|sent| match sent {
            crate::fetch::Sent::Fetch(request, _) => {
                format!("fetch {} uir={}", request.url, request.upgrade_if_insecure)
            }
            crate::fetch::Sent::Sync(url) => format!("sync {url}"),
            crate::fetch::Sent::Script(request, origin) => {
                format!("script {} uir={}", request.url, origin.upgrade_if_insecure)
            }
            other => format!("other {other:?}"),
        })
        .collect();
    assert_eq!(
        recorded,
        [
            "fetch https://remote.test/f uir=true",
            "fetch https://remote.test/x uir=true",
            "fetch https://remote.test/b uir=true",
            "sync https://remote.test/sync",
            "script https://remote.test/s.js uir=true",
        ]
    );
    let es_cmds: Vec<_> = sources
        .take()
        .into_iter()
        .map(|cmd| match cmd {
            dom::EventSourceCommand::Connect {
                url,
                upgrade_if_insecure,
                ..
            } => (url, upgrade_if_insecure),
            other => panic!("expected EventSource Connect, got {other:?}"),
        })
        .collect();
    assert_eq!(es_cmds, [("https://remote.test/es".to_owned(), true)]);
    let ws_cmds: Vec<_> = sockets
        .take()
        .into_iter()
        .map(|cmd| match cmd {
            dom::WebSocketCommand::Open { url, .. } => url,
            other => panic!("expected WebSocket Open, got {other:?}"),
        })
        .collect();
    assert_eq!(
        ws_cmds,
        [
            "wss://remote.test/ws".to_owned(),
            "ws://localhost/local-ws".to_owned(),
        ]
    );
    assert_eq!(*workers.started.borrow(), ["https://example.test/w.js"]);
    assert_eq!(
        *workers.started_shared.borrow(),
        ["https://example.test/sw.js"]
    );

    // Report-Only CSP must fire with pre-upgrade URLs while Enforce blocks nothing.
    let events = log(&mut page);
    assert!(
        !events.contains("enforce"),
        "Enforce CSP must not block upgraded requests: {events}"
    );
    assert!(events.contains("http://remote.test/f"), "{events}");
    assert!(events.contains("http://remote.test/s.js"), "{events}");
    assert!(events.contains("ws://remote.test/ws"), "{events}");
    assert!(events.contains("http://example.test/w.js"), "{events}");

    // Worker global with `upgrade-insecure-requests` upgrades importScripts, fetch, and import(),
    // while skipping `http://localhost`.
    #[derive(Default)]
    struct WorkerUirRec {
        imported: RefCell<Vec<String>>,
        fetches: RefCell<Vec<(String, bool)>>,
        modules: RefCell<Vec<String>>,
    }
    struct WorkerUirHost(Rc<WorkerUirRec>);
    impl WorkerGlobalHost for WorkerUirHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn fetch_script(&self, url: &url::Url) -> dom_api::FetchedScript {
            self.0.imported.borrow_mut().push(url.to_string());
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, req: &dom::FetchRequest) {
            self.0
                .fetches
                .borrow_mut()
                .push((req.url.clone(), req.upgrade_if_insecure));
        }
        fn refuse_fetch(&self, req: &dom::FetchRequest, reason: dom::RefusalReason) {
            panic!("upgraded worker fetch {} refused: {reason:?}", req.url);
        }
        fn cancel_fetch(&self, _: u64) {}
        fn start_module_fetch(
            &self,
            url: &url::Url,
            _: dom::ModuleType,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            let mut m = self.0.modules.borrow_mut();
            m.push(url.to_string());
            m.len() as u64
        }
        fn refuse_module_fetch(&self, url: &url::Url, reason: dom::RefusalReason) -> u64 {
            panic!("upgraded worker import {url} refused: {reason:?}");
        }
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
    }

    let mut engine = dom_js::V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let rec = Rc::new(WorkerUirRec::default());
    let url = url::Url::parse("https://example.test/w.js").unwrap();
    let worker_policies: Arc<[Policy]> = vec![
        Policy::parse(
            "upgrade-insecure-requests; default-src https: http://localhost",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        ),
        Policy::parse(
            "default-src https:",
            Disposition::Report,
            Delivery::Header,
            &own,
        ),
    ]
    .into();
    engine.create_global(
        WorkerGlobalParams {
            url: url.clone(),
            origin: url.origin(),
            name: String::new(),
            time_origin: std::time::Instant::now(),
            user_agent: "Machopo/1".to_owned(),
            webdriver: false,
            module: false,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
            agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: worker_policies,
        },
        Box::new(WorkerUirHost(rec.clone())),
    );
    engine.run_classic_script(&ClassicScript {
        source: "try { importScripts('http://remote.test/imp.js'); } catch (e) {} \
                 fetch('http://remote.test/data').catch(() => {}); \
                 fetch('http://localhost/local').catch(() => {}); \
                 import('http://remote.test/mod.js').catch(() => {});",
        url: url.as_str(),
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    assert_eq!(*rec.imported.borrow(), ["https://remote.test/imp.js"]);
    assert_eq!(
        *rec.fetches.borrow(),
        [
            ("https://remote.test/data".to_owned(), true),
            ("http://localhost/local".to_owned(), true),
        ]
    );
    assert_eq!(*rec.modules.borrow(), ["https://remote.test/mod.js"]);
    let w_notes = engine.take_console_notes();
    assert!(
        w_notes
            .iter()
            .any(|n| n.text.contains("http://remote.test/imp.js") && n.text.contains("report-only")),
        "worker importScripts must report pre-upgrade URL: {w_notes:?}"
    );
    assert!(
        w_notes
            .iter()
            .any(|n| n.text.contains("http://remote.test/mod.js") && n.text.contains("report-only")),
        "worker dynamic import() must report pre-upgrade URL: {w_notes:?}"
    );
}
