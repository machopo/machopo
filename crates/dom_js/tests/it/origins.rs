//! Each kind of document's origin, and which documents are of the same
//! origin-domain: a top-level document's and its children's at URLs of
//! their own, of `about:` and `javascript:` URLs (their iframe's
//! document's origin), sandboxed into an opaque origin, given another
//! document's; documents script makes with no window; then with
//! `document.domain` set on one.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, FrameId, SandboxFlags, ScriptEngine};

fn run_in(engine: &mut crate::TestEngine, frame: FrameId, url: &str, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url,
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

/// Each document's origin serialized, then a row a document of which of
/// the others it is of the same origin-domain as (itself too).
fn table(engine: &mut crate::TestEngine, documents: &[(&str, &dom::NodeRoot)]) -> String {
    engine.dom_mut().read(|cx| {
        let mut out = String::new();
        for (name, document) in documents {
            let document = document.get(cx.gc);
            let origin = dom_api::origin(cx, document)
                .map_or_else(|| "none".to_owned(), |origin| origin.ascii_serialization());
            let row: String = documents
                .iter()
                .map(|(_, other)| {
                    if dom_api::same_origin_domain(cx, document, other.get(cx.gc)) {
                        '1'
                    } else {
                        '0'
                    }
                })
                .collect();
            out.push_str(&format!("{name} {origin} {row}\n"));
        }
        out
    })
}

#[test]
fn each_kind_of_document_has_its_origin_and_those_of_the_same() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top_frame = engine.top_frame();
    let now = Instant::now;
    // Site-keyed, as is `same` below: `document.domain` can be set.
    let site_keyed = |engine: &mut crate::TestEngine, frame: FrameId, url: &str| {
        engine
            .create_sandboxed_window(
                frame,
                url,
                now(),
                SandboxFlags::NONE,
                false,
                true,
                false,
                None,
            )
            .expect("its frame")
    };
    let top = site_keyed(&mut engine, top_frame, "https://example.test/a/");
    run_in(
        &mut engine,
        top_frame,
        "https://example.test/a/",
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         var f = [];
         for (var i = 0; i < 7; i++) f.push(document.body.appendChild(document.createElement('iframe')));",
    );
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    assert_eq!(frames.len(), 7);
    let at = |engine: &mut crate::TestEngine, frame: usize, url: &str| {
        engine
            .create_window(frames[frame], url, now())
            .expect("its frame")
    };
    let same = site_keyed(&mut engine, frames[0], "https://example.test/b.html");
    let other = at(&mut engine, 1, "https://other.test/");
    let blank = at(&mut engine, 2, "about:blank");
    let srcdoc = at(&mut engine, 3, "about:srcdoc");
    let script = at(&mut engine, 4, "javascript:1");
    let sandboxed = engine
        .create_sandboxed_window(
            frames[5],
            "https://example.test/c.html",
            now(),
            SandboxFlags::ORIGIN,
            false,
            true,
            false,
            None,
        )
        .expect("its frame");
    // An `about:blank` another document navigated the frame to: that
    // one's origin, not its iframe's document's.
    let given = engine
        .create_window_of_origin(frames[6], "about:blank", &other)
        .expect("its frame");
    // A child of the other origin's document, at `about:blank`.
    run_in(
        &mut engine,
        frames[1],
        "https://other.test/",
        "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'))
             .appendChild(document.createElement('iframe'));",
    );
    engine.take_frame_requests();
    let nested_frame = *engine
        .child_frames(frames[1])
        .first()
        .expect("the other document's child");
    let nested = engine
        .create_window(nested_frame, "about:blank", now())
        .expect("its frame");

    let documents = [
        ("top", &top),
        ("same", &same),
        ("other", &other),
        ("blank", &blank),
        ("srcdoc", &srcdoc),
        ("script", &script),
        ("sandboxed", &sandboxed),
        ("given", &given),
        ("nested", &nested),
    ];
    assert_eq!(
        table(&mut engine, &documents),
        "top https://example.test 110111000\n\
         same https://example.test 110111000\n\
         other https://other.test 001000011\n\
         blank https://example.test 110111000\n\
         srcdoc https://example.test 110111000\n\
         script https://example.test 110111000\n\
         sandboxed null 000000100\n\
         given https://other.test 001000011\n\
         nested https://other.test 001000011\n"
    );

    // What script sees: a child's document only of the same origin-domain;
    // documents made with no window, their maker's origin.
    run_in(
        &mut engine,
        top_frame,
        "https://example.test/a/",
        "log.push(f.map(frame => frame.contentDocument ? 'doc' : 'null').join());
         // The engine's own check between realms says the same.
         log.push(f.map(frame => {
             try { frame.contentWindow.document; return 'in'; } catch (e) { return e.name; }
         }).join());
         log.push([document.implementation.createHTMLDocument('').domain,
                   document.implementation.createDocument(null, 'r').domain,
                   new DOMParser().parseFromString('<p>', 'text/html').domain,
                   new Document().domain].join());
         testRunner.reportHarnessResults(log.join(' / ')); log = [];",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "doc,null,doc,doc,doc,null,null / in,SecurityError,in,in,in,SecurityError,SecurityError / \
         example.test,example.test,example.test,example.test"
    );

    // `document.domain` set on the top document: those that have its
    // origin have it set too; one at a URL of the same origin does not.
    run_in(
        &mut engine,
        top_frame,
        "https://example.test/a/",
        "document.domain = 'example.test';
         log.push(f.map(frame => frame.contentDocument ? 'doc' : 'null').join());
         testRunner.reportHarnessResults(log.join(' / ')); log = [];",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "null,null,doc,doc,doc,null,null"
    );
    assert_eq!(
        table(&mut engine, &documents),
        "top https://example.test 100111000\n\
         same https://example.test 010000000\n\
         other https://other.test 001000011\n\
         blank https://example.test 100111000\n\
         srcdoc https://example.test 100111000\n\
         script https://example.test 100111000\n\
         sandboxed null 000000100\n\
         given https://other.test 001000011\n\
         nested https://other.test 001000011\n"
    );
}

