//! Subresource Integrity (W3C SRI) for Stage 1 elements and CSP3 §6.7.2.1
//! external script hash allowlisting: classic, module, and wasm `<script>`,
//! `<link rel="stylesheet">` (including `alternate stylesheet` enabled via
//! `link.disabled = false`), `<link rel="modulepreload">`, snapshotting at
//! prepare time, strongest-algorithm selection, opaque blocking, Chromium-style
//! Security console errors, and CSP external script SRI hash allowlisting.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use dom_api::document_loader::{ParseRun, script_fetched, sheet_fetched};
use dom_api::subresource::{SubresourceResponse, SubresourceResult};
use dom_api::{ClassicScript, EngineSettings, FetchOrigin, FrameId, LoadSink, ScriptEngine};

fn sri_hash(alg: webcrypto::HashAlgorithm, prefix: &str, body: &[u8]) -> String {
    let digest = webcrypto::digest(alg, body);
    format!(
        "{prefix}-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

fn sha256(body: &[u8]) -> String {
    sri_hash(webcrypto::HashAlgorithm::Sha256, "sha256", body)
}

fn sha384(body: &[u8]) -> String {
    sri_hash(webcrypto::HashAlgorithm::Sha384, "sha384", body)
}

fn sha512(body: &[u8]) -> String {
    sri_hash(webcrypto::HashAlgorithm::Sha512, "sha512", body)
}

#[derive(Debug, Clone)]
enum RecordedLoad {
    Script {
        id: u64,
        url: String,
        integrity: String,
    },
    Sheet {
        id: u64,
        url: String,
    },
    Refused(String),
}

#[derive(Default, Clone)]
struct SriSink {
    next: Rc<std::cell::Cell<u64>>,
    loads: Rc<RefCell<Vec<RecordedLoad>>>,
}

impl SriSink {
    fn alloc(&self) -> u64 {
        let id = self.next.get() + 1;
        self.next.set(id);
        id
    }

    fn take(&self) -> Vec<RecordedLoad> {
        self.loads.take()
    }
}

impl LoadSink for SriSink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn start_script_fetch(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        request: &dom::ScriptRequest,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.loads.borrow_mut().push(RecordedLoad::Script {
            id,
            url: request.url.clone(),
            integrity: request.integrity.clone(),
        });
        Some(id)
    }

    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.loads.borrow_mut().push(RecordedLoad::Sheet {
            id,
            url: url.to_owned(),
        });
        Some(id)
    }

    fn refuse_subresource(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        url: &str,
        _: dom::RefusalReason,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.loads
            .borrow_mut()
            .push(RecordedLoad::Refused(url.to_owned()));
        Some(id)
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

struct SriHarness {
    // Dropped before `engine` so no GC root outlives the DOM heap.
    _document: dom::NodeRoot,
    engine: Option<Box<dyn ScriptEngine>>,
    frame: FrameId,
    tokens: dom::TaskTokens,
    sink: SriSink,
}

impl SriHarness {
    fn new(url: &str) -> Self {
        let mut engine = dom_js::V8Engine::new(EngineSettings { web_tests: true });
        let tokens = dom::TaskTokens::new();
        engine.dom_mut().set_task_waker(tokens.waker());
        let page = engine.create_page();
        let local = dom_api::new_frame_token();
        let frame = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
        let document = engine
            .create_window(frame, url, Instant::now())
            .expect("window");
        let sink = SriSink::default();
        engine
            .local_root(frame)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                load_sink: Some(Box::new(sink.clone())),
                ..Default::default()
            });
        let mut harness = Self {
            engine: Some(Box::new(engine)),
            frame,
            tokens,
            sink,
            _document: document,
        };
        harness.run(
            "var log = [];
             var html = document.appendChild(document.createElement('html'));
             html.appendChild(document.createElement('head'));
             html.appendChild(document.createElement('body'));",
        );
        harness
    }

    fn engine(&mut self) -> &mut dyn ScriptEngine {
        self.engine.as_deref_mut().expect("engine present")
    }

    fn run(&mut self, source: &str) {
        let frame = self.frame;
        self.engine().run_classic_script(
            frame,
            &ClassicScript {
                source,
                url: "https://example.test/page.html",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        self.flush_fetches();
    }

    fn flush_fetches(&mut self) {
        let frame = self.frame;
        self.engine().perform_microtask_checkpoint();
        if let Some(mut lr) = self.engine().local_root(frame) {
            lr.send_script_fetches();
            lr.send_sheet_fetches();
        }
    }

    fn run_tasks(&mut self) {
        loop {
            let due = self.tokens.take_due();
            if due.is_empty() {
                break;
            }
            for task in due {
                self.engine().run_dom_task(task);
                self.flush_fetches();
            }
        }
    }

    fn log(&mut self) -> String {
        self.run("testRunner.reportHarnessResults(log.splice(0).join('|'));");
        self.engine()
            .take_harness_results()
            .expect("harness results")
    }

    fn security_console(&mut self) -> Vec<String> {
        self.engine()
            .dom_mut()
            .take_console_notes()
            .into_iter()
            .filter(|note| {
                note.source == dom::ConsoleSource::Security
                    && note.level == dom::ConsoleLevel::Error
            })
            .map(|note| note.text)
            .collect()
    }

    fn deliver_script(
        &mut self,
        request_id: u64,
        url: &str,
        content_type: &str,
        body: &[u8],
        opaque: bool,
    ) {
        let frame = self.frame;
        let run = ParseRun {
            budget: &|_| Duration::from_secs(1),
            after_script: Duration::from_secs(1),
            slice: 4096,
            input_waits: &|| false,
        };
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            url,
            status: 200,
            mime_type: content_type,
            charset: None,
            nosniff: false,
            opaque,
            referrer_policy: None,
            body,
            fresh_until: None,
        });
        let engine = self.engine.take().expect("engine");
        let (handled, engine) = script_fetched(
            engine,
            request_id,
            &result,
            Some((frame, encoding_rs::UTF_8)),
            &run,
        );
        self.engine = Some(engine);
        assert!(handled, "script request {request_id} should be handled");
        self.run_tasks();
    }

    fn deliver_sheet(&mut self, request_id: u64, url: &str, body: &[u8], opaque: bool) {
        let frame = self.frame;
        let run = ParseRun {
            budget: &|_| Duration::from_secs(1),
            after_script: Duration::from_secs(1),
            slice: 4096,
            input_waits: &|| false,
        };
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            url,
            status: 200,
            mime_type: "text/css",
            charset: None,
            nosniff: false,
            opaque,
            referrer_policy: None,
            body,
            fresh_until: None,
        });
        let engine = self.engine.take().expect("engine");
        let (handled, _, engine) = sheet_fetched(
            engine,
            request_id,
            &result,
            Some((frame, encoding_rs::UTF_8)),
            false,
            &run,
        );
        self.engine = Some(engine);
        assert!(handled, "sheet request {request_id} should be handled");
        self.run_tasks();
    }
}

