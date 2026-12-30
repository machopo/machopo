//! Import Maps (`<script type="importmap">`, Multiple Import Maps, `integrity`
//! integration across classic/module/dynamic/modulepreload scripts,
//! `HTMLScriptElement.supports("importmap")`, and `import.meta.resolve()`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use dom::{ConsoleLevel, ConsoleSource, ScriptFetch};
use dom_api::document_loader::{ParseOutcome, ParseRun, script_fetched};
use dom_api::module::FetchedModule;
use dom_api::subresource::{SubresourceResponse, SubresourceResult};
use dom_api::{
    ClassicScript, EngineSettings, FetchOrigin, FrameId, LoadSink, ScriptEngine, WorkerEngine,
    WorkerGlobalHost,
};
use site::csp::{Delivery, Disposition, Policy, SelfSource};

const BASE_URL: &str = "https://example.test/app/page.html";

fn sha256(body: &[u8]) -> String {
    let digest = webcrypto::digest(webcrypto::HashAlgorithm::Sha256, body);
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

#[derive(Debug, Clone)]
enum RecordedLoad {
    Script {
        id: u64,
        url: String,
        integrity: String,
    },
    Sheet {
        url: String,
    },
    Refused,
}

#[derive(Default, Clone)]
struct RecordingSink {
    next: Rc<Cell<u64>>,
    loads: Rc<RefCell<Vec<RecordedLoad>>>,
}

impl RecordingSink {
    fn alloc(&self) -> u64 {
        let id = self.next.get() + 1;
        self.next.set(id);
        id
    }

    fn take(&self) -> Vec<RecordedLoad> {
        self.loads.take()
    }
}

impl LoadSink for RecordingSink {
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
            url: url.to_owned(),
        });
        Some(id)
    }

    fn refuse_subresource(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        _: &str,
        _: dom::RefusalReason,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.loads.borrow_mut().push(RecordedLoad::Refused);
        Some(id)
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

/// A parsed HTML page with optional CSP headers and a recording [`LoadSink`].
struct ParsedPage {
    // Dropped before `engine` so no GC root outlives the DOM heap.
    document: dom::NodeRoot,
    engine: Option<Box<dyn ScriptEngine>>,
    frame: FrameId,
    tokens: dom::TaskTokens,
    sink: RecordingSink,
}

impl ParsedPage {
    fn new(url: &str, csp_headers: &[&str]) -> Self {
        let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
        let tokens = dom::TaskTokens::new();
        engine.dom_mut().set_task_waker(tokens.waker());
        let page = engine.create_page();
        let local = dom_api::new_frame_token();
        let frame = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
        let sink = RecordingSink::default();
        engine
            .local_root(frame)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                load_sink: Some(Box::new(sink.clone())),
                ..Default::default()
            });
        let document = engine
            .create_window(frame, url, Instant::now())
            .expect("window");
        if !csp_headers.is_empty() {
            let parsed_url = url::Url::parse(url).expect("valid url");
            let own = SelfSource::new(
                parsed_url.scheme(),
                parsed_url.host_str().unwrap_or(""),
                parsed_url.port_or_known_default(),
            );
            let policies: Arc<[Policy]> = csp_headers
                .iter()
                .map(|header| Policy::parse(header, Disposition::Enforce, Delivery::Header, &own))
                .collect();
            engine.dom_mut().mutate(|cx| {
                cx.set_document_content_security_policies(document.get(cx.gc), policies);
            });
        }
        let loader = dom_api::DocumentLoader::new(
            engine.dom_mut(),
            &document,
            false,
            "text/html",
            Some("utf-8"),
            b"",
            true,
            None,
        );
        engine.set_document_loader(frame, loader);
        Self {
            document,
            engine: Some(engine),
            frame,
            tokens,
            sink,
        }
    }

    fn load(html: &str) -> Self {
        Self::load_with_csp(BASE_URL, &[], html)
    }

    fn load_with_csp(url: &str, csp_headers: &[&str], html: &str) -> Self {
        let mut page = Self::new(url, csp_headers);
        page.body(html, true);
        page.parse();
        page.flush_fetches();
        page
    }

    fn engine(&mut self) -> &mut dyn ScriptEngine {
        self.engine.as_deref_mut().expect("engine")
    }

    fn body(&mut self, html: &str, last: bool) {
        let frame = self.frame;
        let loader = self.engine().document_loader(frame).expect("loader");
        loader.body_data(html.as_bytes(), last);
        if last {
            loader.body_ended(false);
        }
    }

    fn parse(&mut self) -> ParseOutcome {
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        loop {
            let engine = self.engine.take().expect("engine");
            let (outcome, engine) = dom_api::document_loader::parse(engine, self.frame, &run);
            self.engine = Some(engine);
            if outcome != ParseOutcome::Yielded {
                return outcome;
            }
        }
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
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        loop {
            let due = self.tokens.take_due();
            if due.is_empty() {
                break;
            }
            for task in due {
                let engine = self.engine.take().expect("engine");
                let (_, engine) = dom_api::document_loader::run_dom_task(engine, task, &run);
                self.engine = Some(engine);
                self.flush_fetches();
            }
        }
    }

    fn run(&mut self, source: &str) {
        let frame = self.frame;
        self.engine().run_classic_script(
            frame,
            &ClassicScript {
                source,
                url: BASE_URL,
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

    fn eval(&mut self, expr: &str) -> String {
        self.run(&format!("testRunner.reportHarnessResults(String({expr}));"));
        self.engine().take_harness_results().expect("reported")
    }

    fn deliver_script(&mut self, request_id: u64, url: &str, body: &[u8]) {
        let frame = self.frame;
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            url,
            status: 200,
            mime_type: "text/javascript",
            charset: None,
            nosniff: false,
            opaque: false,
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
        self.flush_fetches();
        self.run_tasks();
    }

    fn take_console_notes(&mut self) -> Vec<dom::ConsoleNote> {
        self.engine().dom_mut().take_console_notes()
    }
}

fn direct_engine() -> (crate::TestEngine, dom::NodeRoot) {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let document = engine
        .create_window(engine.top_frame(), BASE_URL, Instant::now())
        .expect("window");
    run_direct(
        &mut engine,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    (engine, document)
}

fn run_direct(engine: &mut crate::TestEngine, source: &str) {
    engine.run_classic_script(
        engine.top_frame(),
        &ClassicScript {
            source,
            url: BASE_URL,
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

fn direct_log(engine: &mut crate::TestEngine) -> String {
    run_direct(
        engine,
        "testRunner.reportHarnessResults(log.splice(0).join(' | '));",
    );
    engine.take_harness_results().expect("reported")
}

fn deliver_direct_module(
    engine: &mut crate::TestEngine,
    fetch: &ScriptFetch,
    source: Option<&str>,
) {
    let response = source.map(|source| FetchedModule {
        url: url::Url::parse(&fetch.request.url).expect("valid module url"),
        source: source.to_owned(),
        referrer_policy: None,
    });
    assert!(
        engine.module_fetched(fetch.key, response),
        "module fetch {} should be known",
        fetch.request.url
    );
}

#[test]
fn html_script_element_supports_importmap() {
    let (mut engine, _doc) = direct_engine();
    run_direct(
        &mut engine,
        "log.push(
             HTMLScriptElement.supports('classic'),
             HTMLScriptElement.supports('module'),
             HTMLScriptElement.supports('importmap'),
             HTMLScriptElement.supports('IMPORTMAP'),
             HTMLScriptElement.supports(' importmap '),
             HTMLScriptElement.supports('speculationrules'),
             HTMLScriptElement.supports(''),
         );",
    );
    assert_eq!(
        direct_log(&mut engine),
        "true | true | true | false | false | false | false"
    );
}

#[test]
fn parser_import_map_resolves_static_dynamic_and_scoped_imports() {
    let mut page = ParsedPage::load(
        "<!doctype html>
         <script>
           var log = [];
           window.onerror = msg => log.push('onerror:' + msg);
         </script>
         <script type=' IMPORTMAP ' nomodule for='other' event='onclick'>
         {
           \"imports\": {
             \"lodash\": \"/vendor/lodash.mjs\",
             \"pkg/\": \"/vendor/pkg/\",
             \"blocked\": null
           },
           \"scopes\": {
             \"/app/scoped/\": {
               \"lodash\": \"/vendor/scoped-lodash.mjs\"
             }
           }
         }
         </script>
         <script type='module'>
           import { name } from 'lodash';
           import { sub } from 'pkg/sub.mjs';
           log.push('static:' + name + ':' + sub);
         </script>
         <script type='module'>
           import 'blocked';
           log.push('never');
         </script>
         <script>
           import('lodash').then(m => log.push('dyn-classic:' + m.name));
         </script>
         <button id='btn' onclick=\"import('pkg/sub.mjs').then(m => log.push('dyn-handler:' + m.sub))\"></button>",
    );
    page.run_tasks();

    let loads = page.sink.take();
    let urls: Vec<&str> = loads
        .iter()
        .filter_map(|load| match load {
            RecordedLoad::Script { url, .. } => Some(url.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        urls,
        [
            "https://example.test/vendor/lodash.mjs",
            "https://example.test/vendor/pkg/sub.mjs",
        ]
    );

    // Deliver the two static/dynamic dependencies; `lodash` imports a scoped
    // module that in turn imports `lodash` under `/app/scoped/`.
    let mut lodash_id = 0;
    let mut sub_id = 0;
    for load in loads {
        if let RecordedLoad::Script { id, url, .. } = load {
            if url.ends_with("/lodash.mjs") {
                lodash_id = id;
            } else if url.ends_with("/sub.mjs") {
                sub_id = id;
            }
        }
    }
    page.deliver_script(
        lodash_id,
        "https://example.test/vendor/lodash.mjs",
        b"export const name = 'root-lodash';",
    );
    page.deliver_script(
        sub_id,
        "https://example.test/vendor/pkg/sub.mjs",
        b"export const sub = 'pkg-sub';",
    );

    // Trigger event-handler dynamic import and a module inside `/app/scoped/`
    // to exercise scoped resolution.
    page.run("document.getElementById('btn').click();");
    page.run("import('/app/scoped/entry.mjs').then(m => log.push('scoped:' + m.value));");
    let scoped_loads = page.sink.take();
    let entry_id = match scoped_loads.as_slice() {
        [RecordedLoad::Script { id, url, .. }]
            if url == "https://example.test/app/scoped/entry.mjs" =>
        {
            *id
        }
        other => panic!("expected scoped entry fetch, got {other:?}"),
    };
    page.deliver_script(
        entry_id,
        "https://example.test/app/scoped/entry.mjs",
        b"import { name } from 'lodash'; export const value = name;",
    );
    let scoped_dep = page.sink.take();
    let scoped_lodash_id = match scoped_dep.as_slice() {
        [RecordedLoad::Script { id, url, .. }]
            if url == "https://example.test/vendor/scoped-lodash.mjs" =>
        {
            *id
        }
        other => panic!("expected scoped lodash fetch, got {other:?}"),
    };
    page.deliver_script(
        scoped_lodash_id,
        "https://example.test/vendor/scoped-lodash.mjs",
        b"export const name = 'scoped-lodash';",
    );
    page.run_tasks();

    let out = page.eval("log.join(' | ')");
    assert!(
        out.contains("onerror:Uncaught TypeError:"),
        "blocked specifier must report TypeError: {out}"
    );
    assert!(out.contains("static:root-lodash:pkg-sub"), "{out}");
    assert!(out.contains("dyn-classic:root-lodash"), "{out}");
    assert!(out.contains("dyn-handler:pkg-sub"), "{out}");
    assert!(out.contains("scoped:scoped-lodash"), "{out}");
    assert!(!out.contains("never"), "{out}");
}

#[test]
fn external_import_map_is_rejected_without_fetch_and_fires_error() {
    let mut page = ParsedPage::load(
        "<!doctype html>
         <script>var log = [];</script>
         <script type='importmap' src='map.json'
                 onload=\"log.push('parser-load')\"
                 onerror=\"log.push('parser-error')\"></script>",
    );
    page.run(
        "const s = document.createElement('script');
         s.type = 'importmap';
         s.src = 'dynamic-map.json';
         s.onload = () => log.push('dyn-load');
         s.onerror = () => log.push('dyn-error');
         document.body.appendChild(s);",
    );
    page.run_tasks();

    assert!(
        page.sink.take().is_empty(),
        "external import maps must not start any network fetch"
    );
    assert_eq!(page.eval("log.join('|')"), "parser-error|dyn-error");
    let notes = page.take_console_notes();
    let external_errors: Vec<_> = notes
        .iter()
        .filter(|note| {
            note.source == ConsoleSource::JavaScript
                && note.level == ConsoleLevel::Error
                && note.text.contains("External import maps")
        })
        .collect();
    assert_eq!(external_errors.len(), 2, "notes: {notes:#?}");
}

#[test]
fn invalid_import_map_reports_error_without_throwing_or_firing_element_error() {
    let (mut engine, _doc) = direct_engine();
    run_direct(
        &mut engine,
        "window.addEventListener('error', e => {
           log.push('win:' + (e.error ? e.error.name : 'none'));
         });
         function insertMap(text) {
           const s = document.createElement('script');
           s.type = 'importmap';
           s.onload = () => log.push('el-load');
           s.onerror = () => log.push('el-error');
           if (text !== null) s.text = text;
           let threw = false;
           let csBefore = document.currentScript;
           try { document.body.appendChild(s); } catch (e) { threw = true; }
           log.push('threw:' + threw + ':csSame:' + (document.currentScript === csBefore));
           return s;
         }
         insertMap('{bad json');
         insertMap('   ');
         insertMap('[]');
         insertMap('{\"imports\": 123}');
         insertMap('{\"scopes\": []}');
         insertMap('{\"integrity\": \"bad\"}');
         // Empty script element is not started yet; appending text later registers it.
         const empty = insertMap(null);
         empty.appendChild(document.createTextNode(
           '{\"unknownKey\": 1, \"imports\": {\"ok\": \"/ok.mjs\", \"bad/\": \"/no-slash\"}}'
         ));",
    );
    engine.run_all_due_tasks();

    assert_eq!(
        direct_log(&mut engine),
        "win:SyntaxError | threw:false:csSame:true | \
         win:SyntaxError | threw:false:csSame:true | \
         win:TypeError | threw:false:csSame:true | \
         win:TypeError | threw:false:csSame:true | \
         win:TypeError | threw:false:csSame:true | \
         win:TypeError | threw:false:csSame:true | \
         threw:false:csSame:true"
    );

    let warnings: Vec<_> = engine
        .dom_mut()
        .take_console_notes()
        .into_iter()
        .filter(|note| {
            note.source == ConsoleSource::JavaScript && note.level == ConsoleLevel::Warning
        })
        .map(|note| note.text)
        .collect();
    assert!(
        warnings.len() >= 2,
        "expected warnings for unknown top-level key and non-trailing-slash address, got {warnings:?}"
    );

    // Valid entry from the filled script must still resolve.
    run_direct(&mut engine, "import('ok').catch(() => {});");
    let fetches = engine.dom_mut().take_script_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].request.url, "https://example.test/ok.mjs");
}