/// An initial `about:blank`'s window stays for a document same
/// origin-domain with it (HTML's window reuse), by the new document's
/// origin as it is decided: its iframe's document's for an `about:` URL,
/// the document's its host says it has its origin from (another
/// origin's: a window of its own), its URL's; never one sandboxed into an
/// origin of its own.
#[test]
fn an_initial_window_stays_by_its_new_documents_origin() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top_frame = engine.top_frame();
    let top = engine
        .create_window(top_frame, "https://example.test/a/", Instant::now())
        .expect("a window");
    run_in(
        &mut engine,
        top_frame,
        "https://example.test/a/",
        "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         for (var i = 0; i < 8; i++)
             document.body.appendChild(document.createElement('iframe')).contentWindow.mark = 'kept';",
    );
    engine.take_frame_requests();
    let frames = crate::child_frames(&mut engine);
    assert_eq!(frames.len(), 8);
    let other = engine
        .create_window(frames[0], "https://other.test/", Instant::now())
        .expect("its frame");
    let mark = |engine: &mut crate::TestEngine, frame: FrameId| {
        engine
            .execute_webdriver_script(frame, 1, "return typeof window.mark;", &[], false)
            .expect("its frame");
        match engine.take_webdriver_results().pop().expect("a result").1 {
            Ok(dom_api::WebDriverValue::String(kind)) => kind,
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(mark(&mut engine, frames[0]), "undefined");
    let cases: [(&str, SandboxFlags, Option<&dom::NodeRoot>, &str); 7] = [
        ("about:blank", SandboxFlags::NONE, None, "string"),
        ("about:srcdoc", SandboxFlags::NONE, Some(&top), "string"),
        ("about:blank", SandboxFlags::NONE, Some(&other), "undefined"),
        ("https://example.test/b", SandboxFlags::NONE, None, "string"),
        (
            "https://other.test/b",
            SandboxFlags::NONE,
            None,
            "undefined",
        ),
        ("about:blank", SandboxFlags::ORIGIN, None, "undefined"),
        (
            "https://example.test/b",
            SandboxFlags::ORIGIN,
            Some(&top),
            "undefined",
        ),
    ];
    for (index, (url, flags, source, kept)) in cases.into_iter().enumerate() {
        let frame = frames[index + 1];
        let document = engine
            .create_sandboxed_window(frame, url, Instant::now(), flags, false, true, true, source)
            .expect("its frame");
        assert_eq!(mark(&mut engine, frame), kept, "{index}: {url}");
        // The DOM's origin and the window agree: kept only where the top
        // document may reach it.
        let reached = engine
            .dom_mut()
            .read(|cx| dom_api::same_origin_domain(cx, document.get(cx.gc), top.get(cx.gc)));
        assert_eq!(reached, kept == "string", "{index}: {url}");
    }
}

/// A document script makes with no window has its maker's origin, the
/// same one: `document.domain` set for the maker after is set for it.
#[test]
fn a_document_script_makes_has_its_makers_origin() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top_frame = engine.top_frame();
    let url = "https://www.example.test/a/";
    engine
        .create_sandboxed_window(
            top_frame,
            url,
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            false,
            None,
        )
        .expect("a window");
    run_in(
        &mut engine,
        top_frame,
        url,
        "var made = [document.implementation.createHTMLDocument(''),
                     document.implementation.createDocument(null, 'r'),
                     new DOMParser().parseFromString('<p>', 'text/html'),
                     new Document(),
                     Document.parseHTMLUnsafe('<p>')];
         var log = [made.map(d => d.domain).join(), made.map(d => d.URL).join()];
         document.domain = 'example.test';
         log.push(made.map(d => d.domain).join());
         testRunner.reportHarnessResults(log.join(' / '));",
    );
    assert_eq!(
        engine.take_harness_results().expect("reported"),
        "www.example.test,www.example.test,www.example.test,www.example.test,www.example.test / \
         about:blank,about:blank,https://www.example.test/a/,about:blank,about:blank / \
         example.test,example.test,example.test,example.test,example.test"
    );
}