/// Classic `<script>` SRI: SHA-256/384/512 matching, mismatch blocking with
/// Security console error, opaque blocking, unknown-algorithm fallback,
/// strongest-algorithm precedence, base64url / missing padding / `?options`,
/// short & `1 mod 4` unmatchable tokens, inline ignore, and snapshotting at
/// prepare time.
#[test]
fn classic_script_sri_verification_and_snapshotting() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let ok_js = b"log.push('ok');";
    let ok256 = sha256(ok_js);
    let ok384 = sha384(ok_js);
    let ok512 = sha512(ok_js);
    let bad256 = sha256(b"other");
    let bad512 = sha512(b"other");
    let ok512_url_nopad = ok512
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_owned();

    h.run(&format!(
        "function add(name, integrity, after) {{
             const s = document.createElement('script');
             s.async = false;
             s.src = name + '.js';
             if (integrity !== null) s.setAttribute('integrity', integrity);
             s.onload = () => log.push('load:' + name);
             s.onerror = () => log.push('error:' + name);
             document.body.appendChild(s);
             if (after === null) s.removeAttribute('integrity');
             else if (after !== undefined) s.setAttribute('integrity', after);
         }}
         // Inline script ignores integrity.
         const inline = document.createElement('script');
         inline.setAttribute('integrity', '{bad256}');
         inline.text = \"log.push('inline')\";
         document.body.appendChild(inline);

         add('ok256', '{ok256}', undefined);
         add('ok384', '{ok384}?foo=bar?baz=1', undefined);
         add('ok512url', 'SHA512-' + '{ok512_url_nopad}'.slice(7), undefined);
         add('strong_wins', '{bad256} {ok384}', undefined);
         add('strong_fails', '{ok256} {bad512}', undefined);
         add('equal_any', '{bad512} {ok512}', undefined);
         add('mismatch', '{bad256}', undefined);
         add('opaque_blocked', '{ok256}', undefined);
         add('opaque_unknown', 'foo666-abc sha-256-xyz', undefined);
         add('mod1_fails', 'sha256-a', undefined);
         add('short_fails', 'sha384-doesnotmatch', undefined);
         add('mutated_after_good', '{ok256}', '{bad256}');
         add('removed_after_bad', '{bad256}', null);"
    ));

    let loads = h.sink.take();
    assert_eq!(loads.len(), 13, "{loads:#?}");

    for load in loads {
        let RecordedLoad::Script { id, url, .. } = load else {
            panic!("expected script load: {load:?}");
        };
        let opaque = url.contains("opaque_");
        h.deliver_script(id, &url, "text/javascript", ok_js, opaque);
    }

    assert_eq!(
        h.log(),
        [
            "inline",
            "ok",
            "load:ok256",
            "ok",
            "load:ok384",
            "ok",
            "load:ok512url",
            "ok",
            "load:strong_wins",
            "error:strong_fails",
            "ok",
            "load:equal_any",
            "error:mismatch",
            "error:opaque_blocked",
            "ok",
            "load:opaque_unknown",
            "error:mod1_fails",
            "error:short_fails",
            "ok",
            "load:mutated_after_good",
            "error:removed_after_bad",
        ]
        .join("|")
    );

    let notes = h.security_console();
    assert_eq!(notes.len(), 6, "{notes:#?}");
    assert!(
        notes
            .iter()
            .any(|m| m.contains("strong_fails.js") && m.contains("SHA-512")),
        "{notes:#?}"
    );
    assert!(
        notes
            .iter()
            .any(|m| m.contains("mismatch.js") && m.contains("Failed to find a valid digest")),
        "{notes:#?}"
    );
    assert!(
        notes.iter().any(|m| m.contains("opaque_blocked.js")
            && m.contains("requires the request to be CORS enabled")),
        "{notes:#?}"
    );
    assert!(
        notes
            .iter()
            .any(|m| m.contains("removed_after_bad.js")
                && m.contains("Failed to find a valid digest")),
        "{notes:#?}"
    );
}

