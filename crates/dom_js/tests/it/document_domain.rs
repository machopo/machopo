//! `document.domain` setter validation, COI / origin-keyed no-op warnings,
//! synchronous V8 security token updates, `same_origin_domain` checks across
//! `Window`/`Location`/`contentDocument`/`frameElement`/`javascript:`/fragment
//! load/`isInputPending`/`keeps_initial_window`, and `WebAssembly.Module` structured
//! clone locked to the sender's agent cluster.

use std::time::Instant;

use dom::NodeId;
use dom_api::{
    ClassicScript, EngineSettings, FrameId, InputMonitor, PendingInput, SandboxFlags, ScriptEngine,
};

use crate::frames::{log, run};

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

fn run_top(engine: &mut crate::TestEngine, url: &str, source: &str) {
    let top = engine.top_frame();
    run_in(engine, top, url, source);
}

fn setup_top(url: &str, sandbox: SandboxFlags, coi: bool, oac: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            url,
            Instant::now(),
            sandbox,
            coi,
            dom_api::is_url_potentially_trustworthy(url),
            oac,
            None,
        )
        .expect("top window");
    run_top(
        &mut engine,
        url,
        "var log = [];
         var error = f => {
             try { f(); return 'ok'; } catch (e) { return (e.name || e.constructor.name) + ':' + e.message; }
         };
         var errorName = f => {
             try { f(); return 'ok'; } catch (e) { return e.name || e.constructor.name; }
         };
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    engine
}

fn add_child(
    engine: &mut crate::TestEngine,
    parent_url: &str,
    var_name: &str,
    child_url: &str,
    sandbox: SandboxFlags,
    coi: bool,
    oac: bool,
) -> (FrameId, dom::NodeRoot) {
    let before = crate::child_frames(engine);
    run_top(
        engine,
        parent_url,
        &format!("var {var_name} = document.body.appendChild(document.createElement('iframe'));"),
    );
    engine.take_frame_requests();
    let after = crate::child_frames(engine);
    let frame = after
        .into_iter()
        .find(|f| !before.contains(f))
        .expect("new child frame");
    let doc = engine
        .create_sandboxed_window(
            frame,
            child_url,
            Instant::now(),
            sandbox,
            coi,
            dom_api::is_url_potentially_trustworthy(child_url),
            oac,
            None,
        )
        .expect("child window");
    run_in(
        engine,
        frame,
        child_url,
        "var errorName = f => { try { f(); return 'ok'; } catch (e) { return e.name || e.constructor.name; } };
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    (frame, doc)
}

#[test]
fn document_domain_setter_validation_errors() {
    let mut engine = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    run(
        &mut engine,
        "var detached = document.createElement('iframe');
         document.body.appendChild(detached);
         var removedDoc = detached.contentDocument;
         detached.remove();
         var windowless = [
             new Document(),
             document.implementation.createHTMLDocument(),
             document.implementation.createDocument(null, '', null),
             document.createElement('template').content.ownerDocument,
             new DOMParser().parseFromString('<p>', 'text/html'),
             removedDoc,
         ];
         for (const d of windowless) {
             log.push(error(() => { d.domain = 'a.example.com'; }));
         }",
    );
    let expected_no_ctx = "SecurityError:A browsing context is required to set a domain.";
    assert_eq!(
        log(&mut engine),
        [expected_no_ctx; 6].join(" / "),
        "windowless and detached documents must throw SecurityError"
    );

    // Invalid hosts, non-suffixes, public suffixes (including private registry
    // `github.io`), leading/trailing dot mismatches.
    run(
        &mut engine,
        "for (const bad of ['', 'a b', 'foo:80', 'http://a.example.com', 'other.example.com',
                           'ample.com', 'sub.a.example.com', '.example.com', 'example.com.',
                           'com']) {
             log.push(errorName(() => { document.domain = bad; }));
         }
         log.push(document.domain);",
    );
    assert_eq!(
        log(&mut engine),
        "SecurityError / SecurityError / SecurityError / SecurityError / SecurityError / \
         SecurityError / SecurityError / SecurityError / SecurityError / SecurityError / a.example.com"
    );

    // Relaxing succeeds once, then trying to tighten back to the subdomain fails.
    run(
        &mut engine,
        "document.domain = 'example.com';
         log.push(document.domain, errorName(() => { document.domain = 'a.example.com'; }),
                  errorName(() => { document.domain = 'com'; }));",
    );
    assert_eq!(
        log(&mut engine),
        "example.com / SecurityError / SecurityError"
    );

    // Private registry suffix (`github.io`) and multi-label public suffix (`co.uk`).
    for (url, psl) in [
        ("https://user.github.io/", "github.io"),
        ("https://a.example.co.uk/", "co.uk"),
    ] {
        let mut e = setup_top(url, SandboxFlags::NONE, false, false);
        run_top(
            &mut e,
            url,
            &format!("log.push(error(() => {{ document.domain = '{psl}'; }}));"),
        );
        assert!(
            log(&mut e).starts_with("SecurityError:") && log(&mut e).is_empty(),
            "first log drained"
        );
    }
    let mut gh = setup_top("https://user.github.io/", SandboxFlags::NONE, false, false);
    run_top(
        &mut gh,
        "https://user.github.io/",
        "log.push(error(() => { document.domain = 'github.io'; }),
                  errorName(() => { document.domain = 'user.github.io'; }));",
    );
    assert_eq!(
        log(&mut gh),
        "SecurityError:'github.io' is a top-level domain. / ok"
    );

    // IPv4 address: setting the same IP succeeds in site-keyed, suffix fails.
    let mut ip = setup_top("http://127.0.0.1:8080/", SandboxFlags::NONE, false, false);
    run_top(
        &mut ip,
        "http://127.0.0.1:8080/",
        "log.push(errorName(() => { document.domain = '0.1'; }),
                  errorName(() => { document.domain = '127.0.0.1'; }),
                  document.domain);",
    );
    assert_eq!(log(&mut ip), "SecurityError / ok / 127.0.0.1");

    // Sandboxed document with `allow-same-origin` still has DOCUMENT_DOMAIN set.
    let mut sand = setup_top(
        "https://a.example.com/",
        SandboxFlags::DOCUMENT_DOMAIN,
        false,
        false,
    );
    run_top(
        &mut sand,
        "https://a.example.com/",
        "log.push(error(() => { document.domain = 'a.example.com'; }));",
    );
    assert_eq!(
        log(&mut sand),
        "SecurityError:Assignment is forbidden for sandboxed iframes."
    );

    // Opaque origin (`data:` and `SandboxFlags::ORIGIN`) refuses assignment.
    let mut opaque = setup_top("data:text/html,", SandboxFlags::NONE, false, true);
    run_top(
        &mut opaque,
        "data:text/html,",
        "log.push(errorName(() => { document.domain = ''; }), errorName(() => { document.domain = 'example.com'; }));",
    );
    assert_eq!(log(&mut opaque), "SecurityError / SecurityError");
}

