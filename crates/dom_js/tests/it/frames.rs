//! Iframes from script: a child browsing context made as one is
//! connected (its realm, a window of an initial `about:blank`, whose `load`
//! fires at once), `contentDocument`, `contentWindow`, the window's
//! `parent`, `top`, `frames`, `length`, `frameElement`, `window[i]`; what
//! the host's client is told (`FrameClient`): a frame made, to navigate to
//! `src` or `srcdoc`, gone; the navigations booked on the frames
//! (`ScriptEngine::navigation`); and a frame's new document
//! (`ScriptEngine::create_window`), its iframe's content document.

use std::time::Instant;

use dom_api::{ChildNavigation, ClassicScript, EngineSettings, ScriptEngine};
use dom_js::V8Engine;

/// A window of a document at `https://example.test/a/` with
/// `<html><body>`; `log`.
pub(crate) fn engine() -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/a/",
            Instant::now(),
        )
        .expect("a window");
    run(
        &mut engine,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    engine
}

fn run_at(engine: &mut dom_js::V8Engine, frame: dom_api::FrameId, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url: "https://example.test/a/",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
}

pub(crate) fn run(engine: &mut crate::TestEngine, source: &str) {
    let top = engine.top_frame();
    run_at(engine, top, source);
}

fn log_at(engine: &mut dom_js::V8Engine, frame: dom_api::FrameId) -> String {
    run_at(
        engine,
        frame,
        "testRunner.reportHarnessResults(log.join(' / ')); log = [];",
    );
    engine.take_harness_results().expect("reported")
}

pub(crate) fn log(engine: &mut crate::TestEngine) -> String {
    let top = engine.top_frame();
    log_at(engine, top)
}

#[test]
fn an_iframe_connected_gets_a_browsing_context() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.createElement('iframe');
         log.push(String(f), String(f.contentWindow), String(f.contentDocument), frames.length);
         f.onload = () => log.push('load', f.contentDocument.readyState);
         document.body.appendChild(f);
         var w = f.contentWindow, d = f.contentDocument;
         log.push('appended', w !== window, w.parent === window, w.top === window, window.parent === window,
                  window.top === window, w.frameElement === f, String(window.frameElement), frames.length,
                  frames[0] === w, String(frames[1]), d === w.document, d.documentElement.outerHTML,
                  d.compatMode, String(w.document.defaultView === w),
                  Object.keys(window).filter((key) => /^\\d/.test(key)).join('|'), 0 in window, 1 in window);",
    );
    assert_eq!(
        log(&mut engine),
        "[object HTMLIFrameElement] / null / null / 0 / load / complete / appended / true / true / true / \
         true / true / true / null / 1 / true / undefined / true / <html><head></head><body></body></html> / \
         BackCompat / true / 0 / true / false"
    );
    let top = engine.top_frame();
    let [outer] = engine.child_frames(top)[..] else {
        panic!("one frame made");
    };
    assert_eq!(
        engine.frame_parent(outer).map(|(parent, _)| parent),
        Some(top)
    );
    // A child of the child, then the first removed: both gone.
    run(
        &mut engine,
        "var g = d.createElement('iframe'); d.body.appendChild(g);
         log.push(w.length, g.contentWindow.parent === w, g.contentWindow.top === window);",
    );
    let [inner] = engine.child_frames(outer)[..] else {
        panic!("one frame made in it");
    };
    run(
        &mut engine,
        "f.remove();
         log.push(String(f.contentWindow), String(f.contentDocument), frames.length, d.defaultView === w);",
    );
    assert_eq!(log(&mut engine), "1 / true / true / null / null / 0 / true");
    assert_eq!(engine.child_frames(top), [], "the outer one gone");
    assert!(
        engine
            .create_window(inner, "https://example.test/a/c.html", Instant::now())
            .is_none(),
        "gone with its parent"
    );
    // A custom element's `connectedCallback`, inserted with an iframe:
    // after the iframe's steps (HTML's post-connection steps come before
    // the reactions), its window there.
    run(
        &mut engine,
        "customElements.define('x-a', class extends HTMLElement {
             connectedCallback() { log.push(String(this.previousSibling.contentWindow === null)); }
         });
         var fragment = document.createDocumentFragment();
         fragment.append(document.createElement('iframe'), document.createElement('x-a'));
         document.body.append(fragment);",
    );
    assert_eq!(log(&mut engine), "false");
    // One removed before its steps ran (by the `load` of one inserted with
    // it): none.
    run(
        &mut engine,
        "var a = document.createElement('iframe'), b = document.createElement('iframe');
         a.onload = () => { log.push('a'); b.remove(); };
         b.onload = () => log.push('b');
         var fragment = document.createDocumentFragment();
         fragment.append(a, b);
         document.body.append(fragment);
         log.push(String(b.contentWindow));",
    );
    assert_eq!(log(&mut engine), "a / null");
}

#[test]
fn src_and_srcdoc_navigate_the_child() {
    let mut engine = engine();
    let watched = crate::navigations::Navigations::watch(&mut engine);
    run(
        &mut engine,
        "var f = document.createElement('iframe');
         f.src = 'b.html';
         f.onload = () => log.push('load');
         document.body.appendChild(f);
         log.push(f.contentDocument.URL, f.src);",
    );
    // No `load` yet: the host loads `b.html`.
    assert_eq!(
        log(&mut engine),
        "about:blank / https://example.test/a/b.html"
    );
    let told = watched.take(&mut engine);
    let [
        crate::navigations::Navigated {
            frame: navigated,
            navigation: crate::navigations::Navigation::Child(navigation),
            ..
        },
    ] = told.as_slice()
    else {
        panic!("{told:?}");
    };
    let [frame] = crate::child_frames(&mut engine)[..] else {
        panic!("one frame made");
    };
    let frame = &frame;
    assert_eq!(frame, navigated);
    assert_eq!(
        *navigation,
        ChildNavigation::Src("https://example.test/a/b.html".into())
    );
    let frame = *frame;
    // `srcdoc` wins over `src` (a `src` set with one does nothing); its
    // removal navigates to `src`; `src` to about:blank after the first, to
    // a new one.
    run(
        &mut engine,
        "f.srcdoc = '<p>hi'; f.src = 'c.html'; f.removeAttribute('srcdoc'); f.src = 'about:blank';",
    );
    let navigations: Vec<_> = watched
        .take(&mut engine)
        .into_iter()
        .map(|told| match told.navigation {
            crate::navigations::Navigation::Child(navigation) => navigation,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        navigations,
        [
            ChildNavigation::Srcdoc("<p>hi".into()),
            ChildNavigation::Src("https://example.test/a/c.html".into()),
            ChildNavigation::AboutBlank,
        ]
    );
    // The host's document for it: the iframe's content document now, its
    // window the same proxy (`WindowProxy`).
    run(&mut engine, "var before = f.contentWindow;");
    let document = engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(f.contentDocument.URL, f.contentWindow === before, f.contentWindow.parent === window,
                  f.contentDocument.readyState);",
    );
    assert_eq!(
        log(&mut engine),
        "https://example.test/a/b.html / true / true / loading"
    );
    engine.dom_mut().read(|cx| {
        let document = document.get(cx.gc);
        assert!(cx.frame_owner(document).is_some());
    });
    // A frame that went makes no window.
    run(&mut engine, "f.remove();");
    engine.take_frame_requests();
    assert!(
        engine
            .create_window(frame, "https://example.test/a/d.html", Instant::now())
            .is_none()
    );
}

/// A realm its frame left for a new document's runs no microtask of its
/// own: a promise's reaction that is a function of the document before
/// isn't run (V8's detached context has no microtask queue; Blink's
/// `LocalWindowProxy::DisposeContext` detaches it the same way). While
/// its frame showed it, it was.
#[test]
fn a_realm_its_frame_left_runs_no_microtasks() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    engine.take_frame_requests();
    let [frame] = crate::child_frames(&mut engine)[..] else {
        panic!("one frame made");
    };
    // Its initial document's window is the first's; the second has a new
    // realm.
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var later = f.contentWindow.eval(
             '(log, said) => { Promise.resolve().then(() => log.push(said)); }');
         later(log, 'shown');",
    );
    engine.perform_microtask_checkpoint();
    assert_eq!(log(&mut engine), "shown");
    engine
        .create_window(frame, "https://example.test/a/c.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "later(log, 'left');
         Promise.resolve().then(() => log.push('the page'));",
    );
    engine.perform_microtask_checkpoint();
    assert_eq!(log(&mut engine), "the page");
}

/// An iframe removed discards its document and those below it: their
/// windows' `parent` and `top` null, their iframes' `contentWindow` too,
/// and no frame made for an iframe put in one (not even the iframe
/// itself, put in its own child document). One in a shadow tree gets a
/// frame; one in a document with no window, none; one moved in its
/// document, a new one.
#[test]
fn a_removed_iframes_documents_are_discarded() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow, d = f.contentDocument;
         var g = d.body.appendChild(d.createElement('iframe'));
         var gw = g.contentWindow;
         document.body.removeChild(f);
         log.push(String(f.contentWindow), String(w.parent), String(w.top), String(g.contentWindow),
                  String(gw.parent), String(gw.top), w.length, String(w.frameElement));
         var late = d.body.appendChild(d.createElement('iframe'));
         log.push(String(late.contentWindow));",
    );
    assert_eq!(
        log(&mut engine),
        "null / null / null / null / null / null / 0 / null / null"
    );
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument;
         d.body.appendChild(f);
         log.push(String(f.contentWindow), d.body.firstChild === f, frames.length);
         var host = document.body.appendChild(document.createElement('div'));
         var s = host.attachShadow({mode: 'open'}).appendChild(document.createElement('iframe'));
         log.push(s.contentWindow.parent === window, frames.length);
         var other = document.implementation.createHTMLDocument('');
         log.push(String(other.body.appendChild(other.createElement('iframe')).contentWindow));
         var m = document.body.appendChild(document.createElement('iframe'));
         var before = m.contentWindow;
         document.body.insertBefore(m, document.body.firstChild);
         log.push(m.contentWindow !== before, String(before.parent), m.contentWindow.parent === window);",
    );
    assert_eq!(
        log(&mut engine),
        "null / true / 0 / true / 0 / null / true / null / true"
    );
}

/// A document its iframe navigated from (to another origin's: a new
/// window) is no longer fully active: its window's wake lock refuses a
/// request; the iframes in it are discarded.
#[test]
fn a_document_navigated_from_is_no_longer_fully_active() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var lock = f.contentWindow.navigator.wakeLock, d = f.contentDocument;
         var inner = d.body.appendChild(d.createElement('iframe'));
         log.push(inner.contentWindow !== null);
         f.src = 'https://other.test/';",
    );
    assert_eq!(log(&mut engine), "true");
    engine.take_frame_requests();
    let frame = crate::child_frames(&mut engine)[0];
    drop(
        engine
            .create_window(frame, "https://other.test/", Instant::now())
            .expect("its frame"),
    );
    run(
        &mut engine,
        "lock.request().then(() => log.push('granted'), e => log.push(e.name));
         log.push(String(inner.contentWindow));",
    );
    engine.perform_microtask_checkpoint();
    while engine.run_due_tasks() {}
    assert_eq!(log(&mut engine), "null / NotAllowedError");
}