/// Module `<script type="module">` SRI verifies only the top-level module
/// fetched for the element, not static import descendants or dynamic `import()`;
/// inline modules ignore `integrity`; a mismatched root fails without fetching
/// descendants.
#[test]
fn module_script_sri_verifies_root_only_and_not_descendants_or_dynamic_import() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let root_src = b"import './dep.mjs'; import('./dyn.mjs'); log.push('root');";
    let dep_src = b"log.push('dep');";
    let dyn_src = b"log.push('dyn');";
    let root_hash = sha384(root_src);
    let bad_hash = sha384(b"wrong");

    h.run(&format!(
        "const inline = document.createElement('script');
         inline.type = 'module';
         inline.setAttribute('integrity', '{bad_hash}');
         inline.text = \"log.push('inline-mod')\";
         document.body.appendChild(inline);

         const good = document.createElement('script');
         good.type = 'module';
         good.src = 'root.mjs';
         good.setAttribute('integrity', '{root_hash}');
         good.onload = () => log.push('load:good');
         good.onerror = () => log.push('error:good');
         document.body.appendChild(good);

         const bad = document.createElement('script');
         bad.type = 'module';
         bad.src = 'bad.mjs';
         bad.setAttribute('integrity', '{bad_hash}');
         bad.onload = () => log.push('load:bad');
         bad.onerror = () => log.push('error:bad');
         document.body.appendChild(bad);"
    ));

    let loads = h.sink.take();
    assert_eq!(loads.len(), 2, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, integrity, ..
        } = load
        else {
            panic!("expected module load: {load:?}");
        };
        if url.ends_with("root.mjs") {
            assert_eq!(integrity, root_hash);
            h.deliver_script(id, &url, "text/javascript", root_src, false);
        } else {
            assert_eq!(integrity, bad_hash);
            h.deliver_script(id, &url, "text/javascript", root_src, false);
        }
    }

    // Descendant static import `dep.mjs` must be fetched with empty integrity.
    let dep_loads = h.sink.take();
    assert_eq!(dep_loads.len(), 1, "{dep_loads:#?}");
    let RecordedLoad::Script {
        id: dep_id,
        url: dep_url,
        integrity: dep_integrity,
    } = &dep_loads[0]
    else {
        panic!("expected dep.mjs load");
    };
    assert!(dep_url.ends_with("dep.mjs"), "{dep_url}");
    assert!(
        dep_integrity.is_empty(),
        "descendant must not inherit root integrity: {dep_integrity:?}"
    );
    h.deliver_script(*dep_id, dep_url, "text/javascript", dep_src, false);

    // Dynamic `import('./dyn.mjs')` triggered by `root.mjs` must also have empty integrity.
    let dyn_loads = h.sink.take();
    assert_eq!(dyn_loads.len(), 1, "{dyn_loads:#?}");
    let RecordedLoad::Script {
        id: dyn_id,
        url: dyn_url,
        integrity: dyn_integrity,
    } = &dyn_loads[0]
    else {
        panic!("expected dyn.mjs load");
    };
    assert!(dyn_url.ends_with("dyn.mjs"), "{dyn_url}");
    assert!(
        dyn_integrity.is_empty(),
        "dynamic import must not inherit root integrity: {dyn_integrity:?}"
    );
    h.deliver_script(*dyn_id, dyn_url, "text/javascript", dyn_src, false);

    let out = h.log();
    assert!(out.contains("inline-mod"), "{out}");
    assert!(out.contains("error:bad"), "{out}");
    assert!(out.contains("dep|root|load:good"), "{out}");
    assert!(out.contains("dyn"), "{out}");

    let notes = h.security_console();
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert!(notes[0].contains("bad.mjs"), "{notes:#?}");
}