#[test]
fn document_domain_noop_and_console_warnings_in_coi_and_origin_keyed() {
    // Origin-keyed (non-COI): invalid values still throw before the no-op; valid
    // assignments emit Blink's origin-keyed console warning, leave `document.domain`
    // unchanged, and keep same-origin access to an unchanged sibling intact.
    let mut oac = setup_top("https://a.example.com/", SandboxFlags::NONE, false, true);
    let _child = add_child(
        &mut oac,
        "https://a.example.com/",
        "f0",
        "https://a.example.com/child",
        SandboxFlags::NONE,
        false,
        true,
    );
    run_top(
        &mut oac,
        "https://a.example.com/",
        "log.push(errorName(() => { document.domain = 'com'; }),
                  errorName(() => { document.domain = 'other.com'; }));
         document.domain = 'example.com';
         document.domain = document.domain;
         log.push(document.domain, f0.contentDocument !== null, f0.contentWindow.document.domain);",
    );
    assert_eq!(
        log(&mut oac),
        "SecurityError / SecurityError / a.example.com / true / a.example.com"
    );
    let notes = oac.dom_mut().take_console_notes();
    assert_eq!(
        notes
            .iter()
            .filter(|n| {
                n.text
                    == "document.domain mutation is ignored because the surrounding agent cluster is origin-keyed."
            })
            .count(),
        2,
        "expected two origin-keyed console warnings, got {notes:?}"
    );

    // Cross-origin isolated: invalid values still throw; valid assignment emits
    // Blink's COI warning (taking precedence over origin-keyed) and does not mutate.
    let mut coi = setup_top("https://a.example.com/", SandboxFlags::NONE, true, true);
    run_top(
        &mut coi,
        "https://a.example.com/",
        "log.push(errorName(() => { document.domain = 'com'; }));
         document.domain = 'example.com';
         log.push(document.domain);",
    );
    assert_eq!(log(&mut coi), "SecurityError / a.example.com");
    let notes = coi.dom_mut().take_console_notes();
    assert!(
        notes.iter().any(|n| {
            n.text
                == "document.domain mutation is ignored because the surrounding agent cluster is cross-origin isolated."
        }),
        "expected COI console warning, got {notes:?}"
    );
}