/// What was sent of an iframe's policy is kept while it has a frame: it
/// goes with the iframe, with the document it is in as that one's frame
/// navigates, and with its local root.
#[test]
fn an_iframes_policy_sent_goes_with_its_frame() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument;
         d.body.appendChild(d.createElement('iframe'));
         d.body.appendChild(d.createElement('iframe')).allow = 'geolocation';
         var g = document.body.appendChild(document.createElement('iframe'));
         var h = document.body.appendChild(document.createElement('iframe'));
         f.src = 'https://other.test/';",
    );
    assert_eq!(engine.sent_frame_policies(), 5);
    engine.take_frame_requests();
    let frame = crate::child_frames(&mut engine)[0];
    drop(
        engine
            .create_window(frame, "https://other.test/", Instant::now())
            .expect("its frame"),
    );
    assert_eq!(engine.sent_frame_policies(), 3);
    run(&mut engine, "g.remove();");
    assert_eq!(engine.sent_frame_policies(), 2);
    let top = engine.top_frame();
    drop(engine.destroy_local_root(top));
    assert_eq!(engine.sent_frame_policies(), 0);
}

/// A window that goes leaves no promise of its own pending in the engine:
/// a `whenDefined` of a name never defined, as its frame navigates away,
/// its iframe is removed or its local root goes. A promise asked after of
/// its registry, still held, is kept, and stays.
#[test]
fn a_window_gone_leaves_no_pending_promise() {
    let mut engine = engine();
    let before = engine.pending_promises();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         f.contentWindow.customElements.whenDefined('x-never');
         var g = document.body.appendChild(document.createElement('iframe'));
         var held = g.contentWindow.customElements;
         held.whenDefined('x-never');
         f.src = 'https://other.test/';",
    );
    assert_eq!(engine.pending_promises(), before + 2);
    engine.take_frame_requests();
    let frame = crate::child_frames(&mut engine)[0];
    drop(
        engine
            .create_window(frame, "https://other.test/", Instant::now())
            .expect("its frame"),
    );
    let navigated_from = engine.pending_promises();
    run(&mut engine, "g.remove();");
    assert_eq!(
        (navigated_from, engine.pending_promises()),
        (before + 1, before),
        "navigated from, then removed"
    );
    run(
        &mut engine,
        "var log = [held.whenDefined('x-never') === held.whenDefined('x-never')];",
    );
    assert_eq!(log(&mut engine), "true");
    assert_eq!(engine.pending_promises(), before + 1);
    run(&mut engine, "customElements.whenDefined('x-never');");
    assert_eq!(engine.pending_promises(), before + 2);
    let top = engine.top_frame();
    drop(engine.destroy_local_root(top));
    assert_eq!(
        engine.pending_promises(),
        before + 1,
        "its local root gone, but for the one asked of a window gone"
    );
}

/// A document may have its origin from another (an `about:blank` from
/// its initiator, as its host commits it), as that one has it:
/// from another origin's, it is of that origin, in the DOM and in V8; from
/// an `about:srcdoc`, it is of the srcdoc's parent's, whatever comes of the
/// srcdoc after.
#[test]
fn a_document_has_its_origin_from_the_one_it_inherits() {
    let mut engine = engine();
    run(
        &mut engine,
        "var other = document.body.appendChild(document.createElement('iframe'));
         var srcdoc = document.body.appendChild(document.createElement('iframe'));
         var blank = document.body.appendChild(document.createElement('iframe'));
         var again = document.body.appendChild(document.createElement('iframe'));
         0",
    );
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    let [other, srcdoc, blank, again] = frames[..] else {
        panic!("{frames:?}");
    };
    let (_, owner) = engine.frame_parent(other).expect("the first is made");
    let owner = &owner;
    let other_document = engine
        .create_window(other, "https://other.test/", Instant::now())
        .expect("its frame");
    let srcdoc_document = engine
        .create_window(srcdoc, "about:srcdoc", Instant::now())
        .expect("its frame");
    let blank_document = engine
        .create_window_of_origin(blank, "about:blank", &other_document)
        .expect("its frame");
    let again_document = engine
        .create_window_of_origin(again, "about:blank", &srcdoc_document)
        .expect("its frame");
    // The srcdoc's frame goes elsewhere: what has its origin from it keeps
    // its parent's.
    engine.create_window(srcdoc, "https://third.test/", Instant::now());
    let origins = engine.dom_mut().read(|cx| {
        let top = cx.document_of(owner.get(cx.gc));
        let other = other_document.get(cx.gc);
        [
            dom_api::same_origin(cx, blank_document.get(cx.gc), top),
            dom_api::same_origin(cx, blank_document.get(cx.gc), other),
            dom_api::same_origin(cx, again_document.get(cx.gc), top),
        ]
    });
    assert_eq!(origins, [false, true, true]);
    run(
        &mut engine,
        "var error = f => { try { f(); return 'no error'; } catch (e) { return e.constructor.name; } };
         log.push(error(() => blank.contentWindow.document), error(() => again.contentWindow.document.URL));",
    );
    assert_eq!(log(&mut engine), "DOMException / no error");
}

/// A child's realm reaches its parent's as their documents' origins are
/// the same (an initial `about:blank` its parent's); one of another
/// origin gets a `SecurityError` (`cross_origin`).
#[test]
fn realms_reach_each_other_by_origin() {
    let mut engine = engine();
    run(
        &mut engine,
        "var same = document.body.appendChild(document.createElement('iframe'));
         var other = document.body.appendChild(document.createElement('iframe'));
         var srcdoc = document.body.appendChild(document.createElement('iframe'));
         log.push(same.contentWindow.document === same.contentDocument);",
    );
    assert_eq!(log(&mut engine), "true");
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    let [same, other, srcdoc] = frames[..] else {
        panic!("{frames:?}");
    };
    let (_, owner) = engine.frame_parent(same).expect("the first is made");
    let owner = &owner;
    let documents = [
        engine.create_window(same, "https://example.test/b.html", Instant::now()),
        engine.create_window(other, "https://other.test/", Instant::now()),
        engine.create_window(srcdoc, "about:srcdoc", Instant::now()),
    ]
    .map(|document| document.expect("its frame"));
    // Their documents' origins (`same_origin`): an `about:srcdoc`'s its
    // parent's.
    let origins = engine.dom_mut().read(|cx| {
        let top = cx.document_of(owner.get(cx.gc));
        documents
            .each_ref()
            .map(|document| dom_api::same_origin(cx, document.get(cx.gc), top))
    });
    assert_eq!(origins, [true, false, true]);
    run(
        &mut engine,
        "var error = f => { try { f(); return 'no error'; } catch (e) { return e.constructor.name; } };
         log.push(error(() => same.contentWindow.document.URL),
                  error(() => other.contentWindow.document), error(() => srcdoc.contentWindow.document.URL));",
    );
    assert_eq!(log(&mut engine), "no error / DOMException / no error");
    // A new top-level document: the frames of the one before gone.
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/c/",
            Instant::now(),
        )
        .expect("a window");
    assert!(
        engine
            .create_window(same, "https://example.test/d.html", Instant::now())
            .is_none()
    );
}

/// An iframe the parser inserts gets its browsing context as it is
/// inserted, before the parser goes on (not at the next call).
#[test]
fn the_parsers_iframe_gets_one_as_it_is_inserted() {
    let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
    let page = engine.create_page();
    let local = dom_api::new_frame_token();
    let top = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
    let document = engine
        .create_window(top, "https://example.test/a/", Instant::now())
        .expect("a window");
    let watched = crate::navigations::Navigations::watch_root(&mut engine, top);
    let mut parser = html::parser::Parser::<V8Engine>::new(engine.dom_mut(), &document);
    parser.push("<!DOCTYPE html><body><iframe id=f src=b.html></iframe><p>");
    let (_, back) = parser.resume(engine);
    // Into the same binding: it drops after `document`'s root.
    engine = parser.finish(back);
    let told = watched.take_root(&mut engine, top);
    assert!(
        matches!(
            told.as_slice(),
            [crate::navigations::Navigated {
                navigation: crate::navigations::Navigation::Child(ChildNavigation::Src(src)),
                ..
            }] if src == "https://example.test/a/b.html"
        ),
        "{told:?}"
    );
}

/// The parser moving an iframe and a custom element in one insertion (the
/// adoption agency's furthest block): the iframe's steps before the
/// element's `connectedCallback`, as a member's call does them.
#[test]
fn the_parsers_move_runs_the_iframes_steps_first() {
    let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
    let page = engine.create_page();
    let local = dom_api::new_frame_token();
    let top = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
    let document = engine
        .create_window(top, "https://example.test/a/", Instant::now())
        .expect("a window");
    run_at(
        &mut engine,
        top,
        "var log = [];
         customElements.define('x-a', class extends HTMLElement {
             connectedCallback() { log.push(String(this.previousSibling.contentWindow === null)); }
         });",
    );
    let mut parser = html::parser::Parser::<V8Engine>::new(engine.dom_mut(), &document);
    parser.push("<!DOCTYPE html><body><b><p><iframe></iframe><x-a></x-a></b>");
    let (_, back) = parser.resume(engine);
    // Into the same binding: it drops after `document`'s root.
    engine = parser.finish(back);
    run_at(&mut engine, top, "log.push(document.body.innerHTML);");
    assert_eq!(
        log_at(&mut engine, top),
        "false / false / false / <b></b><p><b><iframe></iframe><x-a></x-a></b></p>"
    );
}

/// The windows' timers run together by when they are due (a child's due
/// first runs first, in its realm), the host's wait the earliest of them;
/// a removed iframe's window's never run.
#[test]
fn the_frames_timers_run_by_when_they_are_due() {
    let mut engine = engine();
    assert!(engine.until_next_timer().is_none());
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         setTimeout(() => log.push('parent'), 30);
         w.setTimeout(function () { log.push('child ' + (this === w)); }, 0);
         g.contentWindow.setTimeout(() => log.push('removed'), 0);
         g.remove();",
    );
    assert_eq!(
        engine.until_next_timer(),
        Some(std::time::Duration::ZERO),
        "the child's"
    );
    std::thread::sleep(std::time::Duration::from_millis(40));
    assert!(engine.run_due_tasks());
    assert_eq!(log(&mut engine), "child true / parent");
    assert!(!engine.run_due_tasks());
    // Only a child's: its wait, and it doesn't run before.
    run(&mut engine, "w.setTimeout(() => log.push('later'), 10000);");
    assert!(
        engine
            .until_next_timer()
            .is_some_and(|wait| wait > std::time::Duration::from_secs(5))
    );
    assert!(!engine.run_due_tasks());
    // An interval due at once: the turn ends, its runs due by the window's
    // now as it began (the first five 0 ms apart, then 4 ms), however long
    // each takes (each 5 ms here; it stops itself after 50).
    run(
        &mut engine,
        "var ticks = 0;
         var tick = w.setInterval(() => {
             log.push('tick');
             const end = Date.now() + 5;
             while (Date.now() < end) {}
             if (++ticks == 50) w.clearInterval(tick);
         }, 0);",
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(engine.run_due_tasks());
    run(&mut engine, "w.clearInterval(tick);");
    let ticks = log(&mut engine);
    assert!(
        ticks.starts_with("tick") && ticks.split(" / ").count() < 10,
        "{ticks}"
    );
}