/// `<link rel="modulepreload">` verifies SRI, does NOT poison the module map on
/// failure so a later `<script type="module">` succeeds, and re-runs when the
/// `integrity` attribute changes while connected.
#[test]
fn modulepreload_sri_failure_does_not_poison_module_map() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let mod_src = b"log.push('mod-ran');";
    let good_hash = sha256(mod_src);
    let bad_hash = sha256(b"different");

    h.run(&format!(
        "window.l = document.createElement('link');
         l.rel = 'modulepreload';
         l.href = 'shared.mjs';
         l.setAttribute('integrity', '{bad_hash}');
         l.onload = () => log.push('preload-load');
         l.onerror = () => log.push('preload-error');
         document.head.appendChild(l);"
    ));

    let loads = h.sink.take();
    assert_eq!(loads.len(), 1, "{loads:#?}");
    let RecordedLoad::Script {
        id, url, integrity, ..
    } = &loads[0]
    else {
        panic!("expected preload load");
    };
    assert_eq!(integrity, &bad_hash);
    h.deliver_script(*id, url, "text/javascript", mod_src, false);
    assert_eq!(h.log(), "preload-error");
    assert_eq!(h.security_console().len(), 1);

    // Updating `integrity` attribute on connected `<link rel=modulepreload>`
    // triggers a fresh preload (W3C HTML link attribute change steps).
    h.run(&format!("l.setAttribute('integrity', '{good_hash}');"));
    let retry_loads = h.sink.take();
    assert_eq!(retry_loads.len(), 1, "{retry_loads:#?}");
    let RecordedLoad::Script {
        id, url, integrity, ..
    } = &retry_loads[0]
    else {
        panic!("expected retry preload load");
    };
    assert_eq!(integrity, &good_hash);
    h.deliver_script(*id, url, "text/javascript", mod_src, false);
    assert_eq!(h.log(), "preload-load");
    assert!(h.security_console().is_empty());

    // Subsequent `<script type="module">` reuses the cached module map entry.
    h.run(
        "const s = document.createElement('script');
         s.type = 'module';
         s.src = 'shared.mjs';
         s.onload = () => log.push('script-load');
         document.body.appendChild(s);",
    );
    assert!(h.sink.take().is_empty(), "should reuse preloaded module");
    h.run_tasks();
    assert_eq!(h.log(), "mod-ran|script-load");
}

/// `<link rel="stylesheet">` SRI: valid hash populates `link.sheet` and fires
/// `load`; mismatch and opaque block with empty sheet, `error` event, and
/// Security console error; `rel="alternate stylesheet" disabled` enabled via
/// `link.disabled = false` sets `link_explicitly_enabled` and fetches.
#[test]
fn stylesheet_sri_and_alternate_explicitly_enabled() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let css = b"body { color: rgb(255, 0, 0); }";
    let good_hash = sha256(css);
    let bad_hash = sha256(b"body { color: blue; }");

    h.run(&format!(
        "function addLink(id, href, integrity, extra) {{
             const l = document.createElement('link');
             l.id = id;
             l.rel = extra?.rel || 'stylesheet';
             if (extra?.disabled) l.setAttribute('disabled', '');
             if (extra?.title) l.title = extra.title;
             l.href = href;
             l.setAttribute('integrity', integrity);
             l.onload = () => log.push('load:' + id + ':' + rulesCount(l));
             l.onerror = () => log.push('error:' + id + ':' + rulesCount(l));
             document.head.appendChild(l);
             return l;
         }}
         function rulesCount(l) {{
             try {{ return l.sheet.cssRules.length; }} catch (e) {{ return e.name; }}
         }}
         addLink('ok', 'ok.css', '{good_hash}');
         addLink('bad', 'bad.css', '{bad_hash}');
         addLink('opaque', 'opaque.css', '{good_hash}');
         const alt = addLink('alt', 'alt.css', '{good_hash}', {{
             rel: 'alternate stylesheet',
             title: 'alt',
             disabled: true,
         }});
         alt.disabled = false;"
    ));

    // Check `link_explicitly_enabled` flag on `alt`.
    let doc = h._document.clone();
    let alt_enabled = h.engine().dom_mut().read(|cx| {
        let doc = doc.get(cx.gc);
        let alt = cx.element_by_id(doc, "alt").expect("alt link");
        cx.link_explicitly_enabled(alt)
    });
    assert!(alt_enabled, "link.disabled = false sets explicitly_enabled");

    let loads = h.sink.take();
    assert_eq!(loads.len(), 4, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Sheet { id, url } = load else {
            panic!("expected sheet load: {load:?}");
        };
        let opaque = url.ends_with("opaque.css");
        h.deliver_sheet(id, &url, css, opaque);
    }

    assert_eq!(
        h.log(),
        "load:ok:1|error:bad:0|error:opaque:SecurityError|load:alt:1"
    );

    let notes = h.security_console();
    assert_eq!(notes.len(), 2, "{notes:#?}");
    assert!(notes.iter().any(|m| m.contains("bad.css")));
    assert!(notes.iter().any(|m| m.contains("opaque.css")));

    // Disabling `alt` clears `link_explicitly_enabled`.
    h.run("document.getElementById('alt').disabled = true;");
    let alt_enabled = h.engine().dom_mut().read(|cx| {
        let doc = doc.get(cx.gc);
        let alt = cx.element_by_id(doc, "alt").expect("alt link");
        cx.link_explicitly_enabled(alt)
    });
    assert!(
        !alt_enabled,
        "link.disabled = true clears explicitly_enabled"
    );
}