#[test]
fn document_domain_relaxes_and_revokes_cross_origin_access_synchronously() {
    // Cross-subdomain AND different ports in a site-keyed agent cluster.
    let mut engine = setup_top(
        "https://a.example.com:8000/",
        SandboxFlags::NONE,
        false,
        false,
    );
    let (child_frame, _) = add_child(
        &mut engine,
        "https://a.example.com:8000/",
        "f0",
        "https://b.example.com:9000/sub",
        SandboxFlags::NONE,
        false,
        false,
    );
    let (same_frame, _) = add_child(
        &mut engine,
        "https://a.example.com:8000/",
        "f1",
        "https://a.example.com:8000/same",
        SandboxFlags::NONE,
        false,
        false,
    );

    // Initially: f0 is cross-origin, f1 is same-origin.
    run_top(
        &mut engine,
        "https://a.example.com:8000/",
        "log.push(f0.contentDocument === null, errorName(() => f0.contentWindow.document),
                  f1.contentDocument !== null, errorName(() => f1.contentWindow.document));",
    );
    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com:9000/sub",
        "window.__fe_before = window.frameElement === null;",
    );
    assert_eq!(log(&mut engine), "true / SecurityError / true / ok");

    // Parent sets `document.domain = 'a.example.com'` (same string, domain-set bit on):
    // synchronously revokes same-origin access to f1 (which has not set domain),
    // and still cannot access f0.
    run_top(
        &mut engine,
        "https://a.example.com:8000/",
        "document.domain = 'a.example.com';
         log.push(f1.contentDocument === null,
                  errorName(() => f1.contentWindow.document),
                  errorName(() => f1.contentWindow.location.href),
                  f0.contentDocument === null);",
    );
    assert_eq!(
        log(&mut engine),
        "true / SecurityError / SecurityError / true"
    );

    // f1 also sets `document.domain = 'a.example.com'` => synchronously regains access!
    run_in(
        &mut engine,
        same_frame,
        "https://a.example.com:8000/same",
        "document.domain = 'a.example.com';",
    );
    run_top(
        &mut engine,
        "https://a.example.com:8000/",
        "log.push(f1.contentDocument !== null, f1.contentWindow.document.domain,
                  f1.contentWindow.location.pathname);",
    );
    assert_eq!(log(&mut engine), "true / a.example.com / /same");

    // Now parent AND f0 both relax to 'example.com' (different hosts AND different ports):
    // parent <-> f0 becomes accessible immediately; parent <-> f1 breaks immediately!
    run_top(
        &mut engine,
        "https://a.example.com:8000/",
        "document.domain = 'example.com';
         log.push(f1.contentDocument === null, errorName(() => f1.contentWindow.document),
                  f0.contentDocument === null);",
    );
    assert_eq!(log(&mut engine), "true / SecurityError / true");

    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com:9000/sub",
        "document.domain = 'example.com';
         window.__fe_after = window.frameElement !== null;",
    );
    run_top(
        &mut engine,
        "https://a.example.com:8000/",
        "log.push(f0.contentDocument !== null,
                  f0.contentWindow.document.domain,
                  f0.contentWindow.location.pathname,
                  f0.contentWindow.__fe_before,
                  f0.contentWindow.__fe_after);",
    );
    assert_eq!(log(&mut engine), "true / example.com / /sub / true / true");
}