/// The rendering update's animation frame callbacks in tree order: the
/// parent's, then its iframes' as they are in its tree (not as they were
/// made); one asked for only by a child asks the host for a frame.
#[test]
fn animation_frames_run_in_tree_order() {
    let mut engine = engine();
    run(
        &mut engine,
        "var a = document.body.appendChild(document.createElement('iframe'));
         var b = document.body.insertBefore(document.createElement('iframe'), a);
         a.contentWindow.requestAnimationFrame(() => log.push('a'));",
    );
    assert!(engine.has_animation_frames(), "a child's");
    assert_eq!(engine.frames_in_tree_order().len(), 3);
    run(
        &mut engine,
        "b.contentWindow.requestAnimationFrame(() => log.push('b'));
         requestAnimationFrame(() => log.push('parent'));",
    );
    engine.run_animation_frames(Instant::now());
    assert_eq!(log(&mut engine), "parent / b / a");
    assert!(!engine.has_animation_frames());
}

/// The frame tree's walks for its iframes on this thread (debug builds).
fn walks() -> u64 {
    dom_api::frame_tree_walks_for_testing().expect("a debug build")
}

/// A rendering update finds its documents once: each of its steps goes
/// through them (in tree order) without walking the frame tree's
/// documents for their iframes again; after it, they are walked again.
#[test]
fn a_rendering_update_walks_the_frame_tree_once() {
    let mut engine = engine();
    run(
        &mut engine,
        "var a = document.body.appendChild(document.createElement('iframe'));
         var b = document.body.insertBefore(document.createElement('iframe'), a);
         a.contentWindow.requestAnimationFrame(() => log.push('a'));
         b.contentWindow.requestAnimationFrame(() => log.push('b'));",
    );
    let before = walks();
    engine.begin_rendering_update();
    let frames = engine.frames_in_tree_order();
    assert_eq!(frames.len(), 3);
    assert_eq!(engine.frames_in_tree_order(), frames);
    assert_eq!(engine.documents_in_tree_order().len(), 3);
    engine.run_animation_frames(Instant::now());
    engine.run_focus_fixup();
    assert_eq!(walks(), before + 1, "once for the whole update");
    assert_eq!(log(&mut engine), "b / a", "in tree order");
    engine.end_rendering_update();
    engine.frames_in_tree_order();
    assert_eq!(walks(), before + 2, "walked again after it");
}

/// What the host's loop asks at each turn (whether animations want a
/// frame) walks no frame tree, and still sees a child frame's.
#[test]
fn the_hosts_loop_walks_no_frame_tree() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let before = walks();
    assert!(!engine.animations_want_frames());
    run(
        &mut engine,
        "f.contentDocument.body.animate([{opacity: 0}, {opacity: 1}], 100000);",
    );
    assert!(engine.animations_want_frames(), "the child's animation");
    assert_eq!(walks(), before);
}

/// What the host asks after every task walks no frame tree: the engine's
/// frames (`ScriptEngine::frames`, in the order they were made), and the
/// DOM's task the host's scheduler runs through `dom_api`, which looks for
/// a parser's task among the frames' loaders.
#[test]
fn what_is_asked_after_every_task_walks_no_frame_tree() {
    let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
    let tokens = dom::TaskTokens::new();
    engine.dom_mut().set_task_waker(tokens.waker());
    let page = engine.create_page();
    let local = dom_api::new_frame_token();
    let top = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
    engine
        .create_window(top, "https://example.test/a/", Instant::now())
        .expect("a window");
    run_at(
        &mut engine,
        top,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         var f = document.body.appendChild(document.createElement('iframe'));
         setTimeout(() => log.push('timer'), 0);",
    );
    let before = walks();
    let frames = engine.local_root(top).expect("root").frames();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0], top, "the top-level frame first");
    let run = dom_api::document_loader::ParseRun {
        budget: &|_| std::time::Duration::from_millis(10),
        after_script: std::time::Duration::from_millis(10),
        slice: 1 << 14,
        input_waits: &|| false,
    };
    let mut lent: Box<dyn ScriptEngine> = engine;
    let mut ran = false;
    for number in tokens.take_due() {
        let (done, back) = dom_api::document_loader::run_dom_task(lent, number, &run);
        ran |= done;
        lent = back;
    }
    assert!(ran, "the timer's task");
    assert_eq!(walks(), before);
}

/// A frame that goes during a rendering update is left out of the rest of
/// it; one that comes is the next update's (HTML's `docs`, made as the
/// update begins).
#[test]
fn a_rendering_update_keeps_its_documents() {
    let mut engine = engine();
    run(
        &mut engine,
        "var a = document.body.appendChild(document.createElement('iframe'));
         var b = document.body.appendChild(document.createElement('iframe'));",
    );
    engine.begin_rendering_update();
    assert_eq!(engine.frames_in_tree_order().len(), 3);
    run(
        &mut engine,
        "a.remove();
         document.body.appendChild(document.createElement('iframe'));",
    );
    assert_eq!(
        engine.frames_in_tree_order().len(),
        2,
        "a's frame gone, the new one not yet"
    );
    assert_eq!(engine.documents_in_tree_order().len(), 2);
    engine.end_rendering_update();
    assert_eq!(engine.frames_in_tree_order().len(), 3, "the new one's");
}

/// The intersection observers' task of each window in tree order: a
/// child's observer is called back with its entries.
#[test]
fn a_childs_intersection_observers_are_called_back() {
    use dom_api::{ApiCx, ComputedIntersection};
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument;
         new f.contentWindow.IntersectionObserver(entries => log.push('child ' + entries.length))
             .observe(d.body);",
    );
    engine.take_frame_requests();
    let child = crate::child_frames(&mut engine)[0];
    let (_, owner) = engine.frame_parent(child).expect("the frame made");
    let queue = engine.dom_mut().mutate(|cx| {
        let document = cx.content_document(owner.get(cx.gc)).expect("its document");
        let child = cx.window_of(document).expect("the child's window");
        let body = cx.last_child(cx.first_child(document).unwrap()).unwrap();
        let rect = Some(gfx::RectF::new(0.0, 0.0, 10.0, 10.0));
        let computed: Vec<ComputedIntersection<'_>> = cx
            .window_intersection_observers(child)
            .into_iter()
            .map(|observer| ComputedIntersection {
                observer,
                target: body,
                target_rect: rect,
                intersection_rect: rect,
                root_bounds: None,
                is_visible: false,
            })
            .collect();
        dom_api::update_intersections(&ApiCx::new(cx), child, &computed, 1.0)
    });
    assert!(queue);
    // The task the DOM queued with the entries.
    while engine.run_due_tasks() {}
    assert_eq!(log(&mut engine), "child 1");
}

/// A child's element tasks (a text control's `select`) run with the
/// page's.
#[test]
fn a_childs_element_tasks_run() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument;
         var t = d.body.appendChild(d.createElement('input'));
         t.value = 'hello';
         t.addEventListener('select', () => log.push('select'));
         t.setSelectionRange(1, 2);",
    );
    assert!(engine.run_due_tasks());
    assert_eq!(log(&mut engine), "select");
    assert!(!engine.run_due_tasks());
}

/// An event handler attribute of a child frame's element is compiled in
/// that frame's realm (HTML's: the element's relevant global last in its
/// scope): its `document` and `window` are the child frame's.
#[test]
fn a_childs_event_handlers_are_in_its_realm() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument, w = f.contentWindow;
         w.marker = 'child';
         var b = d.body.appendChild(d.createElement('button'));
         b.setAttribute('onclick', 'parent.log.push(String(document === parent.d), String(window.marker))');
         b.click();",
    );
    assert_eq!(log(&mut engine), "true / child");
}

/// A child frame's initial `about:blank` that `document.open()` opened is
/// no initial `about:blank` any more: navigated to a document of its
/// origin, it gets a new window (what was put on the one before gone).
#[test]
fn an_opened_initial_about_blank_does_not_keep_its_window() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         w.marker = 'kept';
         f.contentDocument.open();
         f.contentDocument.write('<p>written</p>');
         f.contentDocument.close();",
    );
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    let [f] = frames[..] else {
        panic!("{frames:?}");
    };
    engine
        .create_window(f, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w === f.contentWindow, String(w.marker), w.document.URL);",
    );
    assert_eq!(
        log(&mut engine),
        "true / undefined / https://example.test/a/b.html"
    );
}

/// HTML's `WindowProxy`: a frame's window stays the same object as it
/// navigates, the window behind it the new document's (what was put on the
/// one before gone), its own `window` the same one; a child frame's
/// initial `about:blank` navigated to a document of its origin keeps its
/// window (what is on it, its listeners), one of another origin doesn't.
#[test]
fn a_frames_window_proxy_stays() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));
         var h = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow, wg = g.contentWindow, wh = h.contentWindow;
         var initial = f.contentDocument;
         w.marker = 'kept';
         wh.marker = 'kept';
         w.addEventListener('load', () => log.push('load on the window kept'));
         wg.marker = 'kept';",
    );
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    let [f, g, h] = frames[..] else {
        panic!("{frames:?}");
    };
    // The same origin: the initial `about:blank`'s window kept.
    engine
        .create_window(f, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w === f.contentWindow, w.marker, w.document === f.contentDocument, w.document.URL,
                  String(initial.defaultView));",
    );
    assert_eq!(
        log(&mut engine),
        "true / kept / true / https://example.test/a/b.html / null"
    );
    engine.document_ready(f, dom_api::DocumentReadiness::Loaded);
    assert_eq!(log(&mut engine), "load on the window kept");
    // Again: a new window behind the same proxy.
    engine
        .create_window(f, "https://example.test/a/c.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w === f.contentWindow, String(w.marker), w.document.URL, w === frames[0]);",
    );
    assert_eq!(
        log(&mut engine),
        "true / undefined / https://example.test/a/c.html / true"
    );
    engine.run_classic_script(
        f,
        &ClassicScript {
            source: "parent.log.push(window === parent.w, self === parent.f.contentWindow)",
            url: "https://example.test/a/c.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    assert_eq!(log(&mut engine), "true / true");
    // Another origin: a new window, the same proxy.
    engine
        .create_window(g, "https://other.test/", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(wg === g.contentWindow, wg === frames[1]);
         try { log.push(String(wg.marker)); } catch (e) { log.push(e.constructor.name); }",
    );
    assert_eq!(log(&mut engine), "true / true / DOMException");
    // `about:srcdoc`: its parent's origin, the window kept.
    engine
        .create_window(h, "about:srcdoc", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(wh === h.contentWindow, wh.marker, wh.document.URL);",
    );
    assert_eq!(log(&mut engine), "true / kept / about:srcdoc");
}

/// A child's initial window has the page's system focus, as a window the
/// host makes does: kept as it navigates to its origin, it gets the focus
/// events as the focused frame changes.
#[test]
fn a_childs_initial_window_has_the_page_focus() {
    let mut engine = engine();
    engine.set_page_focused(true);
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         w.addEventListener('focus', () => log.push('focus'));
         w.addEventListener('blur', () => log.push('blur'));",
    );
    engine.take_frame_requests();
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w === f.contentWindow); w.focus(); focus();",
    );
    assert_eq!(log(&mut engine), "true / focus / blur");
}