/// Wasm `<script type="application/wasm">` SRI passes matching bytes and
/// rejects mismatched bytes with a Security console error.
#[test]
fn wasm_script_sri_verification() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let wasm_bytes = b"\0asm\x01\0\0\0";
    let good_hash = sha256(wasm_bytes);
    let bad_hash = sha256(b"\0asm\x02\0\0\0");

    let doc = h._document.clone();
    h.engine().dom_mut().mutate(|cx| {
        let document = doc.get(cx.gc);
        let body = cx.first_child(cx.first_child(document).unwrap()).unwrap();
        for (name, integrity) in [("ok.wasm", &good_hash), ("bad.wasm", &bad_hash)] {
            let s = cx.create_element(document, dom::QualName::html("script"));
            cx.set_attribute(s, "type", "application/wasm");
            cx.set_attribute(s, "src", name);
            cx.set_attribute(s, "integrity", integrity);
            cx.append_child(body, s).unwrap();
            let req = dom::ScriptRequest {
                url: format!("https://example.test/{name}"),
                cors: None,
                charset: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                metadata: Default::default(),
                integrity: integrity.clone(),
                module: None,
            };
            cx.queue_parser_script(s, req, true, false);
        }
    });
    h.flush_fetches();

    let loads = h.sink.take();
    assert_eq!(loads.len(), 2, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script { id, url, .. } = load else {
            panic!("expected wasm script load: {load:?}");
        };
        h.deliver_script(id, &url, "application/wasm", wasm_bytes, false);
    }

    let notes = h.security_console();
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert!(notes[0].contains("bad.wasm"), "{notes:#?}");
    assert!(
        notes[0].contains("Failed to find a valid digest"),
        "{notes:#?}"
    );
}

/// CSP3 §6.7.2.1 external script SRI hash allowlisting:
/// - `script-src 'sha256-...'` / `default-src` / `'strict-dynamic'` allow
///   external classic/module/modulepreload scripts when every parsed SRI hash
///   is in the directive's hash list (ignoring unsupported algorithms),
/// - partial mismatch or empty integrity is refused,
/// - `SentScript.metadata.integrity` is preserved for redirect re-checks,
/// - `<link rel="stylesheet">` is NOT allowlisted by `style-src` hashes.
#[test]
fn csp_external_script_sri_hash_allowlisting_and_stylesheet_exclusion() {
    let mut h = SriHarness::new("https://example.test/page.html");
    let h1 = sha256(b"one");
    let h2 = sha384(b"two");
    let h3 = sha256(b"three");

    h.run(&format!(
        "const m = document.createElement('meta');
         m.httpEquiv = 'Content-Security-Policy';
         m.content = \"script-src '{h1}' '{h2}'; style-src '{h1}'\";
         document.head.appendChild(m);

         function addScript(name, integrity, type) {{
             const s = document.createElement('script');
             if (type) s.type = type;
             s.src = 'https://other.test/' + name;
             if (integrity) s.setAttribute('integrity', integrity);
             document.body.appendChild(s);
         }}

         addScript('single.js', '{h1}');
         addScript('upper.js', 'SHA256-' + '{h1}'.slice(7));
         addScript('multi.js', '{h1} {h2}');
         addScript('plus_unknown.js', '{h1} foo666-deadbeef');
         addScript('partial_bad.js', '{h1} {h3}');
         addScript('wrong.js', '{h3}');
         addScript('empty.js', '');
         addScript('mod_ok.mjs', '{h2}', 'module');

         const mp = document.createElement('link');
         mp.rel = 'modulepreload';
         mp.href = 'https://other.test/preload_ok.mjs';
         mp.setAttribute('integrity', '{h1}');
         document.head.appendChild(mp);

         const css = document.createElement('link');
         css.rel = 'stylesheet';
         css.href = 'https://other.test/sheet.css';
         css.setAttribute('integrity', '{h1}');
         document.head.appendChild(css);"
    ));

    let loads = h.sink.take();
    let mut allowed = Vec::new();
    let mut refused = Vec::new();
    let mut single_id = None;
    for load in loads {
        match load {
            RecordedLoad::Script { id, url, .. } => {
                if url.ends_with("single.js") {
                    single_id = Some(id);
                }
                allowed.push(url);
            }
            RecordedLoad::Sheet { url, .. } => allowed.push(url),
            RecordedLoad::Refused(url) => refused.push(url),
        }
    }
    allowed.sort();
    refused.sort();
    assert_eq!(
        allowed,
        [
            "https://other.test/mod_ok.mjs",
            "https://other.test/multi.js",
            "https://other.test/plus_unknown.js",
            "https://other.test/preload_ok.mjs",
            "https://other.test/single.js",
            "https://other.test/upper.js",
        ]
    );
    assert_eq!(
        refused,
        [
            "https://other.test/empty.js",
            "https://other.test/partial_bad.js",
            "https://other.test/sheet.css",
            "https://other.test/wrong.js",
        ]
    );

    // Redirect preservation: `SentScript.metadata.integrity` retains the parsed
    // hash list for CSP checks on redirects.
    let single_id = single_id.expect("single.js request id");
    let sent = h
        .engine()
        .dom_mut()
        .sent_request(single_id)
        .expect("sent request metadata");
    assert_eq!(sent.metadata.integrity, site::sri::parse_metadata(&h1));
}