/// `document.open()` asks for the same origin as the entry realm's
/// document, not same origin-domain: a document reached only through
/// `document.domain` throws a `SecurityError` and is left as it is; a
/// same-origin frame's document (one its host gave no loader) is opened.
#[test]
fn document_open_needs_the_same_origin_not_the_same_origin_domain() {
    let top = "https://a.example.com:8000/";
    let mut engine = setup_top(top, SandboxFlags::NONE, false, false);
    let (same_frame, _) = add_child(
        &mut engine,
        top,
        "f1",
        "https://a.example.com:8000/same",
        SandboxFlags::NONE,
        false,
        false,
    );
    run_top(
        &mut engine,
        top,
        "var doc = f1.contentDocument;
         log.push(doc.open() === doc, doc.childNodes.length, doc.readyState);
         doc.write('<p id=w></p>');
         log.push(doc.body.firstChild.id);
         doc.close();
         log.push(doc.readyState);",
    );
    assert_eq!(log(&mut engine), "true / 0 / loading / w / interactive");
    let _ = same_frame;

    let (child_frame, child_document) = add_child(
        &mut engine,
        top,
        "f0",
        "https://b.example.com:9000/sub",
        SandboxFlags::NONE,
        false,
        false,
    );
    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com:9000/sub",
        "document.domain = 'example.com';",
    );
    run_top(
        &mut engine,
        top,
        "document.domain = 'example.com';
         log.push(f0.contentDocument !== null,
                  errorName(() => f0.contentDocument.open()),
                  errorName(() => f0.contentDocument.open('text/html', 'replace')),
                  errorName(() => f0.contentDocument.write('x')),
                  errorName(() => f0.contentDocument.writeln('x')),
                  f0.contentDocument.body !== null);",
    );
    // `write()` with no insertion point opens the document: the same
    // check.
    assert_eq!(
        log(&mut engine),
        "true / SecurityError / SecurityError / SecurityError / SecurityError / true"
    );
    // The entry realm is the realm of the callback the task calls, not
    // the realm of the event's target, in whose task it is dispatched:
    // the top frame's function, listening on the child's window.
    run_top(
        &mut engine,
        top,
        "f0.contentWindow.addEventListener('message', () => {
             log.push(errorName(() => f0.contentDocument.open()), f0.contentDocument.body !== null);
         });
         f0.contentWindow.postMessage('x', '*');",
    );
    engine.run_all_due_tasks();
    assert_eq!(log(&mut engine), "SecurityError / true");
    // Its own script may open it.
    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com:9000/sub",
        "window.opened = errorName(() => document.open()) + document.childNodes.length;",
    );
    run_top(&mut engine, top, "log.push(f0.contentWindow.opened);");
    assert_eq!(log(&mut engine), "ok0");
    // A document that is unloading, or whose parser was aborted, isn't
    // written, whoever writes: `write()` with no insertion point (closed)
    // returns before the open steps and their check, which `open()`
    // makes first.
    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com:9000/sub",
        "document.close();",
    );
    engine.run_all_due_tasks();
    let write = "log.push(errorName(() => f0.contentDocument.write('x')),
                          errorName(() => f0.contentDocument.open()));";
    run_top(&mut engine, top, write);
    assert_eq!(log(&mut engine), "SecurityError / SecurityError");
    engine
        .dom_mut()
        .mutate(|cx| cx.change_unload_counter(child_document.get(cx.gc), true));
    run_top(&mut engine, top, write);
    assert_eq!(log(&mut engine), "ok / SecurityError");
    engine.dom_mut().mutate(|cx| {
        let document = child_document.get(cx.gc);
        cx.change_unload_counter(document, false);
        cx.set_active_parser_aborted(document);
    });
    run_top(&mut engine, top, write);
    assert_eq!(log(&mut engine), "ok / SecurityError");
}