#[test]
fn import_meta_resolve_uses_import_map_to_string_order_and_realm() {
    let (mut engine, _doc) = direct_engine();
    run_direct(
        &mut engine,
        "const m = document.createElement('script');
         m.type = 'importmap';
         m.text = JSON.stringify({
           imports: {
             a: '/mapped/a.mjs',
             'dir/': '/mapped/dir/',
           },
           scopes: {
             '/app/sub/': { a: '/mapped/scoped-a.mjs' }
           }
         });
         document.body.appendChild(m);

         const mod = document.createElement('script');
         mod.type = 'module';
         mod.text = `
           const r = import.meta.resolve;
           let ctorThrew = false;
           try { new r('a'); } catch (e) { ctorThrew = e instanceof TypeError; }
           log.push([r.name, r.length, 'prototype' in r, ctorThrew].join(','));
           log.push(r('a'));
           log.push(r('dir/file.mjs'));

           // Side-effecting ToString inserts a second import map before resolution.
           const lazy = {
             toString() {
               const m2 = document.createElement('script');
               m2.type = 'importmap';
               m2.text = JSON.stringify({ imports: { late: '/mapped/late.mjs' } });
               document.body.appendChild(m2);
               return 'late';
             }
           };
           log.push(r(lazy));

           // A later import map trying to override already-resolved 'a' is ignored.
           const m3 = document.createElement('script');
           m3.type = 'importmap';
           m3.text = JSON.stringify({ imports: { a: '/mapped/override.mjs', fresh: '/mapped/fresh.mjs' } });
           document.body.appendChild(m3);
           log.push(r('a'));
           log.push(r('fresh'));

           // Feeding import.meta.resolve() into dynamic import().
           import(r('fresh')).then(ns => log.push('dyn:' + ns.tag));
         `;
         document.body.appendChild(mod);",
    );
    assert!(engine.run_due_tasks());

    let fetches = engine.dom_mut().take_script_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(
        fetches[0].request.url,
        "https://example.test/mapped/fresh.mjs"
    );
    deliver_direct_module(&mut engine, &fetches[0], Some("export const tag = 'ok';"));
    engine.run_all_due_tasks();

    assert_eq!(
        direct_log(&mut engine),
        "resolve,1,false,true | \
         https://example.test/mapped/a.mjs | \
         https://example.test/mapped/dir/file.mjs | \
         https://example.test/mapped/late.mjs | \
         https://example.test/mapped/a.mjs | \
         https://example.test/mapped/fresh.mjs | \
         dyn:ok"
    );

    // Cross-iframe check: calling an iframe module's `import.meta.resolve`
    // from the parent must resolve against the iframe's Window import map.
    run_direct(
        &mut engine,
        "const iframe = document.createElement('iframe');
         document.body.appendChild(iframe);",
    );
    let children = engine.child_frames(engine.top_frame());
    assert_eq!(children.len(), 1);
    let child_frame = children[0];
    let _child_doc = engine
        .create_window(
            child_frame,
            "https://example.test/child/index.html",
            Instant::now(),
        )
        .expect("child window");
    engine.run_classic_script(
        child_frame,
        &ClassicScript {
            source: "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
                     const im = document.createElement('script');
                     im.type = 'importmap';
                     im.text = JSON.stringify({ imports: { a: '/child-mapped/a.mjs' } });
                     document.body.appendChild(im);
                     const mod = document.createElement('script');
                     mod.type = 'module';
                     mod.text = 'window.childResolve = import.meta.resolve;';
                     document.body.appendChild(mod);",
            url: "https://example.test/child/index.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.run_all_due_tasks();
    run_direct(
        &mut engine,
        "const f = document.querySelector('iframe');
         log.push(f.contentWindow.childResolve('a'));",
    );
    assert_eq!(
        direct_log(&mut engine),
        "https://example.test/child-mapped/a.mjs"
    );
}

#[test]
fn multiple_import_maps_merge_and_respect_resolved_module_set() {
    let mut page = ParsedPage::load(
        "<!doctype html>
         <script>var log = [];</script>
         <script type='importmap'>
         { \"imports\": { \"first\": \"/one.mjs\" } }
         </script>
         <script>
           document.write('<script type=\"importmap\">{\"imports\":{\"first\":\"/override.mjs\",\"second\":\"/two.mjs\"}}<\\/script>');
         </script>
         <script type='module'>
           log.push(import.meta.resolve('first'));
           log.push(import.meta.resolve('second'));
           // Resolve an unmapped URL-like specifier; later import map cannot remap it.
           log.push(import.meta.resolve('/already.mjs'));
           const dyn = document.createElement('script');
           dyn.type = 'importmap';
           dyn.text = JSON.stringify({
             imports: {
               '/already.mjs': '/hijacked.mjs',
               third: '/three.mjs'
             }
           });
           document.body.appendChild(dyn);
           log.push(import.meta.resolve('/already.mjs'));
           log.push(import.meta.resolve('third'));
         </script>",
    );
    page.run_tasks();

    assert_eq!(
        page.eval("log.join(' | ')"),
        "https://example.test/one.mjs | \
         https://example.test/two.mjs | \
         https://example.test/already.mjs | \
         https://example.test/already.mjs | \
         https://example.test/three.mjs"
    );
    let warnings: Vec<_> = page
        .take_console_notes()
        .into_iter()
        .filter(|note| {
            note.source == ConsoleSource::JavaScript && note.level == ConsoleLevel::Warning
        })
        .map(|note| note.text)
        .collect();
    assert!(
        warnings
            .iter()
            .any(|text| text.contains("was already resolved")),
        "expected conflict warning in {warnings:?}"
    );
}

#[test]
fn csp_controls_inline_import_map_registration() {
    let allowed_map = r#"{"imports":{"hashed":"/hashed.mjs"}}"#;
    let map_hash = sha256(allowed_map.as_bytes());
    let csp = format!("script-src 'nonce-good' '{map_hash}'");
    let html = format!(
        "<!doctype html>
         <script nonce='good'>var log = [];</script>
         <script type='importmap'>{{\"imports\":{{\"blocked\":\"/blocked.mjs\"}}}}</script>
         <script type='importmap' nonce='good'>{{\"imports\":{{\"nonced\":\"/nonced.mjs\"}}}}</script>
         <script type='importmap'>{allowed_map}</script>
         <script type='module' nonce='good'>
           for (const spec of ['blocked', 'nonced', 'hashed']) {{
             try {{ log.push(spec + ':' + import.meta.resolve(spec)); }}
             catch (e) {{ log.push(spec + ':' + e.name); }}
           }}
         </script>"
    );
    let mut page = ParsedPage::load_with_csp(BASE_URL, &[&csp], &html);
    page.run_tasks();

    assert_eq!(
        page.eval("log.join(' | ')"),
        "blocked:TypeError | \
         nonced:https://example.test/nonced.mjs | \
         hashed:https://example.test/hashed.mjs"
    );
}

#[test]
fn import_map_integrity_covers_modules_and_modulepreload_not_classic_or_empty_attr() {
    let classic_js = b"log.push('classic-ran');";
    let root_ok = b"import { dep } from 'dep'; log.push('root:' + dep);";
    let root_bad = b"log.push('root-bad');";
    let root_empty_attr = b"log.push('root-empty-attr');";
    let root_override = b"log.push('root-override');";
    let dep_mod = b"export const dep = 'dep-ok';";
    let dyn_mod = b"export const v = 'dyn-ok';";
    let preload_ok = b"export const p = 'preload-ok';";
    let preload_empty_attr = b"export const q = 'preload-empty';";

    let wrong_hash = sha256(b"wrong bytes");
    let root_ok_hash = sha256(root_ok);
    let root_override_hash = sha256(root_override);
    let dep_hash = sha256(dep_mod);
    let dyn_hash = sha256(dyn_mod);
    let preload_ok_hash = sha256(preload_ok);

    // First verify classic `<script src>`, explicit empty `integrity=""` on
    // `<script type="module">` and `<link rel="modulepreload">` ignore the
    // import map's mismatched integrity entries (HTML §4.12.1.1 / §8.1.6.4).
    let no_csp_map = format!(
        r#"{{
          "integrity": {{
            "/c/classic.js": "{wrong_hash}",
            "/m/empty-attr.mjs": "{wrong_hash}",
            "/m/preload-empty.mjs": "{wrong_hash}"
          }}
        }}"#
    );
    let no_csp_html = format!(
        "<!doctype html>
         <script>var log = [];</script>
         <script type='importmap'>{no_csp_map}</script>
         <script>
           const classic = document.createElement('script');
           classic.src = '/c/classic.js';
           classic.async = true;
           classic.addEventListener('load', () => log.push('classic-load'));
           classic.addEventListener('error', () => log.push('classic-err'));
           document.head.appendChild(classic);

           const modEmpty = document.createElement('script');
           modEmpty.type = 'module';
           modEmpty.src = '/m/empty-attr.mjs';
           modEmpty.integrity = '';
           modEmpty.addEventListener('load', () => log.push('mod-empty-load'));
           modEmpty.addEventListener('error', () => log.push('mod-empty-err'));
           document.head.appendChild(modEmpty);

           const linkEmpty = document.createElement('link');
           linkEmpty.rel = 'modulepreload';
           linkEmpty.href = '/m/preload-empty.mjs';
           linkEmpty.integrity = '';
           linkEmpty.addEventListener('load', () => log.push('pre-empty-load'));
           linkEmpty.addEventListener('error', () => log.push('pre-empty-err'));
           document.head.appendChild(linkEmpty);
         </script>"
    );
    let mut no_csp = ParsedPage::load(&no_csp_html);
    for load in no_csp.sink.take() {
        let RecordedLoad::Script { id, url, integrity } = load else {
            continue;
        };
        assert_eq!(
            integrity, "",
            "classic script and empty integrity='' attribute must not inherit import map integrity for {url}"
        );
        if url.ends_with("/c/classic.js") {
            no_csp.deliver_script(id, &url, classic_js);
        } else if url.ends_with("/m/empty-attr.mjs") {
            no_csp.deliver_script(id, &url, root_empty_attr);
        } else if url.ends_with("/m/preload-empty.mjs") {
            no_csp.deliver_script(id, &url, preload_empty_attr);
        } else {
            panic!("unexpected fetch: {url}");
        }
    }
    no_csp.run_tasks();
    let out_no_csp = no_csp.eval("log.join(' | ')");
    assert!(out_no_csp.contains("classic-ran"), "{out_no_csp}");
    assert!(out_no_csp.contains("classic-load"), "{out_no_csp}");
    assert!(out_no_csp.contains("root-empty-attr"), "{out_no_csp}");
    assert!(out_no_csp.contains("mod-empty-load"), "{out_no_csp}");
    assert!(out_no_csp.contains("pre-empty-load"), "{out_no_csp}");

    // Now verify CSP external SRI hash allowlisting + SRI enforcement via
    // import map `integrity` across external module roots, explicit overrides,
    // static `import` descendants, dynamic `import()`, and `modulepreload`.
    let csp = format!(
        "script-src 'nonce-n' '{root_ok_hash}' '{root_override_hash}' '{wrong_hash}' '{dep_hash}' '{dyn_hash}' '{preload_ok_hash}'"
    );
    let import_map = format!(
        r#"{{
          "imports": {{
            "dep": "/m/dep.mjs",
            "dyn": "/m/dyn.mjs"
          }},
          "integrity": {{
            "/m/root.mjs": "{root_ok_hash}",
            "/m/root-bad.mjs": "{wrong_hash}",
            "/m/root-override.mjs": "{wrong_hash}",
            "/m/dep.mjs": "{dep_hash}",
            "/m/dyn.mjs": "{dyn_hash}",
            "/m/preload.mjs": "{preload_ok_hash}"
          }}
        }}"#
    );
    let html = format!(
        "<!doctype html>
         <script nonce='n'>var log = [];</script>
         <script type='importmap' nonce='n'>{import_map}</script>
         <script nonce='n'>
           function addMod(src, tag, explicitIntegrity) {{
             const s = document.createElement('script');
             s.type = 'module';
             s.src = src;
             if (explicitIntegrity !== undefined) s.setAttribute('integrity', explicitIntegrity);
             s.addEventListener('load', () => log.push(tag + '-load'));
             s.addEventListener('error', () => log.push(tag + '-err'));
             document.head.appendChild(s);
           }}
           addMod('/m/root.mjs', 'ok');
           addMod('/m/root-bad.mjs', 'bad');
           addMod('/m/root-override.mjs', 'ov', '{root_override_hash}');
           const link = document.createElement('link');
           link.rel = 'modulepreload';
           link.href = '/m/preload.mjs';
           link.addEventListener('load', () => log.push('pre-load'));
           link.addEventListener('error', () => log.push('pre-err'));
           document.head.appendChild(link);
           import('dyn').then(m => log.push('dyn:' + m.v));
         </script>"
    );

    let mut page = ParsedPage::load_with_csp(BASE_URL, &[&csp], &html);
    let initial = page.sink.take();
    assert!(
        !initial
            .iter()
            .any(|load| matches!(load, RecordedLoad::Refused)),
        "CSP should allow every module carrying a matching import map or element SRI hash: {initial:?}"
    );

    for load in initial {
        let RecordedLoad::Script { id, url, integrity } = load else {
            continue;
        };
        if url.ends_with("/m/root.mjs") {
            assert_eq!(integrity, root_ok_hash);
            page.deliver_script(id, &url, root_ok);
        } else if url.ends_with("/m/root-bad.mjs") {
            assert_eq!(integrity, wrong_hash);
            page.deliver_script(id, &url, root_bad);
        } else if url.ends_with("/m/root-override.mjs") {
            assert_eq!(
                integrity, root_override_hash,
                "explicit element integrity must override import map integrity"
            );
            page.deliver_script(id, &url, root_override);
        } else if url.ends_with("/m/dyn.mjs") {
            assert_eq!(integrity, dyn_hash);
            page.deliver_script(id, &url, dyn_mod);
        } else if url.ends_with("/m/preload.mjs") {
            assert_eq!(integrity, preload_ok_hash);
            page.deliver_script(id, &url, preload_ok);
        } else {
            panic!("unexpected initial fetch: {url}");
        }
    }

    // Delivering `/m/root.mjs` triggered the static descendant `/m/dep.mjs`.
    let followup = page.sink.take();
    match followup.as_slice() {
        [RecordedLoad::Script { id, url, integrity }]
            if url == "https://example.test/m/dep.mjs" =>
        {
            assert_eq!(*integrity, dep_hash);
            page.deliver_script(*id, url, dep_mod);
        }
        other => panic!("expected descendant /m/dep.mjs fetch, got {other:?}"),
    }
    page.run_tasks();

    let out = page.eval("log.join(' | ')");
    assert!(out.contains("root:dep-ok"), "{out}");
    assert!(out.contains("ok-load"), "{out}");
    assert!(out.contains("bad-err"), "{out}");
    assert!(!out.contains("root-bad"), "{out}");
    assert!(out.contains("root-override"), "{out}");
    assert!(out.contains("ov-load"), "{out}");
    assert!(out.contains("dyn:dyn-ok"), "{out}");
    assert!(out.contains("pre-load"), "{out}");
}

#[test]
fn parser_import_map_does_not_wait_for_render_blocking_stylesheet() {
    // A pending `<link rel="stylesheet">` stops a parser-inserted classic
    // `<script>`, whereas `<script type="importmap">` registers immediately
    // while the stylesheet is still loading.
    let mut page = ParsedPage::new(BASE_URL, &[]);
    page.body(
        "<!doctype html>
         <link rel='stylesheet' href='/slow.css'>
         <script type='importmap'>{\"imports\":{\"fast\":\"/fast.mjs\"}}</script>
         <script>window.afterSheet = true;</script>",
        true,
    );
    let outcome = page.parse();
    assert_eq!(
        outcome,
        ParseOutcome::WaitsForScript,
        "classic script after stylesheet must wait for slow.css"
    );
    page.flush_fetches();
    let loads = page.sink.take();
    assert!(
        loads
            .iter()
            .any(|load| matches!(load, RecordedLoad::Sheet { url } if url.ends_with("/slow.css"))),
        "slow.css should be in flight: {loads:?}"
    );

    // Classic script has NOT run yet, yet the import map is ALREADY registered
    // on the window!
    assert_eq!(page.eval("String(window.afterSheet)"), "undefined");
    let document = &page.document;
    let resolved = page
        .engine
        .as_deref_mut()
        .expect("engine")
        .dom_mut()
        .read(|cx| {
            let doc = document.get(cx.gc);
            let window = cx.window_of(doc).expect("window");
            let base = url::Url::parse(BASE_URL).expect("base");
            dom_api::import_map::resolve_specifier_for_window(cx, window, &base, "fast")
                .map(String::from)
        });
    assert_eq!(
        resolved.as_deref(),
        Ok("https://example.test/fast.mjs"),
        "import map must already be registered before slow.css finishes"
    );
}

#[test]
fn worker_import_meta_resolve_keeps_url_like_and_spec_properties() {
    struct StubWorkerHost;
    impl WorkerGlobalHost for StubWorkerHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, error: dom_api::WorkerError) {
            panic!("unexpected worker error: {error:?}");
        }
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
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
        let url = url::Url::parse("https://example.test/workers/w.mjs").expect("url");
        engine.create_global(
            dom_api::WorkerGlobalParams {
                url: url.clone(),
                origin: url.origin(),
                name: String::new(),
                time_origin: Instant::now(),
                user_agent: "Machopo/1".to_owned(),
                accept_languages: Default::default(),
                webdriver: false,
                module: true,
                cross_origin_isolated: false,
                is_secure_context: true,
                prohibits_mixed_security_contexts: true,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                referrer_policy: dom::ReferrerPolicy::Default,
                content_security_policies: Arc::from([]),
            },
            Box::new(StubWorkerHost),
        );
        let root = FetchedModule {
            url: url.clone(),
            source: "const r = import.meta.resolve;
                     let ctorErr = false;
                     try { new r('./a.mjs'); } catch (e) { ctorErr = e instanceof TypeError; }
                     let bareErr = false;
                     try { r('lodash'); } catch (e) { bareErr = e instanceof TypeError; }
                     testRunner.reportHarnessResults([
                       r.name,
                       r.length,
                       'prototype' in r,
                       ctorErr,
                       r('./a.mjs'),
                       bareErr,
                     ].join('|'));"
                .to_owned(),
            referrer_policy: None,
        };
        assert_eq!(
            engine.run_module_graph(&url, root, dom::ScriptCors::Anonymous),
            Some(true),
            "worker kind {kind:?}"
        );
        assert_eq!(
            engine.take_harness_results().as_deref(),
            Some("resolve|1|false|true|https://example.test/workers/a.mjs|true"),
            "worker kind {kind:?}"
        );
    }
}