/// The page's system focus taken and lost: the window hears once each
/// time it changes, not when it is told what it already is.
#[test]
fn the_pages_focus_is_told_when_it_changes() {
    let mut engine = engine();
    engine.set_page_focused(false);
    run(
        &mut engine,
        "addEventListener('focus', () => log.push('focus'));
         addEventListener('blur', () => log.push('blur'));",
    );
    assert_eq!(log(&mut engine), "");
    engine.set_page_focused(true);
    assert_eq!(log(&mut engine), "focus");
    engine.set_page_focused(true);
    assert_eq!(log(&mut engine), "");
    engine.set_page_focused(false);
    assert_eq!(log(&mut engine), "blur");
    engine.set_page_focused(false);
    assert_eq!(log(&mut engine), "");
}

/// The page hidden and shown (the browser's `WasHidden`, `WasShown`):
/// every document of the frame tree takes the state, then
/// `visibilitychange` fires at each in tree order (nothing if it was
/// already so); a window made after takes it too.
#[test]
fn the_pages_visibility_reaches_every_frame() {
    let mut engine = engine();
    run(
        &mut engine,
        "log.push([document.hidden, document.visibilityState].join());",
    );
    assert_eq!(log(&mut engine), "false,visible", "a new page is visible");
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         document.addEventListener('visibilitychange', e => log.push('top ' + document.visibilityState + ' ' + e.bubbles));
         w.document.addEventListener('visibilitychange', () => log.push('child ' + w.document.hidden));",
    );
    engine.take_frame_requests();
    engine.set_page_visible(false);
    assert_eq!(log(&mut engine), "top hidden true / child true");
    engine.set_page_visible(false);
    assert_eq!(log(&mut engine), "");
    run(
        &mut engine,
        "var g = document.body.appendChild(document.createElement('iframe'));
         log.push(g.contentDocument.visibilityState);",
    );
    assert_eq!(log(&mut engine), "hidden");
    engine.set_page_visible(true);
    assert_eq!(log(&mut engine), "top visible true / child false");
}

/// A traversal's filter of a realm that can no longer run script (its
/// iframe's, removed) isn't called: an error.
#[test]
fn a_filter_of_a_removed_frames_realm_isnt_called() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         f.contentWindow.eval('var called = false; var it = document.createNodeIterator(document, -1, () => { called = true; return 1 })');
         var w = f.contentWindow, it = w.it;
         log.push(it.nextNode() === f.contentDocument, w.called);
         w.called = false; f.remove();
         try { it.nextNode(); log.push('no error') } catch (e) { log.push(e.name) }
         log.push(w.called);",
    );
    assert_eq!(log(&mut engine), "true / true / TypeError / false");
}

/// A node's new wrapper is made in its document's realm, wherever script
/// reaches it first (HTML's relevant realm, as Chrome's):
/// a child document, its nodes a walker of the parent's finds or a filter of
/// the parent's is given, a collection, an element's style, attributes,
/// class list and dataset; the parent's own
/// nodes, and a document no frame shows, in the current realm.
#[test]
fn new_wrappers_are_made_in_their_documents_realm() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow, d = f.contentDocument;
         d.body.appendChild(d.createElement('p'));
         var walker = document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT);
         walker.nextNode();
         var filtered;
         document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT, { acceptNode(node) { filtered = node; return 1; } }).nextNode();
         var child = (node, name) => Object.getOwnPropertyDescriptor(Node.prototype, name).get.call(node);
         var p = child(child(child(d, 'firstChild'), 'lastChild'), 'lastChild');
         log.push(d instanceof w.Document, !(d instanceof Document), walker.currentNode instanceof w.Node,
                  !(walker.currentNode instanceof Node), filtered instanceof w.Element,
                  p instanceof w.HTMLParagraphElement,
                  Document.prototype.getElementsByTagName.call(d, 'p') instanceof w.HTMLCollection,
                  Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'style').get.call(p) instanceof w.CSSStyleProperties,
                  Object.getOwnPropertyDescriptor(Element.prototype, 'attributes').get.call(p) instanceof w.NamedNodeMap,
                  Object.getOwnPropertyDescriptor(Element.prototype, 'classList').get.call(p) instanceof w.DOMTokenList,
                  Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'dataset').get.call(p) instanceof w.DOMStringMap,
                  document.body.firstChild instanceof Node,
                  document.implementation.createHTMLDocument('').body instanceof HTMLBodyElement);",
    );
    assert_eq!(
        log(&mut engine),
        "true / true / true / true / true / true / true / true / true / true / true / true / true"
    );
}

/// An iframe whose `src` its parent sets, the host taking the navigation:
/// the document it shows is aborted (one still loading is complete, and
/// `open()` does nothing to it), and the `javascript:` URL it was to run
/// never runs, though it had loaded. Not for a scheme no document is
/// loaded for.
#[test]
fn an_iframe_navigated_by_its_src_has_its_document_aborted() {
    let mut engine = engine();
    let _client = crate::navigations::Navigations::numbering(&mut engine);
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         f.contentWindow.location.href = 'javascript:parent.ran = true';
         f.src = 'b.html';",
    );
    engine.run_all_due_tasks();
    run(&mut engine, "log.push(String(window.ran));");
    assert_eq!(log(&mut engine), "undefined");
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var d = f.contentDocument;
         d.addEventListener('readystatechange', () => log.push(d.readyState));
         f.src = 'mailto:someone@example.test'; log.push(d.readyState);
         f.src = 'c.html';
         d.open(); d.write('<p>written</p>'); log.push(d.childNodes.length);",
    );
    assert_eq!(log(&mut engine), "loading / interactive / complete / 0");
}

/// A document unloading as its frame navigates on, whose listener removes
/// the frame: it isn't unloaded a second time for the removal, and, its
/// window gone with the frame, gets no `unload` after its `pagehide`
/// (Blink's `Document::DispatchUnloadEvents` returns with no window).
#[test]
fn a_frame_removed_as_its_document_unloads_is_unloaded_once() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    engine.take_frame_requests();
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var w = f.contentWindow;
         w.addEventListener('pagehide', () => { log.push('pagehide'); f.remove(); });
         w.addEventListener('unload', () => log.push('unload'));",
    );
    engine.unload_document(frame);
    assert_eq!(log(&mut engine), "pagehide");
}

/// A frame that navigates on: its document before is unloaded first
/// (`pagehide`, then `unload`, its own frames' after; an initial
/// `about:blank` isn't), and what its realm's script finds by name stays
/// that document's, though its window proxy is the next realm's.
#[test]
fn a_navigated_frames_realm_and_unload() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    engine.take_frame_requests();
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    assert!(
        engine.unload_document(frame).is_none(),
        "the initial about:blank"
    );
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var w = f.contentWindow, d = f.contentDocument;
         var body = d.appendChild(d.createElement('html')).appendChild(d.createElement('body'));
         body.appendChild(d.createElement('div')).id = 'abc';
         var g = body.appendChild(d.createElement('iframe'));
         var find = new w.Function('return abc');
         w.addEventListener('pagehide', () => log.push('pagehide'));
         w.addEventListener('unload', (e) => log.push(e.type, e.isTrusted, e.cancelable));
         g.contentWindow.addEventListener('unload', () => log.push('inner unload'));
         body.appendChild(d.createElement('img')).src = 'x.png';",
    );
    engine.take_frame_requests();
    // Its image is let go with it.
    let url = "https://example.test/a/x.png";
    engine.perform_microtask_checkpoint();
    let fetches = engine.dom_mut().take_image_fetches();
    let frame_doc_id = fetches
        .iter()
        .find(|fetch| fetch.key.url == url)
        .map(|fetch| fetch.document)
        .unwrap_or_else(|| panic!("{fetches:?}"));
    let frame_doc = engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(frame_doc_id).expect("frame document");
        let image = dom::Image::Raster(gfx::ImageData::new(vec![0; 4]), gfx::Size::new(1, 1));
        cx.image_fetched(url, Some(image), true);
        assert!(cx.cached_image_for(doc, url, None).is_some());
        cx.root(doc)
    });
    let (start, end) = engine.unload_document(frame).expect("a document before");
    assert!(engine.dom_mut().read(|cx| {
        cx.cached_image_for(frame_doc.get(cx.gc), url, None)
            .is_none()
    }));
    assert!(start <= end);
    assert_eq!(
        log(&mut engine),
        "pagehide / unload / true / false",
        "the inner frame's initial document isn't unloaded"
    );
    engine
        .create_window(frame, "https://example.test/a/c.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var e = f.contentDocument; e.appendChild(e.createElement('span')).id = 'abc';
         log.push(find().localName, f.contentWindow.abc.localName, f.contentWindow === w);",
    );
    assert_eq!(log(&mut engine), "div / span / true");
}

/// A removed iframe's document is discarded: the images it used leave the
/// list of available images with it.
#[test]
fn a_removed_frames_images_go() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    engine.take_frame_requests();
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    engine
        .create_window(frame, "https://example.test/a/b.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "var d = f.contentDocument;
         d.appendChild(d.createElement('html')).appendChild(d.createElement('body'))
           .appendChild(d.createElement('img')).src = 'x.png';",
    );
    engine.perform_microtask_checkpoint();
    let url = "https://example.test/a/x.png";
    let fetches = engine.dom_mut().take_image_fetches();
    let frame_doc_id = fetches
        .iter()
        .find(|fetch| fetch.key.url == url)
        .map(|fetch| fetch.document)
        .unwrap_or_else(|| panic!("{fetches:?}"));
    let frame_doc = engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(frame_doc_id).expect("frame document");
        let image = dom::Image::Raster(gfx::ImageData::new(vec![0; 4]), gfx::Size::new(1, 1));
        cx.image_fetched(url, Some(image), true);
        cx.root(doc)
    });
    assert!(engine.dom_mut().read(|cx| {
        cx.cached_image_for(frame_doc.get(cx.gc), url, None)
            .is_some()
    }));
    run(&mut engine, "f.remove();");
    assert!(engine.dom_mut().read(|cx| {
        cx.cached_image_for(frame_doc.get(cx.gc), url, None)
            .is_none()
    }));
}