/// Every kind of callback is called in its own realm, the entry realm
/// while it runs: the top frame's function, given to an API of a child's
/// window whose document it reaches only through `document.domain`, may
/// not open that document, as the child's own function may.
#[test]
fn every_callback_is_called_in_its_own_realm() {
    let top = "https://a.example.com:8000/";
    let child_url = "https://b.example.com:9000/sub";
    let mut engine = setup_top(top, SandboxFlags::NONE, false, false);
    let (child, child_document) = add_child(
        &mut engine,
        top,
        "f0",
        child_url,
        SandboxFlags::NONE,
        false,
        false,
    );
    run_in(
        &mut engine,
        child,
        child_url,
        "document.domain = 'example.com';",
    );
    run_top(
        &mut engine,
        top,
        "document.domain = 'example.com';
         var w = f0.contentWindow, d = f0.contentDocument;
         var probe = name => () => {
             log.push(name + ' ' + errorName(() => d.open()) + ' ' + (d.body !== null));
         };",
    );

    let mut seen = Vec::new();
    run_top(&mut engine, top, "w.setTimeout(probe('timer'));");
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));

    run_top(&mut engine, top, "w.requestAnimationFrame(probe('frame'));");
    engine.run_animation_frames(Instant::now());
    seen.push(log(&mut engine));

    // Its microtask after the child's own script, which changed the
    // tree.
    run_top(
        &mut engine,
        top,
        "var mutations = new w.MutationObserver(probe('mutation'));
         mutations.observe(d.body, { childList: true });",
    );
    run_in(
        &mut engine,
        child,
        child_url,
        "document.body.appendChild(document.createElement('p'));",
    );
    engine.perform_microtask_checkpoint();
    // No longer: what it would be told of below is none of this test's.
    run_top(&mut engine, top, "mutations.disconnect();");
    seen.push(log(&mut engine));

    run_top(
        &mut engine,
        top,
        "new w.IntersectionObserver(probe('intersection')).observe(d.body);",
    );
    let queued = engine.dom_mut().mutate(|cx| {
        let document = child_document.get(cx.gc);
        let window = cx.window_of(document).expect("the document's window");
        let rect = Some(gfx::RectF::new(0.0, 0.0, 10.0, 10.0));
        let computed: Vec<dom_api::ComputedIntersection<'_>> = cx
            .window_intersection_observers(window)
            .into_iter()
            .map(|observer| dom_api::ComputedIntersection {
                observer,
                target: cx.intersection_observations(observer)[0].target,
                target_rect: rect,
                intersection_rect: rect,
                root_bounds: rect,
                is_visible: false,
            })
            .collect();
        dom_api::update_intersections(&dom_api::ApiCx::new(cx), window, &computed, 2.5)
    });
    assert!(queued);
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));

    run_top(
        &mut engine,
        top,
        "new w.PerformanceObserver(probe('performance')).observe({ type: 'mark' });
         w.performance.mark('m');",
    );
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));

    run_top(
        &mut engine,
        top,
        "new w.ResizeObserver(probe('resize')).observe(d.body);",
    );
    engine.gather_and_broadcast_resizes(child, 0);
    seen.push(log(&mut engine));

    run_top(&mut engine, top, "w.requestIdleCallback(probe('idle'));");
    engine.start_idle_period();
    while engine.run_idle_callback(Instant::now() + std::time::Duration::from_millis(50)) {}
    seen.push(log(&mut engine));

    run_top(
        &mut engine,
        top,
        "w.navigator.geolocation.getCurrentPosition(() => {}, probe('geolocation'));",
    );
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));

    run_top(
        &mut engine,
        top,
        "d.body.appendChild(d.createElement('canvas')).toBlob(probe('blob'));",
    );
    let encodes = engine.dom_mut().take_canvas_encodes();
    assert_eq!(encodes.len(), 1);
    engine
        .dom_mut()
        .mutate(|cx| cx.canvas_encoded(encodes[0].id, None));
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));

    // A custom element's reaction, and a listener script dispatches to:
    // called with the child's script on the stack.
    run_top(
        &mut engine,
        top,
        "w.customElements.define('x-probe', class extends w.HTMLElement {
             connectedCallback() { probe('reaction')(); }
         });
         w.addEventListener('probe', probe('listener'));",
    );
    run_in(
        &mut engine,
        child,
        child_url,
        "document.body.appendChild(document.createElement('x-probe'));
         dispatchEvent(new Event('probe'));",
    );
    seen.push(log(&mut engine));

    // The child's own function, the same way, opens it.
    run_in(
        &mut engine,
        child,
        child_url,
        "setTimeout(() => parent.log.push('own ' + errorName(() => document.open())));",
    );
    engine.run_all_due_tasks();
    seen.push(log(&mut engine));
    assert_eq!(
        seen,
        [
            "timer SecurityError true",
            "frame SecurityError true",
            "mutation SecurityError true",
            "intersection SecurityError true",
            "performance SecurityError true",
            "resize SecurityError true",
            "idle SecurityError true",
            "geolocation SecurityError true",
            "blob SecurityError true",
            "reaction SecurityError true / listener SecurityError true",
            "own ok",
        ]
    );
}

/// The parser `document.open()` makes has scripting as the document's
/// sandbox says: in a frame sandboxed without scripts, a script written
/// doesn't run and `<noscript>`'s contents are markup.
#[test]
fn document_open_keeps_the_sandboxs_scripting() {
    let top = "https://a.example.com:8000/";
    let mut engine = setup_top(top, SandboxFlags::NONE, false, false);
    add_child(
        &mut engine,
        top,
        "f0",
        "https://a.example.com:8000/sandboxed",
        SandboxFlags::SCRIPTS,
        false,
        false,
    );
    run_top(
        &mut engine,
        top,
        "var ran = false; var doc = f0.contentDocument;
         doc.open();
         doc.write('<script>parent.ran = true<\\/script><noscript><p id=n></p></noscript>');
         doc.close();
         log.push(ran, doc.getElementById('n') !== null);",
    );
    assert_eq!(log(&mut engine), "false / true");
}