/// `fetch()` SRI in Window: SHA-256/384/512, strongest algorithm precedence,
/// base64url / missing padding / `?options`, `Request` object inheritance and
/// `init` override, mismatch blocking + Security console error, opaque and
/// opaque-redirect blocking, 204 null-body rejection vs 200 empty-body match,
/// 404 matching body resolution, fail-closed cancellation on unexpected
/// streaming body, keepalive quota release on SRI failure, and `AbortSignal`.
#[test]
fn fetch_sri_in_window_verifies_body_and_handles_edge_cases() {
    use std::sync::Arc;

    use dom_api::{FetchedResponse, FetchedResponseBody, StreamPullResult, StreamSink};
    use protocol::network::ResponseTainting;

    #[derive(Default)]
    struct CancelTracker(Rc<RefCell<Vec<u64>>>);
    impl StreamSink for CancelTracker {
        fn pull_fetch_stream(&self, _: u64, _: usize) -> StreamPullResult {
            StreamPullResult::Pending
        }
        fn cancel_fetch_stream(&self, stream_id: u64) {
            self.0.borrow_mut().push(stream_id);
        }
    }

    let mut page = crate::history::Page::new("https://example.test/page.html");
    let sink = crate::fetch::Sink::on(&mut page);
    let cancelled = Rc::new(RefCell::new(Vec::new()));
    page.engine
        .set_stream_sink(Box::new(CancelTracker(Rc::clone(&cancelled))));

    let payload = b"hello fetch sri";
    let ok256 = sha256(payload);
    let ok384 = sha384(payload);
    let ok512 = sha512(payload);
    let bad256 = sha256(b"tampered");
    let bad512 = sha512(b"tampered");
    let empty256 = sha256(b"");
    let ok512_url_nopad = ok512
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_owned();

    page.eval(&format!(
        "var results = [];
         function track(name, p) {{
             p.then(
                 r => r.text().then(t => results.push(name + ':ok:' + r.status + ':' + r.type + ':' + t)),
                 e => results.push(name + ':err:' + e.name + ':' + e.message)
             );
         }}
         track('ok256', fetch('https://example.test/ok256', {{ integrity: '{ok256}' }}));
         track('ok384_opts', fetch('https://example.test/ok384', {{ integrity: '{ok384}?k=v' }}));
         track('ok512_url', fetch('https://example.test/ok512', {{ integrity: '{ok512_url_nopad}' }}));
         track('strong_wins', fetch('https://example.test/strong', {{ integrity: '{bad256} {ok384}' }}));
         track('strong_fails', fetch('https://example.test/strong_bad', {{ integrity: '{ok256} {bad512}' }}));
         track('mismatch', fetch('https://example.test/mismatch', {{ integrity: '{bad256}' }}));
         const req = new Request('https://example.test/from_req', {{ integrity: '{ok256}' }});
         track('from_req', fetch(req));
         const req2 = new Request('https://example.test/override_req', {{ integrity: '{bad256}' }});
         track('override_req', fetch(req2, {{ integrity: '' }}));
         track('opaque_bad', fetch('https://other.test/opaque_bad', {{ mode: 'no-cors', integrity: '{ok256}' }}));
         track('opaque_unknown', fetch('https://other.test/opaque_unknown', {{ mode: 'no-cors', integrity: 'foo666-abc' }}));
         track('redirect_manual', fetch('https://example.test/redir', {{ redirect: 'manual', integrity: '{ok256}' }}));
         track('null_204', fetch('https://example.test/empty204', {{ integrity: '{empty256}' }}));
         track('empty_200', fetch('https://example.test/empty200', {{ integrity: '{empty256}' }}));
         track('not_found_404', fetch('https://example.test/404', {{ integrity: '{ok256}' }}));
         track('stream_closed', fetch('https://example.test/stream', {{ integrity: '{ok256}' }}));
         const ac = new AbortController();
         track('aborted', fetch('https://example.test/aborted', {{ integrity: '{ok256}', signal: ac.signal }}));
         ac.abort('stop-now');
         0"
    ));

    let sent = sink.take();
    let mut fetch_reqs = Vec::new();
    let mut cancelled_reqs = Vec::new();
    for item in sent {
        match item {
            crate::fetch::Sent::Fetch(req, _) => fetch_reqs.push(req),
            crate::fetch::Sent::Cancel(id) => cancelled_reqs.push(id),
            other => panic!("unexpected load: {other:?}"),
        }
    }
    assert_eq!(fetch_reqs.len(), 16, "{fetch_reqs:#?}");
    assert_eq!(cancelled_reqs.len(), 1, "aborted fetch must be cancelled");

    let inline = |url: &str, tainting, status, bytes: &[u8]| FetchedResponse {
        tainting,
        url: url.to_owned(),
        redirected: false,
        status,
        status_text: "OK".to_owned(),
        headers: Vec::new(),
        body: FetchedResponseBody::Inline(Arc::from(bytes)),
    };

    for req in &fetch_reqs {
        let resp = if req.url.ends_with("/opaque_bad") || req.url.ends_with("/opaque_unknown") {
            inline(&req.url, ResponseTainting::Opaque, 200, payload)
        } else if req.url.ends_with("/redir") {
            // Matching body bytes ensure rejection comes from the opaque-redirect
            // eligibility check rather than a digest mismatch.
            inline(&req.url, ResponseTainting::Basic, 302, payload)
        } else if req.url.ends_with("/empty204") {
            inline(&req.url, ResponseTainting::Basic, 204, b"")
        } else if req.url.ends_with("/empty200") {
            inline(&req.url, ResponseTainting::Basic, 200, b"")
        } else if req.url.ends_with("/404") {
            inline(&req.url, ResponseTainting::Basic, 404, payload)
        } else if req.url.ends_with("/stream") {
            FetchedResponse {
                tainting: ResponseTainting::Basic,
                url: req.url.clone(),
                redirected: false,
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
                body: FetchedResponseBody::Stream(999),
            }
        } else {
            inline(&req.url, ResponseTainting::Basic, 200, payload)
        };
        page.engine.fetch_response(req.id, Ok(resp));
    }
    page.engine.perform_microtask_checkpoint();

    assert_eq!(
        *cancelled.borrow(),
        [999],
        "unexpected streaming response with valid SRI must fail closed and cancel stream"
    );

    let out = page.value("results.join('|')");
    for expected in [
        "ok256:ok:200:basic:hello fetch sri",
        "ok384_opts:ok:200:basic:hello fetch sri",
        "ok512_url:ok:200:basic:hello fetch sri",
        "strong_wins:ok:200:basic:hello fetch sri",
        "strong_fails:err:TypeError:Failed to fetch",
        "mismatch:err:TypeError:Failed to fetch",
        "from_req:ok:200:basic:hello fetch sri",
        "override_req:ok:200:basic:hello fetch sri",
        "opaque_bad:err:TypeError:Failed to fetch",
        "opaque_unknown:ok:0:opaque:",
        "redirect_manual:err:TypeError:Failed to fetch",
        "null_204:err:TypeError:Failed to fetch",
        "empty_200:ok:200:basic:",
        "not_found_404:ok:404:basic:hello fetch sri",
        "stream_closed:err:TypeError:Failed to fetch",
        "aborted:err:undefined:undefined",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in {out}");
    }

    // Security console notes emitted with the window's document id.
    let top = page.engine.top_frame();
    let doc = page.engine.local_root_document(top).expect("document");
    let doc_id = page.engine.dom_mut().read(|cx| cx.node_id(doc.get(cx.gc)));
    let notes: Vec<_> = page
        .engine
        .dom_mut()
        .take_console_notes()
        .into_iter()
        .filter(|n| n.source == dom::ConsoleSource::Security && n.level == dom::ConsoleLevel::Error)
        .collect();
    assert_eq!(notes.len(), 6, "{notes:#?}");
    assert!(notes.iter().all(|n| n.document == Some(doc_id)));
    assert!(
        notes
            .iter()
            .any(|n| n.url.ends_with("/mismatch")
                && n.text.contains("Failed to find a valid digest"))
    );
    assert!(notes.iter().any(|n| n.url.ends_with("/opaque_bad")
        && n.text.contains("requires the request to be CORS enabled")));
    assert!(
        notes.iter().any(|n| n.url.ends_with("/redir")
            && n.text.contains("requires the request to be CORS enabled"))
    );
    assert!(notes.iter().any(|n| n.url.ends_with("/empty204")
        && n.text.contains("requires the request to be CORS enabled")));

    // Keepalive quota: a 64 KiB keepalive fetch that fails SRI releases its
    // budget immediately so a second 64 KiB keepalive fetch succeeds.
    page.eval(&format!(
        "var ka = [];
         const big = 'x'.repeat(65536);
         fetch('https://example.test/ka1', {{ method: 'POST', body: big, keepalive: true, integrity: '{bad256}' }})
             .catch(e => ka.push('ka1:' + e.name));
         0"
    ));
    let ka1 = match sink.take().pop().expect("ka1") {
        crate::fetch::Sent::Fetch(req, _) => req,
        other => panic!("expected ka1 fetch: {other:?}"),
    };
    page.engine.fetch_response(
        ka1.id,
        Ok(inline(&ka1.url, ResponseTainting::Basic, 200, payload)),
    );
    page.engine.perform_microtask_checkpoint();

    page.eval(&format!(
        "fetch('https://example.test/ka2', {{ method: 'POST', body: 'y'.repeat(65536), keepalive: true, integrity: '{ok256}' }})
             .then(r => ka.push('ka2:' + r.status), e => ka.push('ka2-err:' + e.message));
         0"
    ));
    let ka2 = match sink.take().pop().expect("ka2") {
        crate::fetch::Sent::Fetch(req, _) => req,
        other => panic!("expected ka2 fetch: {other:?}"),
    };
    page.engine.fetch_response(
        ka2.id,
        Ok(inline(&ka2.url, ResponseTainting::Basic, 200, payload)),
    );
    page.engine.perform_microtask_checkpoint();
    assert_eq!(page.value("ka.join('|')"), "ka1:TypeError|ka2:200");
}