/// No listener of a target whose relevant global's document isn't fully
/// active is called (its iframe removed): a node of it, its window, an
/// `EventTarget` its script made, even one removed in a listener; the
/// dispatch goes on all the same. A document of no window made by a fully
/// active one's script is.
#[test]
fn listeners_of_a_removed_frames_targets_arent_called() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow, d = f.contentDocument;
         var made = new w.EventTarget(), node = d.createElement('p'), other = document.createElement('p');
         var inert = d.implementation.createHTMLDocument('').body;
         var heard = [];
         for (const [name, target] of [['made', made], ['node', node], ['window', w], ['inert', inert]])
           target.addEventListener('x', () => heard.push(name));
         other.addEventListener('x', () => { heard.push('other'); f.remove(); });
         made.dispatchEvent(new Event('x')); other.dispatchEvent(new Event('x'));
         var e = new Event('x', { cancelable: true });
         made.addEventListener('x', (x) => x.preventDefault());
         log.push(heard.join(), made.dispatchEvent(e), e.target === made, e.eventPhase);
         heard = [];
         for (const target of [made, node, w, inert]) target.dispatchEvent(new Event('x'));
         log.push(heard.join() || 'none');
         var mine = document.implementation.createHTMLDocument('').body;
         mine.addEventListener('x', () => log.push('mine')); mine.dispatchEvent(new Event('x'));
         var inner = document.createElement('p'), outer = document.body.appendChild(document.createElement('div'));
         var g = outer.appendChild(document.createElement('iframe')), gd = g.contentDocument;
         var target = gd.body.appendChild(gd.createElement('span'));
         target.addEventListener('x', () => { heard.push('first'); g.remove(); });
         target.addEventListener('x', () => heard.push('second'));
         heard = []; target.dispatchEvent(new Event('x')); log.push(heard.join());",
    );
    assert_eq!(
        log(&mut engine),
        "made,other / true / true / 0 / none / mine / first"
    );
}

/// The global's `document` and `window` are read from the global's cached
/// accessors (V8's, Blink's `[CachedAccessor]`): a loop's reads call no
/// getter, the getter called itself still runs; and they are the window's
/// own, the document a new one once the window's initial `about:blank` is
/// replaced by a document of its origin (the window reused), in code V8
/// optimized for the one before too.
#[test]
fn the_globals_document_is_cached_and_follows_the_window() {
    let mut engine = engine();
    let gets = dom_api::window_document_gets_for_testing().expect("a debug build");
    run(
        &mut engine,
        "var d; for (let i = 0; i < 1000; i++) d = document;
         log.push(d === document, window === self, window.window === window);",
    );
    assert_eq!(dom_api::window_document_gets_for_testing().unwrap(), gets);
    run(
        &mut engine,
        "var get = Object.getOwnPropertyDescriptor(window, 'document').get;
         log.push(get.call(window) === document, get.prototype === undefined);
         try { new get(); } catch (e) { log.push(e instanceof TypeError); }",
    );
    assert_eq!(
        dom_api::window_document_gets_for_testing().unwrap() - gets,
        1
    );
    assert_eq!(log(&mut engine), "true / true / true / true / true / true");
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow, before = w.document;
         var read = new w.Function('let d; for (let i = 0; i < 20000; i++) d = document; return d');
         var mine = new w.Function('return window');
         for (let i = 0; i < 5; i++) read();
         log.push(read() === before, mine() === w);",
    );
    engine.take_frame_requests();
    let frame = *crate::child_frames(&mut engine).first().expect("made");
    engine
        .create_window(frame, "https://example.test/a/next.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w === f.contentWindow, w.document !== before, w.document === f.contentDocument,
                  read() === w.document, w.document.URL, mine() === w);",
    );
    assert_eq!(
        log(&mut engine),
        "true / true / true / true / true / true / https://example.test/a/next.html / true"
    );
}

/// A blob's read is a task of the blob's relevant realm's window (File
/// API's "read the blob"), not of the realm whose `text` was called: one
/// of a removed iframe's blob never settles, though the top window's
/// method read it; the top window's blob read with the iframe's method
/// settles.
#[test]
fn a_blob_read_is_a_task_of_the_blobs_realm() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         var theirs = new w.Blob(['theirs']), ours = new Blob(['ours']);
         var read = w.Blob.prototype.text;
         Blob.prototype.text.call(theirs).then(text => log.push(text));
         read.call(ours).then(text => log.push(text));
         document.body.removeChild(f);",
    );
    engine.perform_microtask_checkpoint();
    engine.run_due_tasks();
    engine.perform_microtask_checkpoint();
    assert_eq!(log(&mut engine), "ours");
}

/// What a cross-origin property's getter gives of another realm's window
/// is that realm's, whichever realm reads it first (another window's
/// `location`, read from this one).
#[test]
fn a_cross_origin_getter_gives_what_is_its_receivers_realms() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe')); var w = f.contentWindow;
         var theirs = w.location;
         log.push(theirs instanceof w.Location, theirs instanceof Location,
                  Object.getPrototypeOf(theirs) === w.Location.prototype, theirs === w.location,
                  location instanceof Location);",
    );
    assert_eq!(log(&mut engine), "true / false / true / true / true");
}

/// A name told by its string's identity is the isolate's: a literal of
/// another realm's script is the same string, and the element still its
/// document's realm's. In a document that isn't an HTML one the name makes
/// what its text does: an element of no namespace, or the XHTML one's.
#[test]
fn a_name_told_by_identity_makes_its_documents_element() {
    let mut engine = engine();
    let told = || dom_js::names_by_identity_for_testing().expect("a debug build");
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe')); var w = f.contentWindow, d = f.contentDocument;
         var xml = document.implementation.createDocument(null, 'root');
         var xhtml = document.implementation.createDocument('http://www.w3.org/1999/xhtml', 'html');
         var describe = e => [e.localName, e.tagName, e.namespaceURI || '', Object.getPrototypeOf(e).constructor.name].join(' ');
         var before = [xml.createElement('section'), xhtml.createElement('section')].map(describe).join();
         w.eval(`var theirs = () => document.createElement('section'); var ours = d => d.createElement('section');`);
         document.createElement('section');",
    );
    let before = told();
    run(
        &mut engine,
        "var made = [document.createElement('section'), w.theirs(), w.ours(document), d.createElement('section')];
         log.push(made.map(n => n instanceof w.HTMLElement ? 'theirs' : n instanceof HTMLElement ? 'ours' : 'neither').join(),
                  made.map(n => n.localName).join());",
    );
    assert_eq!(told() - before, 4);
    run(
        &mut engine,
        "log.push(before, [xml.createElement('section'), xhtml.createElement('section')].map(describe).join() === before);",
    );
    assert_eq!(told() - before, 6, "told, and made by its text");
    assert_eq!(
        log(&mut engine),
        "ours,theirs,ours,theirs / section,section,section,section / \
         section section  Element,section section http://www.w3.org/1999/xhtml HTMLElement / true"
    );
}

/// A node made by a method of one realm called on another's document has
/// its wrapper of the document's realm, whichever realm's function made
/// it, the first of its interface or a later one (the wrapper is a copy
/// of that realm's boilerplate).
#[test]
fn a_new_nodes_wrapper_is_of_its_documents_realm() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe')); var w = f.contentWindow, d = f.contentDocument;
         var made = [
           // Their method, their document; ours on theirs; theirs on ours.
           d.createElement('p'), document.createElement.call(d, 'p'), d.createElement.call(document, 'p'),
           // Again, each realm's boilerplate there by now, and in turn.
           document.createElement.call(d, 'p'), document.createElement('p'), d.createElement('p'),
           d.createElement.call(document, 'p'), document.createElement.call(d, 'p'),
           document.createTextNode.call(d, 't'), d.createTextNode.call(document, 't'),
         ];
         log.push(made.map(n => n instanceof w.Node ? 'theirs' : n instanceof Node ? 'ours' : 'neither').join(),
                  made.map(n => n.ownerDocument === d ? 'theirs' : 'ours').join(),
                  Object.getPrototypeOf(made[1]) === w.HTMLParagraphElement.prototype,
                  Object.getPrototypeOf(made[2]) === HTMLParagraphElement.prototype);",
    );
    assert_eq!(
        log(&mut engine),
        "theirs,theirs,ours,theirs,ours,theirs,ours,theirs,theirs,ours / \
         theirs,theirs,ours,theirs,ours,theirs,ours,theirs,theirs,ours / true / true"
    );
}

/// The engine's child frames not among `before`, each with its token, as
/// they were made (parents first).
pub(crate) fn created(
    engine: &mut crate::TestEngine,
    before: &[dom_api::FrameId],
) -> Vec<(dom_api::FrameId, dom_api::LocalFrameToken)> {
    crate::child_frames(engine)
        .into_iter()
        .filter(|frame| !before.contains(frame))
        .map(|frame| {
            (
                frame,
                engine.frame_token(frame).expect("a child frame's token"),
            )
        })
        .collect()
}

/// Each child frame has a token of its own, the browser's name for it; a
/// frame goes with the frames in it, its iframe removed, or the document it
/// was in navigated from (a child frame's, or the top-level frame's): the
/// engine has none of them after (`ScriptEngine::frame_parent`,
/// `frame_of_token`), and says its frames changed, for the host to follow
/// (`take_frames_changed`).
#[test]
fn a_frame_goes_with_its_token() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));
         f.contentDocument.body.appendChild(f.contentDocument.createElement('iframe'));",
    );
    assert!(engine.take_frames_changed(), "frames made");
    assert!(!engine.take_frames_changed(), "told once");
    let made = created(&mut engine, &[]);
    let top = engine.top_frame();
    let [(f, f_token), (g, g_token), (inner_frame, inner)] = made[..] else {
        panic!("{made:?}");
    };
    assert!(
        f_token != g_token && f_token != inner && g_token != inner,
        "{made:?}"
    );
    // The engine's frames, the one list of them the host asks.
    assert_eq!(engine.frame_token(g), Some(g_token));
    assert_eq!(engine.frame_of_token(inner), Some(inner_frame));
    assert_eq!(
        engine.frame_parent(inner_frame).map(|(parent, _)| parent),
        Some(f)
    );
    assert_eq!(engine.frame_parent(top).map(|(parent, _)| parent), None);
    assert_eq!(engine.child_frames(top), [f, g]);
    // Removed with the one in it.
    run(&mut engine, "f.remove();");
    assert!(engine.take_frames_changed(), "frames gone");
    assert_eq!(engine.frame_parent(f).map(|(parent, _)| parent), None);
    assert_eq!(
        engine.frame_parent(inner_frame).map(|(parent, _)| parent),
        None
    );
    assert_eq!(engine.frame_of_token(f_token), None);
    assert_eq!(engine.child_frames(top), [g]);
    // A child frame navigated: the frames of its document go, it stays;
    // the one in its child with that child.
    run(
        &mut engine,
        "var gi = g.contentDocument.body.appendChild(g.contentDocument.createElement('iframe'));
         gi.contentDocument.body.appendChild(gi.contentDocument.createElement('iframe'));",
    );
    let [(_, in_g_token), (in_in_g, _)] = created(&mut engine, &[g])[..] else {
        panic!("two frames made");
    };
    engine.take_frames_changed();
    engine
        .create_window(g, "https://other.test/", Instant::now())
        .expect("its frame");
    assert!(engine.take_frames_changed(), "frames gone");
    assert_eq!(engine.child_frames(g), []);
    assert_eq!(engine.frame_of_token(in_g_token), None);
    assert_eq!(engine.frame_parent(in_in_g).map(|(parent, _)| parent), None);
    assert_eq!(engine.frame_parent(g).map(|(parent, _)| parent), Some(top));
    // The top-level frame navigated: its frames go.
    run(
        &mut engine,
        "document.body.appendChild(document.createElement('iframe'));",
    );
    let [(_, h_token)] = created(&mut engine, &[g])[..] else {
        panic!("one frame made");
    };
    engine.take_frames_changed();
    engine
        .create_window(engine.top_frame(), "https://example.test/b", Instant::now())
        .expect("a window");
    assert!(engine.take_frames_changed(), "frames gone");
    assert_eq!(engine.child_frames(top), []);
    assert_eq!(
        (
            engine.frame_of_token(g_token),
            engine.frame_of_token(h_token)
        ),
        (None, None)
    );
}