#[test]
fn document_domain_shared_origin_document_detached_and_window_reuse() {
    // 1. Shared origin_document (`about:blank` + removed `about:blank`):
    //    parent and sibling `S` initially share V8 security token; parent also has
    //    an `about:blank` child `B` and a removed `about:blank` child `B2`.
    //    Once parent mutates `document.domain`, `S` must synchronously lose access
    //    to BOTH `B` and the detached `B2`, while parent keeps access to both.
    let mut engine = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    let (sibling, _) = add_child(
        &mut engine,
        "https://a.example.com/",
        "sib",
        "https://a.example.com/sib",
        SandboxFlags::NONE,
        false,
        false,
    );
    run_top(
        &mut engine,
        "https://a.example.com/",
        "var b1 = document.body.appendChild(document.createElement('iframe'));
         var b2 = document.body.appendChild(document.createElement('iframe'));
         var w1 = b1.contentWindow, l1 = w1.location;
         var w2 = b2.contentWindow, l2 = w2.location;
         b2.remove();
         sib.contentWindow.__w1 = w1;
         sib.contentWindow.__l1 = l1;
         sib.contentWindow.__w2 = w2;
         sib.contentWindow.__l2 = l2;",
    );
    // Before domain mutation, sibling can access both B1 and detached B2.
    run_in(
        &mut engine,
        sibling,
        "https://a.example.com/sib",
        "window.__before = [
             errorName(() => __w1.document),
             errorName(() => __l1.href),
             errorName(() => __w2.document),
             errorName(() => __l2.href),
         ].join(',');",
    );
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(sib.contentWindow.__before);
         w1.document.domain = 'example.com';
         log.push(document.domain, w1.document.domain, w2.document.domain);",
    );
    // After `b1` mutates the shared `origin_document`'s `document.domain`,
    // sibling MUST be refused on parent, B1, and detached B2!
    run_in(
        &mut engine,
        sibling,
        "https://a.example.com/sib",
        "window.__after = [
             errorName(() => parent.document),
             errorName(() => __w1.document),
             errorName(() => __l1.href),
             errorName(() => __w2.document),
             errorName(() => __l2.href),
         ].join(',');",
    );
    // Sibling relaxes too => regains access to parent, B1, and detached B2!
    run_in(
        &mut engine,
        sibling,
        "https://a.example.com/sib",
        "document.domain = 'example.com';
         window.__regained = [
             errorName(() => parent.document),
             errorName(() => __w1.document),
             errorName(() => __l1.href),
             errorName(() => __w2.document),
             errorName(() => __l2.href),
         ].join(',');",
    );
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(sib.contentWindow.__after, sib.contentWindow.__regained);",
    );
    assert_eq!(
        log(&mut engine),
        "ok,ok,ok,ok / example.com / example.com / example.com / \
         SecurityError,SecurityError,SecurityError,SecurityError,SecurityError / ok,ok,ok,ok,ok"
    );

    // 2. Detached `Location` after navigation (`context.detach_global()`):
    //    `RealmDocument` context slot preserves the old document's identity so
    //    access checks still evaluate `same_origin_domain` against the old doc.
    let mut nav_engine = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    let (nav_child, _) = add_child(
        &mut nav_engine,
        "https://a.example.com/",
        "nf",
        "https://a.example.com/old",
        SandboxFlags::NONE,
        false,
        false,
    );
    run_top(
        &mut nav_engine,
        "https://a.example.com/",
        "var oldLoc = nf.contentWindow.location;
         log.push(errorName(() => oldLoc.pathname));",
    );
    // Navigate `nf` to a cross-origin document so the old context detaches its global.
    nav_engine
        .create_sandboxed_window(
            nav_child,
            "https://other.test/new",
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            false,
            None,
        )
        .expect("navigated");
    run_top(
        &mut nav_engine,
        "https://a.example.com/",
        "log.push(errorName(() => oldLoc.pathname));
         document.domain = 'a.example.com';
         log.push(errorName(() => oldLoc.pathname));",
    );
    assert_eq!(log(&mut nav_engine), "ok / ok / SecurityError");

    // 3. `keeps_initial_window` initial `about:blank` Window reuse check:
    //    - Without `document.domain`: same-origin HTTP commit reuses the Window.
    //    - After setting `document.domain` on parent (shared with initial `about:blank`):
    //      same-origin HTTP commit MUST NOT reuse the Window!
    for set_domain in [false, true] {
        let mut e = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
        run_top(
            &mut e,
            "https://a.example.com/",
            "var rf = document.body.appendChild(document.createElement('iframe'));
             rf.contentWindow.__marker = 'initial';",
        );
        if set_domain {
            run_top(
                &mut e,
                "https://a.example.com/",
                "document.domain = 'a.example.com';",
            );
        }
        e.take_frame_requests();
        let child = crate::child_frames(&mut e)[0];
        e.create_sandboxed_window(
            child,
            "https://a.example.com/committed",
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            false,
            None,
        )
        .expect("committed");
        run_in(
            &mut e,
            child,
            "https://a.example.com/committed",
            "window.__seen = String(window.__marker);",
        );
        let mut res = Vec::new();
        e.execute_webdriver_script(child, 1, "return window.__seen;", &[], false)
            .expect("wd");
        res.extend(e.take_webdriver_results());
        let got = match res.pop().unwrap().1.unwrap() {
            dom_api::WebDriverValue::String(s) => s,
            other => panic!("unexpected {other:?}"),
        };
        if set_domain {
            assert_eq!(
                got, "undefined",
                "initial about:blank Window must NOT be reused when document.domain was set"
            );
        } else {
            assert_eq!(
                got, "initial",
                "initial about:blank Window should be reused when same origin-domain"
            );
        }
    }
}