/// `fetch()` SRI in DedicatedWorker and SharedWorker: matching resolves,
/// mismatch and opaque reject with `TypeError` and emit Security console
/// notes with `document: None`.
#[test]
fn fetch_sri_in_dedicated_and_shared_worker() {
    use std::sync::Arc;

    use dom_api::{FetchedResponse, FetchedResponseBody, WorkerEngine, WorkerGlobalHost};
    use protocol::network::ResponseTainting;

    #[derive(Default)]
    struct WorkerSent {
        fetches: Vec<dom::FetchRequest>,
        messages: Vec<String>,
    }

    struct WorkerSriHost(Rc<RefCell<WorkerSent>>);
    impl WorkerGlobalHost for WorkerSriHost {
        fn post_to_owner(&self, message: dom::SerializedMessage) {
            self.0
                .borrow_mut()
                .messages
                .push(format!("{:?}", message.bytes));
        }
        fn close(&self) {}
        fn report_error(&self, error: dom_api::WorkerError) {
            panic!("unexpected worker error: {error:?}");
        }
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, request: &dom::FetchRequest) {
            self.0.borrow_mut().fetches.push(request.clone());
        }
        fn refuse_fetch(&self, _: &dom::FetchRequest, _: dom::RefusalReason) {}
        fn refuse_module_fetch(&self, _: &url::Url, _: dom::RefusalReason) -> u64 {
            1
        }
        fn cancel_fetch(&self, _: u64) {}
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
        fn start_module_fetch(
            &self,
            _: &url::Url,
            _: dom::ModuleType,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            1
        }
    }

    let payload = b"worker sri payload";
    let good = sha256(payload);
    let bad = sha256(b"wrong");

    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let mut engine = dom_js::V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
        let tokens = dom::TaskTokens::new();
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                ..Default::default()
            },
            ..Default::default()
        });
        let sent = Rc::new(RefCell::new(WorkerSent::default()));
        let url = url::Url::parse("https://example.test/worker.js").unwrap();
        engine.create_global(
            dom_api::WorkerGlobalParams {
                url: url.clone(),
                origin: url.origin(),
                name: String::new(),
                time_origin: Instant::now(),
                user_agent: "Machopo/1".to_owned(),
                accept_languages: Default::default(),
                webdriver: false,
                module: false,
                cross_origin_isolated: false,
                is_secure_context: true,
                prohibits_mixed_security_contexts: true,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                referrer_policy: dom::ReferrerPolicy::Default,
                content_security_policies: Arc::from([]),
            },
            Box::new(WorkerSriHost(Rc::clone(&sent))),
        );
        engine.run_classic_script(&ClassicScript {
            source: &format!(
                "self.out = [];
                 fetch('https://example.test/ok', {{ integrity: '{good}' }})
                     .then(r => r.text())
                     .then(t => self.out.push('ok:' + t));
                 fetch('https://example.test/bad', {{ integrity: '{bad}' }})
                     .catch(e => self.out.push('bad:' + e.name));
                 fetch('https://other.test/opaque', {{ mode: 'no-cors', integrity: '{good}' }})
                     .catch(e => self.out.push('opaque:' + e.name));"
            ),
            url: "https://example.test/worker.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });

        let fetches = std::mem::take(&mut sent.borrow_mut().fetches);
        assert_eq!(fetches.len(), 3, "{kind:?}: {fetches:#?}");
        assert_eq!(fetches[0].integrity, good);
        assert_eq!(fetches[1].integrity, bad);
        assert_eq!(fetches[2].integrity, good);

        for req in fetches {
            let tainting = if req.url.ends_with("/opaque") {
                ResponseTainting::Opaque
            } else {
                ResponseTainting::Basic
            };
            engine.fetch_response(
                req.id,
                Ok(FetchedResponse {
                    tainting,
                    url: req.url,
                    redirected: false,
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                    body: FetchedResponseBody::Inline(Arc::from(&payload[..])),
                }),
            );
        }
        // `fetch_response` runs its own microtask checkpoint at the end of the
        // task; verify the settled results and Security console notes now.
        engine.run_classic_script(&ClassicScript {
            source: "if (self.out.join('|') !== 'ok:worker sri payload|bad:TypeError|opaque:TypeError') \
                     throw new Error('unexpected: ' + self.out.join('|'));",
            url: "https://example.test/worker.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });

        let notes: Vec<_> = engine
            .take_console_notes()
            .into_iter()
            .filter(|n| {
                n.source == dom::ConsoleSource::Security && n.level == dom::ConsoleLevel::Error
            })
            .collect();
        assert_eq!(notes.len(), 2, "{kind:?}: {notes:#?}");
        assert!(notes.iter().all(|n| n.document.is_none()));
        assert!(notes.iter().any(|n| n.url.ends_with("/bad")));
        assert!(notes.iter().any(|n| n.url.ends_with("/opaque")));
    }
}