/// An iframe's `sandbox` flags go to the host's client as its frame is
/// made (its own, not its parent's) and as the attribute changes; its
/// initial `about:blank` is sandboxed by them with its parent's: without
/// `allow-same-origin` its origin is an opaque one its parent can't reach,
/// with it its parent's. `sandbox` is a `DOMTokenList` of the tokens the
/// attribute takes.
#[test]
fn an_iframes_sandbox_goes_to_its_frame() {
    let mut engine = engine();
    let main = engine.main_token();
    let client = Client::default();
    engine.set_frame_client(Box::new(client.clone()));
    let told = || std::mem::take(&mut *client.0.borrow_mut());
    run(
        &mut engine,
        "var f = document.createElement('iframe'); f.sandbox = 'allow-scripts';
         document.body.appendChild(f);
         var g = document.createElement('iframe'); g.setAttribute('sandbox', 'ALLOW-SAME-ORIGIN');
         document.body.appendChild(g);
         var h = document.body.appendChild(document.createElement('iframe'));
         log.push(f.contentDocument === null, String(g.contentDocument === null),
           String(h.contentDocument === null), f.sandbox.value, f.sandbox.supports('allow-popups'),
           f.sandbox.supports('allow-plugins'));
         try { f.contentWindow.document; log.push('reached'); } catch (e) { log.push(e.name); }",
    );
    assert_eq!(
        log(&mut engine),
        "true / false / false / allow-scripts / true / false / SecurityError"
    );
    let made = created(&mut engine, &[]);
    let [(_, f), (_, g), (_, h)] = made[..] else {
        panic!("{made:?}");
    };
    let flags = |value: &str| protocol::sandbox::parse(value).flags.bits();
    assert_eq!(
        told(),
        [
            format!(
                "created {f} in {main} \"\" true sandboxed {:#x}",
                flags("allow-scripts")
            ),
            format!(
                "created {g} in {main} \"\" true sandboxed {:#x}",
                flags("allow-same-origin")
            ),
            format!("created {h} in {main} \"\" true"),
        ]
    );
    // Changed, then gone: none without it.
    run(
        &mut engine,
        "f.sandbox.add('allow-forms'); f.removeAttribute('sandbox');",
    );
    assert_eq!(
        told(),
        [
            format!("sandbox of {f} {:#x}", flags("allow-scripts allow-forms")),
            format!("sandbox of {f} 0x0"),
        ]
    );
}

/// In a frame sandboxed without `allow-scripts`, scripting is disabled:
/// an event handler content attribute is null, never run (its parent may
/// set one, and dispatch the event), `<noscript>`'s markup is elements, a
/// script inserted doesn't run; in a frame not sandboxed, each does.
#[test]
fn scripting_is_disabled_in_a_frame_sandboxed_so() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.createElement('iframe'); f.sandbox = 'allow-same-origin';
         document.body.appendChild(f);
         var body = f.contentDocument.body;
         body.setAttribute('onclick', 'parent.ran = true');
         body.dispatchEvent(new Event('click'));
         body.innerHTML = '<noscript><p>shown</p></noscript>';
         var script = f.contentDocument.createElement('script');
         script.textContent = 'parent.scriptRan = true';
         body.appendChild(script);
         var g = document.body.appendChild(document.createElement('iframe'));
         var other = g.contentDocument.body;
         other.setAttribute('onclick', 'parent.alsoRan = true');
         other.dispatchEvent(new Event('click'));
         other.innerHTML = '<noscript><p>shown</p></noscript>';
         var otherScript = g.contentDocument.createElement('script');
         otherScript.textContent = 'parent.otherScriptRan = true';
         other.appendChild(otherScript);
         log.push(String(window.ran), String(body.onclick), body.querySelectorAll('p').length,
           String(window.scriptRan), String(window.alsoRan), other.querySelectorAll('p').length,
           String(window.otherScriptRan));",
    );
    assert_eq!(
        log(&mut engine),
        "undefined / null / 1 / undefined / true / 0 / true"
    );
}

/// A frame made sandboxed to an opaque origin keeps its initial
/// `about:blank`'s window for no document, its sandbox lifted for the
/// next one: the window is of an opaque origin, the document of its
/// parent's (HTML keeps the window for a document of its origin alone),
/// whose realm its parent reaches (one kept would have the opaque
/// origin's security token still).
#[test]
fn an_opaque_initial_window_is_kept_for_no_document() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.createElement('iframe'); f.sandbox = '';
         document.body.appendChild(f);
         f.removeAttribute('sandbox');",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    engine
        .create_sandboxed_window(
            child,
            "https://example.test/a/child.html",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            true,
            true,
            None,
        )
        .expect("its frame");
    run(
        &mut engine,
        "try { log.push(f.contentWindow.document === f.contentDocument); }
         catch (e) { log.push(e.name); }",
    );
    assert_eq!(log(&mut engine), "true");
}

/// A document sandboxed to an opaque origin is of none other's, its URL
/// of its parent's origin: its parent reaches neither it nor its realm.
#[test]
fn a_document_sandboxed_so_is_of_an_opaque_origin() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    engine
        .create_sandboxed_window(
            child,
            "https://example.test/a/child.html",
            Instant::now(),
            dom_api::SandboxFlags::ALL,
            false,
            true,
            true,
            None,
        )
        .expect("its frame");
    run(
        &mut engine,
        "log.push(f.contentDocument === null);
         try { f.contentWindow.document; log.push('reached'); } catch (e) { log.push(e.name); }",
    );
    assert_eq!(log(&mut engine), "true / SecurityError");
}

/// What a `FrameClient` was told, in order.
#[derive(Clone, Default)]
struct Client(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl dom_api::FrameClient for Client {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _dom: &dom::Dom) {
        let dom_api::ChildFrameMade {
            parent,
            parent_devtools: _,
            frame,
            name,
            created_by_script,
            stack,
            sandbox,
            container_policy: _,
        } = *made;
        let stack = if stack.is_some() {
            " with its stack"
        } else {
            ""
        };
        let sandbox = if sandbox.is_empty() {
            String::new()
        } else {
            format!(" sandboxed {:#x}", sandbox.bits())
        };
        self.0.borrow_mut().push(format!(
            "created {frame} in {parent} {name:?} {created_by_script}{stack}{sandbox}"
        ));
    }

    fn frame_policy_changed(
        &mut self,
        frame: dom_api::FrameToken,
        sandbox: dom_api::SandboxFlags,
        _container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        let frame = match frame {
            dom_api::FrameToken::Local(token) => token.to_string(),
            dom_api::FrameToken::Remote(token) => format!("remote:{token}"),
        };
        self.0
            .borrow_mut()
            .push(format!("sandbox of {frame} {:#x}", sandbox.bits()));
    }

    fn child_document_created(
        &mut self,
        frame: dom_api::DevToolsFrameToken,
        document: dom::NodeId,
    ) {
        self.0
            .borrow_mut()
            .push(format!("document {} of {frame}", document.get()));
    }

    fn frame_detached(&mut self, frame: dom_api::FrameToken) {
        let frame = match frame {
            dom_api::FrameToken::Local(token) => token.to_string(),
            dom_api::FrameToken::Remote(token) => format!("remote:{token}"),
        };
        self.0.borrow_mut().push(format!("detached {frame}"));
    }

    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _dom: &dom::Dom) -> Option<u64> {
        let frame = asked
            .frame
            .map(|frame| frame.to_string())
            .unwrap_or_default();
        self.0
            .borrow_mut()
            .push(format!("navigate {frame} {:?}", asked.navigation));
        None
    }

    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        _dom: &dom::Dom,
    ) -> Option<u64> {
        let frame = asked
            .frame
            .map(|frame| match frame {
                dom_api::FrameToken::Local(token) => token.to_string(),
                dom_api::FrameToken::Remote(token) => format!("remote:{token}"),
            })
            .unwrap_or_default();
        self.0
            .borrow_mut()
            .push(format!("navigate child {frame} {:?}", asked.navigation));
        None
    }
}

/// The host's client hears of a child frame's new document as the engine
/// makes it, its iframe's content document: one its initial `about:blank`'s
/// window takes (of its parent's origin) and one in a realm of its own,
/// the frames in the document before told gone first; not the top-level
/// frame's, whose host makes it.
#[test]
fn the_frame_client_hears_of_a_child_frames_new_document() {
    let mut engine = engine();
    let client = Client::default();
    engine.set_frame_client(Box::new(client.clone()));
    let told = || std::mem::take(&mut *client.0.borrow_mut());
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(child, token)] = made[..] else {
        panic!("{made:?}");
    };
    told();
    let id_of = |engine: &mut crate::TestEngine, document: &dom::NodeRoot| {
        engine
            .dom_mut()
            .read(|cx| cx.node_id(document.get(cx.gc)).get())
    };
    let same = engine
        .create_window(child, "https://example.test/a/child.html", Instant::now())
        .expect("its frame");
    let same = id_of(&mut engine, &same);
    assert_eq!(told(), [format!("document {same} of {token}")]);
    run(
        &mut engine,
        "f.contentDocument.appendChild(f.contentDocument.createElement('iframe'));",
    );
    let inner = created(&mut engine, &[child]);
    let [(_, inner)] = inner[..] else {
        panic!("{inner:?}");
    };
    told();
    let other = engine
        .create_window(child, "https://other.test/", Instant::now())
        .expect("its frame");
    let other = id_of(&mut engine, &other);
    assert_eq!(
        told(),
        [
            format!("detached {inner}"),
            format!("document {other} of {token}")
        ]
    );
    engine
        .create_window(engine.top_frame(), "https://example.test/b", Instant::now())
        .expect("a window");
    assert_eq!(told(), [format!("detached {token}")]);
}