#[test]
fn same_origin_domain_checks_in_javascript_url_fragment_load_and_is_input_pending() {
    struct TargetMonitor(NodeId);
    impl InputMonitor for TargetMonitor {
        fn pending_input(&self, include_continuous: bool) -> Vec<PendingInput> {
            if include_continuous {
                vec![PendingInput::Document(self.0)]
            } else {
                Vec::new()
            }
        }
    }

    let mut engine = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    let (child_frame, child_doc) = add_child(
        &mut engine,
        "https://a.example.com/",
        "f0",
        "https://b.example.com/page",
        SandboxFlags::NONE,
        false,
        false,
    );
    let child_doc_id = engine.dom_mut().read(|cx| cx.node_id(child_doc.get(cx.gc)));
    engine.set_input_monitor(Box::new(TargetMonitor(child_doc_id)));

    // Mark child as completely loaded so `navigate_child_to_fragment` checks
    // `same_origin_domain` for scheduling the cross-origin `OwnerLoad` timer.
    engine.dom_mut().mutate(|cx| {
        cx.set_completely_loaded(child_doc.get(cx.gc));
    });

    // 1. Before relaxing domain:
    //    - `isInputPending` cannot see cross-origin child target (`false`).
    //    - `location.href = 'javascript:...'` on child throws `SecurityError` and does not run.
    //    - `navigate_child_to_fragment` schedules an `OwnerLoad` timer.
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(navigator.scheduling.isInputPending({ includeContinuous: true }),
                  errorName(() => { f0.contentWindow.location.href = 'javascript:parent.log.push(\"before\")'; }));",
    );
    while engine.run_due_tasks() {}

    run_top(
        &mut engine,
        "https://a.example.com/",
        "f0.src = 'https://b.example.com/page#one';",
    );
    assert!(
        engine.until_next_timer().is_some(),
        "cross-origin fragment navigation should queue OwnerLoad timer"
    );

    // 2. Both relax to `example.com`:
    //    - `isInputPending` now returns `true`.
    //    - `location.href = 'javascript:...'` on child IS now allowed and executes in a task.
    run_top(
        &mut engine,
        "https://a.example.com/",
        "document.domain = 'example.com';",
    );
    run_in(
        &mut engine,
        child_frame,
        "https://b.example.com/page",
        "document.domain = 'example.com';",
    );
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(navigator.scheduling.isInputPending({ includeContinuous: true }),
                  errorName(() => { f0.contentWindow.location.href = 'javascript:parent.log.push(\"ran-js\")'; }));",
    );
    while engine.run_due_tasks() {}
    assert_eq!(
        log(&mut engine),
        "false / SecurityError / true / ok / ran-js"
    );
    drop(child_doc);

    // Separate fresh engine with no prior timer: once both frames share
    // `document.domain = 'example.com'`, fragment navigation queues NO OwnerLoad timer.
    let mut relaxed = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    let (r_child, r_doc) = add_child(
        &mut relaxed,
        "https://a.example.com/",
        "f0",
        "https://b.example.com/page",
        SandboxFlags::NONE,
        false,
        false,
    );
    relaxed.dom_mut().mutate(|cx| {
        cx.set_completely_loaded(r_doc.get(cx.gc));
    });
    run_top(
        &mut relaxed,
        "https://a.example.com/",
        "document.domain = 'example.com';",
    );
    run_in(
        &mut relaxed,
        r_child,
        "https://b.example.com/page",
        "document.domain = 'example.com';",
    );
    assert!(relaxed.until_next_timer().is_none());
    run_top(
        &mut relaxed,
        "https://a.example.com/",
        "f0.src = 'https://b.example.com/page#two';",
    );
    assert!(
        relaxed.until_next_timer().is_none(),
        "same origin-domain fragment navigation must not queue OwnerLoad timer"
    );
    drop(r_doc);
}