/// The host's client hears of each child frame as it is made, in its
/// parent (the top-level frame's the browser's token) with its iframe's
/// name, and as it goes, once for it and the frames in it: within the
/// call that made or removed it, a frame made and removed in one script
/// told both ways in order; the frames of a document replaced too.
#[test]
fn the_frame_client_hears_of_frames_as_they_come_and_go() {
    let mut engine = engine();
    let main = engine.main_token();
    let client = Client::default();
    engine.set_frame_client(Box::new(client.clone()));
    let told = || std::mem::take(&mut *client.0.borrow_mut());
    run(
        &mut engine,
        "var f = document.createElement('iframe'); f.name = 'one'; document.body.appendChild(f);
         f.contentDocument.body.appendChild(f.contentDocument.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));
         g.remove();",
    );
    let made = created(&mut engine, &[]);
    let [(_, f), (_, inner)] = made[..] else {
        panic!("{made:?}");
    };
    // `g` made and gone in the call: the engine has it no more, its token
    // the client's alone.
    let heard = told();
    let g = heard
        .get(2)
        .and_then(|line| line.strip_prefix("created "))
        .and_then(|line| line.split(' ').next())
        .expect("g made")
        .to_owned();
    assert_eq!(
        heard,
        [
            format!("created {f} in {main} \"one\" true"),
            format!("created {inner} in {f} \"\" true"),
            format!("created {g} in {main} \"\" true"),
            format!("detached {g}"),
        ]
    );
    // Removed with the one in it: told once.
    run(&mut engine, "f.remove();");
    assert_eq!(told(), [format!("detached {f}")]);
    // A document replaced: each frame it had.
    run(
        &mut engine,
        "document.body.appendChild(document.createElement('iframe'));
         document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(_, h), (_, i)] = made[..] else {
        panic!("{made:?}");
    };
    told();
    engine
        .create_window(engine.top_frame(), "https://example.test/b", Instant::now())
        .expect("a window");
    assert_eq!(told(), [format!("detached {h}"), format!("detached {i}")]);
}

/// A document navigated from is unloading till the frames in it have
/// unloaded too: their handlers navigate it nowhere, not even to a
/// fragment (Blink's `FrameNavigationDisabler` lasts through
/// `DetachChildren`), and make no frames in it.
#[test]
fn a_document_navigated_from_is_unloading_as_the_frames_in_it_unload() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    engine
        .create_window(child, "https://example.test/a/child.html", Instant::now())
        .expect("its frame");
    run(
        &mut engine,
        "f.contentWindow.onunload = () => {
           parent.location.hash = 'z';
           const g = parent.document.body.appendChild(parent.document.createElement('iframe'));
           log.push(parent.location.hash, String(g.contentWindow));
         };",
    );
    engine.unload_document(engine.top_frame());
    assert_eq!(log(&mut engine), " / null");
}

/// What the host's client sent is booked on the frame as it is sent
/// (`ScriptEngine::navigation`): an iframe's, with its `no-referrer`
/// policy and, to `about:blank`, the document that asked (its origin's);
/// script's of the top-level frame. One sent after takes its place; it is
/// taken by its number alone, or whichever; a new document of the frame
/// keeps it (the browser may commit another first).
#[test]
fn the_navigations_sent_are_booked_on_their_frames() {
    let mut engine = engine();
    let _client = crate::navigations::Navigations::numbering(&mut engine);
    let top = engine.top_frame();
    run(
        &mut engine,
        "var f = document.createElement('iframe');
         f.referrerPolicy = 'no-referrer';
         f.src = 'b.html';
         document.body.appendChild(f);",
    );
    let [child] = crate::child_frames(&mut engine)[..] else {
        panic!("one frame made");
    };
    let booked = engine.navigation(child).expect("booked");
    assert_eq!(
        (
            booked.begin_id,
            booked.no_referrer,
            booked.origin_source.is_some()
        ),
        (1, true, false)
    );
    // To `about:blank`: from its parent's document.
    run(&mut engine, "f.referrerPolicy = ''; f.src = 'about:blank';");
    let booked = engine.navigation(child).expect("booked");
    let top_document = engine.dom_mut().read(|cx| {
        let parent = booked
            .origin_source
            .as_ref()
            .map(|source| cx.node_id(source.get(cx.gc)));
        (booked.begin_id, booked.no_referrer, parent)
    });
    let (_, owner) = engine.frame_parent(child).expect("a child frame");
    let document = Some(
        engine
            .dom_mut()
            .read(|cx| cx.node_id(cx.document_of(owner.get(cx.gc)))),
    );
    assert_eq!(top_document, (2, false, document));
    assert!(
        engine.take_navigation(child, Some(1)).is_none(),
        "one before"
    );
    assert_eq!(
        engine
            .take_navigation(child, Some(2))
            .map(|asked| asked.begin_id),
        Some(2)
    );
    assert!(engine.navigation(child).is_none());
    // The top-level frame's: kept through its next document.
    run(&mut engine, "location.href = 'c.html';");
    assert_eq!(engine.navigation(top).map(|asked| asked.begin_id), Some(3));
    engine
        .create_window(top, "https://example.test/d.html", Instant::now())
        .expect("a window");
    assert_eq!(engine.navigation(top).map(|asked| asked.begin_id), Some(3));
    assert_eq!(
        engine
            .take_navigation(top, None)
            .map(|asked| asked.begin_id),
        Some(3)
    );
}

/// A script run in `frame`'s realm, at `https://example.test/a/script.js`.
fn run_in(engine: &mut dom_js::V8Engine, frame: dom_api::FrameId, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url: "https://example.test/a/script.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
}

/// Two frames in the top-level one, the first's document sandboxed by
/// `tokens` with a frame in it: the engine, the first frame and its
/// document.
fn sandboxed_frame(tokens: &str) -> (crate::TestEngine, dom_api::FrameId, dom::NodeRoot) {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(f, _), (g, _)] = made[..] else {
        panic!("{made:?}");
    };
    let document = engine
        .create_sandboxed_window(
            f,
            "https://example.test/a/child.html",
            Instant::now(),
            protocol::sandbox::parse(tokens).flags,
            false,
            true,
            true,
            None,
        )
        .expect("its frame");
    engine
        .create_window(g, "https://example.test/a/sibling.html", Instant::now())
        .expect("its frame");
    run_in(
        &mut engine,
        f,
        "document.appendChild(document.createElement('iframe'));",
    );
    assert_eq!(created(&mut engine, &[f, g]).len(), 1, "the frame in it");
    (engine, f, document)
}

/// The texts of the console's messages, each with its source, URL and
/// line.
fn notes(engine: &mut dom_js::V8Engine) -> Vec<String> {
    engine
        .dom_mut()
        .take_console_notes()
        .into_iter()
        .map(|note| {
            format!(
                "{:?} {:?} {} {:?}: {}",
                note.source, note.level, note.url, note.line, note.text
            )
        })
        .collect()
}

/// Each `Location` the frame's script navigates, from its own frame's
/// down: `ok` or the exception's name.
const NAVIGATES: &str = "for (const [name, w] of [['self', window], ['child', frames[0]], \
     ['sibling', parent.frames[1]], ['top', parent]]) { \
     try { w.location.href = '/' + name; parent.log.push(name + ' ok'); } \
     catch (e) { parent.log.push(name + ' ' + e.name); } }";

/// The console's message of a navigation of `target` the frame may not
/// make, `reason` why: at the script, its document's URL in the text.
fn unsafe_navigation(target: &str, reason: &str) -> String {
    format!(
        "JavaScript Error https://example.test/a/script.js Some(0): Unsafe attempt to initiate navigation for frame with origin '{target}' from frame with URL 'https://example.test/a/child.html'. {reason}\n"
    )
}

const ANCESTORS: &str = "The frame attempting navigation is sandboxed, and is therefore disallowed from navigating its ancestors.";
const TOP: &str = "The frame attempting navigation of the top-level window is sandboxed, but the flag of 'allow-top-navigation' or 'allow-top-navigation-by-user-activation' is not set.";
const NO_ACTIVATION: &str = "The frame attempting navigation of the top-level window is sandboxed with the 'allow-top-navigation-by-user-activation' flag, but has no user activation (aka gesture). See https://www.chromestatus.com/feature/5629582019395584.";

/// A sandboxed frame's script navigates its own frame and those below it,
/// not a sibling's nor the top-level one but with `allow-top-navigation`
/// (or `-by-user-activation` and the user's activation): a `Location`
/// throws a `SecurityError`, the console told why, at the script (Chrome's
/// messages, as it was measured). One not sandboxed navigates any.
#[test]
fn a_sandboxed_frame_navigates_its_own_and_those_below_it() {
    let origin = "https://example.test";
    for (tokens, expected, told) in [
        (
            "allow-scripts allow-same-origin",
            "self ok / child ok / sibling SecurityError / top SecurityError",
            vec![
                unsafe_navigation(origin, ANCESTORS),
                unsafe_navigation(origin, TOP),
            ],
        ),
        (
            "allow-scripts allow-same-origin allow-top-navigation",
            "self ok / child ok / sibling SecurityError / top ok",
            vec![unsafe_navigation(origin, ANCESTORS)],
        ),
        (
            "allow-scripts allow-same-origin allow-top-navigation-by-user-activation",
            "self ok / child ok / sibling SecurityError / top SecurityError",
            vec![
                unsafe_navigation(origin, ANCESTORS),
                unsafe_navigation(origin, NO_ACTIVATION),
            ],
        ),
    ] {
        let (mut engine, f, _) = sandboxed_frame(tokens);
        notes(&mut engine);
        run_in(&mut engine, f, NAVIGATES);
        assert_eq!(log(&mut engine), expected, "{tokens}");
        assert_eq!(notes(&mut engine), told, "{tokens}");
    }
    // The frame of an opaque origin: the top-level one's origin told.
    let (mut engine, f, _) = sandboxed_frame("allow-scripts");
    notes(&mut engine);
    run_in(
        &mut engine,
        f,
        "try { parent.location.href = '/top'; } catch (e) { parent.postMessage(e.name, '*'); }",
    );
    let [note] = &notes(&mut engine)[..] else {
        panic!("one message");
    };
    assert!(
        note.contains("for frame with origin 'https://example.test' from frame with URL 'https://example.test/a/child.html'"),
        "{note}"
    );
    // Not sandboxed: every one.
    let mut engine = self::engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var g = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(f, _), (g, _)] = made[..] else {
        panic!("{made:?}");
    };
    for (frame, url) in [(f, "child"), (g, "sibling")] {
        engine
            .create_window(
                frame,
                &format!("https://example.test/a/{url}.html"),
                Instant::now(),
            )
            .expect("its frame");
    }
    run_in(
        &mut engine,
        f,
        "document.appendChild(document.createElement('iframe'));",
    );
    run_in(&mut engine, f, NAVIGATES);
    assert_eq!(log(&mut engine), "self ok / child ok / sibling ok / top ok");
    assert_eq!(notes(&mut engine), Vec::<String>::new());
}

/// With `allow-top-navigation-by-user-activation`, the frame's window's
/// transient activation lets it navigate the top-level frame (Blink's
/// `CanNavigate` asks the frame navigating, not the top-level one).
#[test]
fn a_sandboxed_frame_activated_navigates_the_top_level_one() {
    let (mut engine, f, document) =
        sandboxed_frame("allow-scripts allow-same-origin allow-top-navigation-by-user-activation");
    engine.dom_mut().mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc)).expect("its window");
        cx.notify_activation(window);
    });
    notes(&mut engine);
    run_in(
        &mut engine,
        f,
        "try { parent.location.href = '/top'; parent.log.push('ok'); } catch (e) { parent.log.push(e.name); }",
    );
    assert_eq!(log(&mut engine), "ok");
    assert_eq!(notes(&mut engine), Vec::<String>::new());
}