#[test]
fn wasm_module_structured_clone_and_agent_cluster_isolation() {
    // Valid minimal wasm module exporting `add(i32, i32) -> i32`.
    let wasm_init = "
        const wasmBytes = new Uint8Array([
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,
            0x03, 0x02, 0x01, 0x00,
            0x07, 0x07, 0x01, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00,
            0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
        ]);
        const wasmMod = new WebAssembly.Module(wasmBytes);
    ";

    // Site-keyed parent with:
    // - fSite (`b.example.com`, oac=false) => SAME agent cluster (succeeds!)
    // - fOac (`c.example.com`, oac=true) => DIFFERENT agent cluster (`messageerror`!)
    // - fOpaque (sandboxed `SandboxFlags::ORIGIN`, oac=true) => DIFFERENT agent cluster (`messageerror`!)
    let mut engine = setup_top("https://a.example.com/", SandboxFlags::NONE, false, false);
    let (site_child, _) = add_child(
        &mut engine,
        "https://a.example.com/",
        "fSite",
        "https://b.example.com/",
        SandboxFlags::NONE,
        false,
        false,
    );
    let (oac_child, _) = add_child(
        &mut engine,
        "https://a.example.com/",
        "fOac",
        "https://c.example.com/",
        SandboxFlags::NONE,
        false,
        true,
    );
    let (opaque_child, _) = add_child(
        &mut engine,
        "https://a.example.com/",
        "fOpaque",
        "https://a.example.com/sand",
        SandboxFlags::ORIGIN,
        false,
        true,
    );

    // Local `structuredClone` works without crossOriginIsolated; `history.pushState`
    // (storage serialization) throws `DataCloneError`.
    run_top(
        &mut engine,
        "https://a.example.com/",
        &format!(
            "{wasm_init}
             const cloned = structuredClone(wasmMod);
             const inst = new WebAssembly.Instance(cloned);
             log.push(cloned instanceof WebAssembly.Module, cloned !== wasmMod, inst.exports.add(19, 23));
             log.push(error(() => history.pushState(wasmMod, '')));"
        ),
    );
    assert_eq!(
        log(&mut engine),
        "true / true / 42 / DataCloneError:A WebAssembly.Module can not be serialized for storage."
    );

    // Install `message` and `messageerror` listeners in each child frame.
    for (frame, url, label) in [
        (site_child, "https://b.example.com/", "site"),
        (oac_child, "https://c.example.com/", "oac"),
        (opaque_child, "https://a.example.com/sand", "opaque"),
    ] {
        run_in(
            &mut engine,
            frame,
            url,
            &format!(
                "window.addEventListener('message', e => {{
                     const inst = new WebAssembly.Instance(e.data);
                     parent.postMessage('{label}:ok:' + inst.exports.add(20, 22), '*');
                 }});
                 window.addEventListener('messageerror', () => {{
                     parent.postMessage('{label}:messageerror', '*');
                 }});"
            ),
        );
    }
    run_top(
        &mut engine,
        "https://a.example.com/",
        "const replies = {};
         window.addEventListener('message', e => {
             const [k, ...rest] = String(e.data).split(':');
             replies[k] = rest.join(':');
         });
         fSite.contentWindow.postMessage(wasmMod, '*');
         fOac.contentWindow.postMessage(wasmMod, '*');
         fOpaque.contentWindow.postMessage(wasmMod, '*');",
    );
    while engine.run_due_tasks() {}
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(replies.site, replies.oac, replies.opaque);",
    );
    assert_eq!(
        log(&mut engine),
        "ok:42 / messageerror / messageerror",
        "WebAssembly.Module must succeed within the same site-keyed agent cluster and fire messageerror across clusters"
    );

    // Also verify MessagePort respects agent-cluster lock.
    run_in(
        &mut engine,
        site_child,
        "https://b.example.com/",
        "window.addEventListener('message', e => {
             if (e.ports && e.ports[0]) {
                 const p = e.ports[0];
                 p.onmessage = ev => parent.postMessage('port:' + new WebAssembly.Instance(ev.data).exports.add(3, 4), '*');
                 p.onmessageerror = () => parent.postMessage('port:err', '*');
             }
         });",
    );
    run_top(
        &mut engine,
        "https://a.example.com/",
        "const ch = new MessageChannel();
         fSite.contentWindow.postMessage('init', '*', [ch.port2]);
         ch.port1.postMessage(wasmMod);",
    );
    while engine.run_due_tasks() {}
    run_top(
        &mut engine,
        "https://a.example.com/",
        "log.push(replies.port);",
    );
    assert_eq!(log(&mut engine), "7");
}