/// A link to a target no frame has, a new window, a frame sandboxed
/// without `allow-popups` doesn't follow, the console told at the script,
/// a script's click too; one to its own frame it follows.
#[test]
fn a_sandboxed_frame_opens_no_new_window() {
    // At each click's line, the script's second and fifth.
    let blocked = |line| {
        format!(
            "Security Error https://example.test/a/script.js Some({line}): Blocked opening \
             'https://example.test/a/new' in a new window because the request was made in a \
             sandboxed frame whose 'allow-popups' permission is not set."
        )
    };
    for (tokens, told) in [
        (
            "allow-scripts allow-same-origin",
            vec![blocked(1), blocked(4)],
        ),
        ("allow-scripts allow-same-origin allow-popups", vec![]),
    ] {
        let (mut engine, f, _) = sandboxed_frame(tokens);
        notes(&mut engine);
        run_in(
            &mut engine,
            f,
            "var a = document.documentElement.appendChild(document.createElement('a'));
             a.href = '/a/new'; a.target = '_blank'; a.click();
             var own = document.documentElement.appendChild(document.createElement('a'));
             own.href = '/a/own'; own.click();
             a.click();",
        );
        assert_eq!(notes(&mut engine), told, "{tokens}");
    }
}

/// A script a document sandboxed without `allow-scripts` is to run, an
/// element's, an event handler's or a `javascript:` URL's, the console is
/// told of, at the
/// document's URL, of no line (Blink's `CanExecuteScripts` as it is about
/// to run one); scripting disabled in a document not sandboxed (an
/// inert one's) it isn't.
#[test]
fn a_blocked_script_is_told() {
    let blocked = "Security Error https://example.test/a/child.html None: Blocked script execution in \
                   'https://example.test/a/child.html' because the document's frame is sandboxed and \
                   the 'allow-scripts' permission is not set.";
    let (mut engine, _, _) = sandboxed_frame("allow-same-origin");
    notes(&mut engine);
    run(
        &mut engine,
        "var d = f.contentDocument, root = d.documentElement;
         var script = d.createElement('script');
         script.textContent = 'parent.ran = true';
         root.appendChild(script);
         root.setAttribute('onclick', 'parent.ran = true');
         root.dispatchEvent(new Event('click'));
         f.contentWindow.location.href = 'javascript:parent.ran = true';",
    );
    // The `javascript:` URL's task.
    while engine.run_due_tasks() {}
    run(&mut engine, "log.push(String(window.ran));");
    assert_eq!(log(&mut engine), "undefined");
    assert_eq!(notes(&mut engine), [blocked, blocked, blocked]);
    // A document of no window's has scripting disabled, of no sandbox.
    run(
        &mut engine,
        "var inert = document.implementation.createHTMLDocument('');
         inert.body.setAttribute('onclick', 'parent.ran = true');
         inert.body.dispatchEvent(new Event('click'));
         inert.body.appendChild(inert.createElement('script')).textContent = 'ran = true';",
    );
    assert_eq!(notes(&mut engine), Vec::<String>::new());
}

/// A `Location`'s navigation is asked for by the incumbent realm (HTML's
/// Location-object navigate, Blink's `Location::SetLocation`): the
/// top-level document's function a sandboxed frame calls navigates the
/// top-level frame (`href`, `assign`, `replace`), the frame itself
/// (the entry realm, its URL resolved against) may not.
#[test]
fn a_location_is_navigated_by_the_incumbent_realm() {
    let (mut engine, f, _) = sandboxed_frame("allow-scripts allow-same-origin");
    run(
        &mut engine,
        "function go(how) { try { how(); log.push('ok'); } catch (e) { log.push(e.name); } }",
    );
    notes(&mut engine);
    run_in(
        &mut engine,
        f,
        "parent.go(() => parent.location.href = 'x');
         parent.go(parent.Function('location.assign(\"y\")'));
         parent.go(parent.Function('location.replace(\"z\")'));
         try { parent.location.replace('w'); } catch (e) { parent.log.push(e.name); }",
    );
    assert_eq!(log(&mut engine), "SecurityError / ok / ok / SecurityError");
    assert_eq!(notes(&mut engine).len(), 2);
}

/// `document.open()` stops the `javascript:` URL navigations of its frame
/// not run yet, which the browser knows nothing of: one its document was
/// to run (`location.href`), and one its iframe was to load (`src`).
#[test]
fn document_open_stops_javascript_url_navigations() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         f.contentWindow.location.href = 'javascript:parent.ran = true';
         f.contentDocument.open(); f.contentDocument.close();
         var j = document.createElement('iframe'); j.src = 'javascript:\"FAIL\"';
         document.body.appendChild(j);",
    );
    let made = created(&mut engine, &[]);
    let [_, (src, _)] = made[..] else {
        panic!("{made:?}");
    };
    run(
        &mut engine,
        "j.contentDocument.open(); j.contentDocument.write('PASS'); j.contentDocument.close();",
    );
    assert_eq!(engine.take_commit_here(src), None);
    // Its parent's `load` no longer waits for it.
    let navigating = engine.dom_mut().read(|cx| {
        dom_api::frame_tree::document(cx, src).is_some_and(|document| cx.frame_navigating(document))
    });
    assert!(!navigating);
    // The `javascript:` URL's task.
    engine.run_all_due_tasks();
    run(
        &mut engine,
        "log.push(String(window.ran), j.contentDocument.body.textContent);",
    );
    assert_eq!(log(&mut engine), "undefined / PASS");
}

/// A navigation sent to the browser stays booked on its frame as the
/// frame's document is opened: the browser, told of that, drops it.
#[test]
fn document_open_leaves_a_navigation_sent_booked() {
    let mut engine = engine();
    let _client = crate::navigations::Navigations::numbering(&mut engine);
    run(
        &mut engine,
        "var s = document.body.appendChild(document.createElement('iframe'));
         s.contentWindow.location.href = 'https://example.test/next'; s.contentDocument.open();",
    );
    let [child] = crate::child_frames(&mut engine)[..] else {
        panic!("one frame made");
    };
    assert!(engine.navigation(child).is_some());
}

/// The parser script opened for a document no frame shows is kept by the
/// frame whose script opened it, and goes with it: a child frame opens
/// and writes a document its parent made; once the child is removed the
/// document has no parser to write to, and a `write()` opens it anew.
#[test]
fn a_document_no_frame_shows_loses_its_parser_with_the_frame_that_opened_it() {
    let mut engine = engine();
    run(
        &mut engine,
        "var other = document.implementation.createHTMLDocument('');
         var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    run_at(
        &mut engine,
        child,
        "parent.other.open(); parent.other.write('<p>child</p>');",
    );
    // Open still: what its maker writes comes after.
    run(
        &mut engine,
        "other.write('<p>parent</p>'); log.push(other.body.textContent);
         f.remove();",
    );
    engine.run_all_due_tasks();
    run(
        &mut engine,
        "other.write('<p>anew</p>'); log.push(other.body.textContent);",
    );
    assert_eq!(log(&mut engine), "childparent / anew");
    // Opened by the function of a frame that is gone, called as a timer:
    // the frame of the window whose script made the document keeps the
    // parser.
    run(
        &mut engine,
        "var g = document.body.appendChild(document.createElement('iframe'));
         var opens = new g.contentWindow.Function('d', 'd.open(); d.write(\"<p>by one gone</p>\");');
         g.remove();
         setTimeout(opens, 0, other);",
    );
    engine.run_all_due_tasks();
    run(
        &mut engine,
        "other.write('<p>, then its maker</p>'); log.push(other.body.textContent);",
    );
    assert_eq!(log(&mut engine), "by one gone, then its maker");
}

/// `document.open()` gives the document the URL of the entry realm's
/// document, less its fragment, if that is another one (a parent writing
/// its iframe's initial `about:blank`), and the frame's client is told of
/// the document opened, with the URL it took if any: so is it by a
/// `write()` that opens it.
#[test]
fn document_open_takes_the_openers_url_and_tells_the_frame_client() {
    let mut engine = engine();
    let client = Client::default();
    engine.set_frame_client(Box::new(client.clone()));
    let opened = || -> Vec<String> {
        std::mem::take(&mut *client.0.borrow_mut())
            .into_iter()
            .filter(|told| told.contains("DocumentOpened"))
            .collect()
    };
    run(
        &mut engine,
        "history.replaceState(null, '', '?q#top');
         var f = document.body.appendChild(document.createElement('iframe'));
         var d = f.contentDocument;
         log.push(d.URL);
         d.open();
         log.push(d.URL, f.contentWindow.location.href, document.URL);
         d.close();",
    );
    let made = created(&mut engine, &[]);
    let [(child, token)] = made[..] else {
        panic!("{made:?}");
    };
    assert_eq!(
        log(&mut engine),
        "about:blank / https://example.test/a/?q / https://example.test/a/?q / https://example.test/a/?q#top"
    );
    assert_eq!(
        opened(),
        [format!(
            "navigate {token} DocumentOpened {{ url: Some(\"https://example.test/a/?q\") }}"
        )]
    );
    // Its own script's: its URL as it was, a fragment too.
    run_at(
        &mut engine,
        child,
        "history.replaceState(null, '', '#own'); document.open(); parent.log.push(document.URL);
         document.close();",
    );
    assert_eq!(log(&mut engine), "https://example.test/a/?q#own");
    assert_eq!(
        opened(),
        [format!("navigate {token} DocumentOpened {{ url: None }}")]
    );
    engine.run_all_due_tasks();
    run(&mut engine, "d.write('written'); log.push(d.URL);");
    assert_eq!(log(&mut engine), "https://example.test/a/?q");
    assert_eq!(
        opened(),
        [format!(
            "navigate {token} DocumentOpened {{ url: Some(\"https://example.test/a/?q\") }}"
        )]
    );
    // One no frame shows isn't opened: nothing is told.
    run(
        &mut engine,
        "var other = document.implementation.createHTMLDocument(''); other.open(); log.push(other.URL);",
    );
    assert_eq!(log(&mut engine), "about:blank");
    assert_eq!(opened(), Vec::<String>::new());
    // The function of a frame that is gone (no page's any more), called
    // as a timer: its document's `about:blank`, which names no origin,
    // isn't taken.
    run(
        &mut engine,
        "var g = document.body.appendChild(document.createElement('iframe'));
         var gone = new g.contentWindow.Function('d', 'd.open(); d.close();');
         g.remove();
         setTimeout(gone, 0, d);",
    );
    engine.run_all_due_tasks();
    run(&mut engine, "log.push(d.URL);");
    assert_eq!(log(&mut engine), "https://example.test/a/?q");
    assert_eq!(
        opened(),
        [format!("navigate {token} DocumentOpened {{ url: None }}")]
    );
    // A URL that names no origin (an iframe's `about:blank`) is taken
    // from a document of the same page.
    let main = engine.main_token();
    run(
        &mut engine,
        "document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[child]);
    let [(blank, _)] = made[..] else {
        panic!("{made:?}");
    };
    run_at(
        &mut engine,
        blank,
        // Its frame goes with the document's children: no `parent` after.
        "var up = parent; up.document.open(); up.log.push(up.document.URL);",
    );
    assert_eq!(log(&mut engine), "about:blank");
    assert_eq!(
        opened(),
        [format!(
            "navigate {main} DocumentOpened {{ url: Some(\"about:blank\") }}"
        )]
    );
}
