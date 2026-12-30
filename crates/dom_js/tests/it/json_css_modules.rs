//! JSON and CSS Module Scripts (`with { type: "json" | "css" }`), `(Url,
//! ModuleType)` module map keying, MIME/UTF-8 checks, CSP (`connect-src` /
//! `style-src-elem`), Import Map integration, Workers, and `<link
//! rel="modulepreload" as="json" | "style">`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use dom::ModuleType;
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
        module: Option<ModuleType>,
        integrity: String,
    },
    Refused {
        id: u64,
        url: String,
        reason: dom::RefusalReason,
    },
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
            module: request.module,
            integrity: request.integrity.clone(),
        });
        Some(id)
    }

    fn refuse_subresource(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        url: &str,
        reason: dom::RefusalReason,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.loads.borrow_mut().push(RecordedLoad::Refused {
            id,
            url: url.to_owned(),
            reason,
        });
        Some(id)
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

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

    fn deliver(&mut self, request_id: u64, url: &str, mime_type: &str, body: &[u8]) {
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            status: 200,
            mime_type,
            charset: None,
            url,
            opaque: false,
            nosniff: false,
            body,
            referrer_policy: None,
            fresh_until: None,
        });
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        let engine = self.engine.take().expect("engine");
        let (_, engine) = script_fetched(
            engine,
            request_id,
            &result,
            Some((self.frame, encoding_rs::UTF_8)),
            &run,
        );
        self.engine = Some(engine);
        self.flush_fetches();
        self.run_tasks();
    }

    fn deliver_failure(&mut self, request_id: u64, url: &str) {
        let result: SubresourceResult<'_> = Err(url);
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        let engine = self.engine.take().expect("engine");
        let (_, engine) = script_fetched(
            engine,
            request_id,
            &result,
            Some((self.frame, encoding_rs::UTF_8)),
            &run,
        );
        self.engine = Some(engine);
        self.flush_fetches();
        self.run_tasks();
    }

    fn run(&mut self, source: &str) {
        let frame = self.frame;
        self.engine().run_classic_script(
            frame,
            &ClassicScript {
                source,
                url: BASE_URL,
                base_url: Some(BASE_URL),
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        self.flush_fetches();
        self.run_tasks();
    }

    fn text(&mut self, id: &str) -> String {
        let doc = self.document.clone();
        self.engine().dom_mut().read(|cx| {
            let root = doc.get(cx.gc);
            let mut stack = vec![root];
            while let Some(node) = stack.pop() {
                if cx
                    .attribute_value_by_id(node, dom::names::local::ID)
                    .is_some_and(|v| v.borrow().to_str() == id)
                {
                    return cx
                        .text_content(node)
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                }
                let mut child = cx.last_child(node);
                while let Some(c) = child {
                    stack.push(c);
                    child = cx.previous_sibling(c);
                }
            }
            String::new()
        })
    }
}

#[test]
fn static_and_dynamic_json_module_objects_primitives_and_identity() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script type="module">
          import cfg from "./cfg.json" with { type: "json" };
          import nil from "./null.json" with { type: "json" };
          import flag from "./bool.json" with { type: "json" };
          import negZero from "./negzero.json" with { type: "json" };
          import arr from "./arr.json" with { type: "json" };
          import proto from "./proto.json" with { type: "json" };
          const dyn = await import("./cfg.json", { with: { type: "json" } });
          document.getElementById("out").textContent = [
            cfg.answer,
            dyn.default === cfg,
            nil === null,
            flag === false,
            Object.is(negZero, -0),
            arr.join("+"),
            Object.hasOwn(proto, "__proto__"),
            proto["__proto__"].x,
          ].join("|");
        </script>"#,
    );

    let loads = page.sink.take();
    assert_eq!(loads.len(), 6, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Json), "{url}");
        let body: &[u8] = match url.rsplit('/').next().unwrap() {
            "cfg.json" => br#"{"answer":42}"#,
            "null.json" => b"null",
            "bool.json" => b"false",
            "negzero.json" => b"-0",
            "arr.json" => br#"["a","b"]"#,
            "proto.json" => br#"{"__proto__":{"x":9}}"#,
            other => panic!("unexpected url {other}"),
        };
        page.deliver(id, &url, "application/json", body);
    }

    // Dynamic import of the already-loaded JSON URL must not issue a second fetch.
    assert!(page.sink.take().is_empty());
    assert_eq!(page.text("out"), "42|true|true|true|true|a+b|true|9");
}

#[test]
fn json_module_mime_validation_utf8_bom_and_no_failed_fetch_caching() {
    let mut page = ParsedPage::load(r#"<!doctype html><div id="out"></div>"#);
    page.run(
        r#"
        window.log = [];
        window.runCase = async (url, label) => {
          try {
            const m = await import(url, { with: { type: "json" } });
            window.log.push(label + ":ok:" + JSON.stringify(m.default));
          } catch (e) {
            window.log.push(label + ":" + e.name);
          }
          document.getElementById("out").textContent = window.log.join(";");
        };
        runCase("./retry.json", "bad-mime");
        runCase("./vendor.json", "vnd");
        runCase("./bom8.json", "bom8");
        runCase("./bom16.json", "bom16");
        "#,
    );

    for load in page.sink.take() {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected load: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Json));
        match url.rsplit('/').next().unwrap() {
            "retry.json" => page.deliver(id, &url, "text/javascript", br#"{"ok":1}"#),
            "vendor.json" => page.deliver(id, &url, "application/vnd.api+json", br#"{"v":2}"#),
            "bom8.json" => page.deliver(id, &url, "text/json", b"\xEF\xBB\xBF{\"b\":3}"),
            "bom16.json" => page.deliver(id, &url, "application/json", b"\xFE\xFF\x00{\x00}"),
            other => panic!("unexpected url {other}"),
        }
    }

    // Retry the previously MIME-failed URL: failed fetches are not cached.
    page.run(r#"runCase("./retry.json", "retry-ok");"#);
    let retry_loads = page.sink.take();
    assert_eq!(retry_loads.len(), 1);
    let RecordedLoad::Script { id, url, .. } = &retry_loads[0] else {
        panic!("expected retry fetch");
    };
    page.deliver(*id, url, "application/json", br#"{"ok":1}"#);

    assert_eq!(
        page.text("out"),
        r#"bad-mime:TypeError;vnd:ok:{"v":2};bom8:ok:{"b":3};bom16:SyntaxError;retry-ok:ok:{"ok":1}"#
    );
}

#[test]
fn json_module_parse_error_and_intrinsic_json_parse() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script>
          window.errors = [];
          window.addEventListener("error", e => {
            window.errors.push(
              (e.error ? e.error.name : ("null:" + e.message)) + "@" + e.filename
            );
            document.getElementById("out").textContent = window.errors.join(",");
          });
          // Monkey-patching globalThis.JSON.parse must not affect JSON modules.
          JSON.parse = () => { throw new Error("hijacked"); };
        </script>
        <script type="module">
          import ok from "./ok.json" with { type: "json" };
          window.errors.push("ok:" + ok.x);
          document.getElementById("out").textContent = window.errors.join(",");
        </script>
        <script type="module">
          import bad from "./bad.json" with { type: "json" };
          window.errors.push("unreachable:" + bad);
        </script>"#,
    );

    for load in page.sink.take() {
        let RecordedLoad::Script { id, url, .. } = load else {
            panic!("unexpected load: {load:?}");
        };
        match url.rsplit('/').next().unwrap() {
            "ok.json" => page.deliver(id, &url, "application/json", br#"{"x":7}"#),
            "bad.json" => page.deliver(id, &url, "application/json", b"{not valid json"),
            other => panic!("unexpected url {other}"),
        }
    }

    assert_eq!(
        page.text("out"),
        "ok:7,SyntaxError@https://example.test/app/bad.json"
    );
}

#[test]
fn same_url_imported_as_javascript_and_json_has_distinct_module_map_entries() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script type="module">
          import jsVal from "./dual";
          import jsonVal from "./dual" with { type: "json" };
          document.getElementById("out").textContent = jsVal + "|" + jsonVal.kind;
        </script>"#,
    );

    let loads = page.sink.take();
    assert_eq!(loads.len(), 2, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected load: {load:?}");
        };
        match module {
            Some(ModuleType::JavaScript) => {
                page.deliver(id, &url, "text/javascript", b"export default 'from-js';")
            }
            Some(ModuleType::Json) => {
                page.deliver(id, &url, "application/json", br#"{"kind":"from-json"}"#)
            }
            other => panic!("unexpected module type {other:?}"),
        }
    }

    assert_eq!(page.text("out"), "from-js|from-json");
}

#[test]
fn json_module_enforces_connect_src_csp_and_import_map_integrity() {
    // 1. connect-src 'none' blocks JSON modules even when script-src allows 'self'.
    let mut blocked = ParsedPage::load_with_csp(
        BASE_URL,
        &["connect-src 'none'; script-src 'self' 'unsafe-inline'"],
        r#"<!doctype html><div id="out"></div>
        <script>
          window.log = [];
          window.addEventListener("securitypolicyviolation", e => {
            window.log.push("spv:" + e.effectiveDirective);
            document.getElementById("out").textContent = window.log.join("|");
          });
          import("./secret.json", { with: { type: "json" } }).then(
            () => window.log.push("ok"),
            e => {
              window.log.push("err:" + e.name);
              document.getElementById("out").textContent = window.log.join("|");
            }
          );
        </script>"#,
    );
    let loads = blocked.sink.take();
    assert_eq!(loads.len(), 1);
    let RecordedLoad::Refused { id, url, reason } = &loads[0] else {
        panic!("expected CSP refusal, got {loads:?}");
    };
    assert_eq!(*reason, dom::RefusalReason::Csp);
    blocked.deliver_failure(*id, url);
    assert_eq!(blocked.text("out"), "err:TypeError|spv:connect-src");

    // 2. Import map resolves bare specifier and applies integrity to JSON modules.
    let good_body = br#"{"verified":true}"#;
    let good_hash = sha256(good_body);
    let html = format!(
        r#"<!doctype html><div id="out"></div>
        <script type="importmap">
        {{
          "imports": {{
            "cfg-good": "./good.json",
            "cfg-bad": "./bad.json"
          }},
          "integrity": {{
            "./good.json": "{good_hash}",
            "./bad.json": "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
          }}
        }}
        </script>
        <script type="module">
          import good from "cfg-good" with {{ type: "json" }};
          let badErr = "none";
          try {{
            await import("cfg-bad", {{ with: {{ type: "json" }} }});
          }} catch (e) {{
            badErr = e.name;
          }}
          document.getElementById("out").textContent = good.verified + "|" + badErr;
        </script>"#
    );
    let mut allowed = ParsedPage::load_with_csp(
        BASE_URL,
        &["connect-src 'self'; script-src 'self' 'unsafe-inline'"],
        &html,
    );
    for load in allowed.sink.take() {
        let RecordedLoad::Script {
            id,
            url,
            module,
            integrity,
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Json));
        assert_eq!(integrity, good_hash);
        allowed.deliver(id, &url, "application/json", good_body);
    }
    for load in allowed.sink.take() {
        let RecordedLoad::Script {
            id,
            url,
            module,
            integrity,
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Json));
        assert!(integrity.starts_with("sha256-AAAA"));
        allowed.deliver(id, &url, "application/json", good_body);
    }
    assert_eq!(allowed.text("out"), "true|TypeError");
}

#[test]
fn worker_supports_json_modules_and_enforces_connect_src_csp() {
    #[derive(Default)]
    struct WorkerState {
        fetches: RefCell<Vec<(u64, String, ModuleType, bool)>>,
        refused: RefCell<Vec<(u64, String, dom::RefusalReason)>>,
        next_id: Cell<u64>,
    }

    struct Host(Rc<WorkerState>);

    impl WorkerGlobalHost for Host {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, error: dom_api::WorkerError) {
            panic!("unexpected worker error: {error:?}");
        }
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn start_module_fetch(
            &self,
            url: &url::Url,
            module_type: ModuleType,
            _: dom::ScriptCors,
            outside: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            let id = self.0.next_id.get() + 1;
            self.0.next_id.set(id);
            self.0
                .fetches
                .borrow_mut()
                .push((id, url.to_string(), module_type, outside));
            id
        }
        fn refuse_module_fetch(&self, url: &url::Url, reason: dom::RefusalReason) -> u64 {
            let id = self.0.next_id.get() + 1;
            self.0.next_id.set(id);
            self.0
                .refused
                .borrow_mut()
                .push((id, url.to_string(), reason));
            id
        }
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
    }

    let state = Rc::new(WorkerState::default());
    let worker_url = url::Url::parse("https://example.test/worker.mjs").unwrap();
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: Arc<[Policy]> = Arc::from([Policy::parse(
        "connect-src https://example.test/allowed.json",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    )]);
    let mut engine = dom_js::V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let tokens = dom::TaskTokens::new();
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            task_waker: Some(tokens.waker()),
            ..Default::default()
        },
        ..Default::default()
    });
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: worker_url.clone(),
            origin: worker_url.origin(),
            name: String::new(),
            time_origin: Instant::now(),
            user_agent: "Machopo/1".to_owned(),
            accept_languages: Default::default(),
            webdriver: false,
            module: true,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, worker_url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: policies,
        },
        Box::new(Host(Rc::clone(&state))),
    );

    let root = FetchedModule {
        url: worker_url.clone(),
        source: r#"
            import init from "./static.json" with { type: "json" };
            (async () => {
              const allowed = await import("./allowed.json", { with: { type: "json" } });
              let blocked = "none";
              try {
                await import("./blocked.json", { with: { type: "json" } });
              } catch (e) {
                blocked = e.name;
              }
              let cssErr = "none";
              try {
                await import("./sheet.css", { with: { type: "css" } });
              } catch (e) {
                cssErr = e.name;
              }
              testRunner.reportHarnessResults([init.s, allowed.default.a, blocked, cssErr].join("|"));
            })();
        "#
        .to_owned(),
        referrer_policy: None,
    };
    let ran = engine.run_module_graph(&worker_url, root, dom::ScriptCors::Anonymous);
    assert_eq!(ran, None, "waiting for static JSON dependency");

    let fetches = state.fetches.take();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].1, "https://example.test/static.json");
    assert_eq!(fetches[0].2, ModuleType::Json);
    assert!(fetches[0].3, "static worker import is outside");

    let ran = engine.module_fetched(
        fetches[0].0,
        Some(FetchedModule {
            url: url::Url::parse("https://example.test/static.json").unwrap(),
            source: r#"{"s":10}"#.to_owned(),
            referrer_policy: None,
        }),
    );
    assert_eq!(ran, Some(true));

    // Dynamic allowed JSON import starts with ModuleType::Json and outside = false.
    let dyn_fetches = state.fetches.take();
    assert_eq!(dyn_fetches.len(), 1);
    assert_eq!(dyn_fetches[0].1, "https://example.test/allowed.json");
    assert_eq!(dyn_fetches[0].2, ModuleType::Json);
    assert!(!dyn_fetches[0].3);

    engine.module_fetched(
        dyn_fetches[0].0,
        Some(FetchedModule {
            url: url::Url::parse("https://example.test/allowed.json").unwrap(),
            source: r#"{"a":20}"#.to_owned(),
            referrer_policy: None,
        }),
    );

    // Dynamic blocked JSON import is refused by worker connect-src CSP.
    let refused = state.refused.take();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].1, "https://example.test/blocked.json");
    assert_eq!(refused[0].2, dom::RefusalReason::Csp);
    engine.module_fetched(refused[0].0, None);

    // Dynamic CSS import in worker must not issue any fetch at all.
    assert!(state.fetches.borrow().is_empty());
    assert!(state.refused.borrow().is_empty());

    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("10|20|TypeError|TypeError")
    );
}

#[test]
fn static_and_dynamic_css_module_sheet_properties_identity_and_recovery() {
    let mut page = ParsedPage::load(
        r##"<!doctype html><div id="out"></div>
        <script type="module">
          import basic from "./basic.css" with { type: "css" };
          import withImport from "./at-import.css" with { type: "css" };
          import malformed from "./malformed.css" with { type: "css" };
          import broken from "./broken.css" with { type: "css" };
          import bom8 from "./bom8.css" with { type: "css" };
          import bom16 from "./bom16.css" with { type: "css" };
          const dyn = await import("./basic.css", { with: { type: "css" } });
          document.adoptedStyleSheets = [basic, withImport];
          basic.replaceSync("#replaced { color: blue; }");
          document.getElementById("out").textContent = [
            basic instanceof CSSStyleSheet,
            dyn.default === basic,
            basic.href === null,
            basic.ownerNode === null,
            basic.disabled === false,
            document.adoptedStyleSheets.length,
            document.adoptedStyleSheets[0] === basic,
            basic.cssRules[0].selectorText,
            withImport.cssRules.length,
            withImport.cssRules[0].selectorText,
            malformed.cssRules.length,
            malformed.cssRules[0].selectorText,
            broken.cssRules.length,
            bom8.cssRules[0].selectorText,
            bom16.cssRules[0].selectorText.includes("\ufffd"),
          ].join("|");
        </script>"##,
    );

    let loads = page.sink.take();
    assert_eq!(loads.len(), 6, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Css), "{url}");
        let body: &[u8] = match url.rsplit('/').next().unwrap() {
            "basic.css" => b"#box { color: red; }",
            "at-import.css" => b"@import url('./ignored.css'); #after { color: green; }",
            "malformed.css" => b"??? { ;;; } #ok { color: green; }",
            "broken.css" => b"{ totally broken",
            "bom8.css" => b"\xEF\xBB\xBFdiv { color: blue; }",
            "bom16.css" => b"\xFE\xFF\x00d\x00i\x00v\x00 \x00{\x00}",
            other => panic!("unexpected url {other}"),
        };
        page.deliver(id, &url, "text/css", body);
    }

    // Dynamic import of basic.css reuses the cached entry, and @import does not fetch.
    assert!(page.sink.take().is_empty());
    assert_eq!(
        page.text("out"),
        "true|true|true|true|true|2|true|#replaced|1|#after|1|#ok|0|div|true"
    );
}

#[test]
fn css_module_relative_urls_resolve_against_post_redirect_response_url() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script type="module">
          import redirected from "/common/redirect.css" with { type: "css" };
          const dynRedirect = await import("/common/redirect.css?dyn=1", { with: { type: "css" } });
          const direct = await import("/assets/styles/target.css", { with: { type: "css" } });
          document.adoptedStyleSheets = [redirected, dynRedirect.default, direct.default];
          document.getElementById("out").textContent = [
            redirected !== dynRedirect.default,
            redirected !== direct.default,
            dynRedirect.default !== direct.default,
          ].join("|");
        </script>"#,
    );

    let css = b"@font-face { font-family: 'M'; src: url('./bg.woff2'); } div { background-image: url('./bg.png'); }";
    let first = page.sink.take();
    assert_eq!(first.len(), 1);
    let RecordedLoad::Script { id, module, .. } = &first[0] else {
        panic!("expected script fetch");
    };
    assert_eq!(*module, Some(ModuleType::Css));
    page.deliver(
        *id,
        "https://example.test/assets/styles/target.css",
        "text/css",
        css,
    );

    let second = page.sink.take();
    assert_eq!(second.len(), 1);
    let RecordedLoad::Script { id, module, .. } = &second[0] else {
        panic!("expected dynamic redirect fetch");
    };
    assert_eq!(*module, Some(ModuleType::Css));
    page.deliver(
        *id,
        "https://example.test/assets/styles/target.css",
        "text/css",
        css,
    );

    let third = page.sink.take();
    assert_eq!(third.len(), 1);
    let RecordedLoad::Script {
        id, url, module, ..
    } = &third[0]
    else {
        panic!("expected direct fetch");
    };
    assert_eq!(*module, Some(ModuleType::Css));
    assert_eq!(url, "https://example.test/assets/styles/target.css");
    page.deliver(*id, url, "text/css", css);

    assert_eq!(page.text("out"), "true|true|true");

    let doc = page.document.clone();
    let resolved: Vec<(Option<String>, String)> = page.engine().dom_mut().read(|cx| {
        cx.adopted_style_sheets(doc.get(cx.gc))
            .into_iter()
            .map(|sheet| {
                let contents = cx.style_sheet_contents(sheet);
                let css::CssRule::FontFace(rule) = &contents.rules()[0] else {
                    panic!("expected CSSFontFaceRule");
                };
                let css::FontFaceSource::Url { url, .. } = &rule.src.as_deref().unwrap()[0] else {
                    panic!("expected url source");
                };
                (
                    contents.base_url().map(|u| u.as_str().to_owned()),
                    url.absolute()
                        .map(std::sync::Arc::as_ref)
                        .unwrap_or("")
                        .to_owned(),
                )
            })
            .collect()
    });
    assert_eq!(
        resolved,
        vec![
            (
                Some("https://example.test/assets/styles/target.css".to_owned()),
                "https://example.test/assets/styles/bg.woff2".to_owned(),
            ),
            (
                Some("https://example.test/assets/styles/target.css".to_owned()),
                "https://example.test/assets/styles/bg.woff2".to_owned(),
            ),
            (
                Some("https://example.test/assets/styles/target.css".to_owned()),
                "https://example.test/assets/styles/bg.woff2".to_owned(),
            ),
        ]
    );
}

#[test]
fn same_url_imported_as_js_json_and_css_has_three_distinct_entries() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script type="module">
          import jsVal from "./triple";
          import jsonVal from "./triple" with { type: "json" };
          import cssVal from "./triple" with { type: "css" };
          document.getElementById("out").textContent = [
            jsVal,
            jsonVal.kind,
            cssVal instanceof CSSStyleSheet,
            cssVal.cssRules[0].selectorText,
          ].join("|");
        </script>"#,
    );

    let loads = page.sink.take();
    assert_eq!(loads.len(), 3, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected load: {load:?}");
        };
        match module {
            Some(ModuleType::JavaScript) => {
                page.deliver(id, &url, "text/javascript", b"export default 'js';")
            }
            Some(ModuleType::Json) => {
                page.deliver(id, &url, "application/json", br#"{"kind":"json"}"#)
            }
            Some(ModuleType::Css) => page.deliver(id, &url, "text/css", b".triple { color: red; }"),
            None => panic!("expected module fetch"),
        }
    }

    assert_eq!(page.text("out"), "js|json|true|.triple");
}

#[test]
fn css_module_mime_strictness_style_src_elem_csp_nonce_and_import_map_integrity() {
    // 1. style-src-elem 'none' blocks CSS module imports even when script-src allows 'self'.
    let mut blocked = ParsedPage::load_with_csp(
        BASE_URL,
        &["style-src-elem 'none'; script-src 'self' 'unsafe-inline'"],
        r#"<!doctype html><div id="out"></div>
        <script>
          window.log = [];
          window.addEventListener("securitypolicyviolation", e => {
            window.log.push("spv:" + e.effectiveDirective);
            document.getElementById("out").textContent = window.log.join("|");
          });
          import("./blocked.css", { with: { type: "css" } }).then(
            () => window.log.push("ok"),
            e => {
              window.log.push("err:" + e.name);
              document.getElementById("out").textContent = window.log.join("|");
            }
          );
        </script>"#,
    );
    let loads = blocked.sink.take();
    assert_eq!(loads.len(), 1);
    let RecordedLoad::Refused { id, url, reason } = &loads[0] else {
        panic!("expected CSP refusal, got {loads:?}");
    };
    assert_eq!(*reason, dom::RefusalReason::Csp);
    blocked.deliver_failure(*id, url);
    assert_eq!(blocked.text("out"), "err:TypeError|spv:style-src-elem");

    // 2. Nonce propagates to CSS module under style-src-elem, Import Map maps specifier + integrity,
    //    and non-text/css MIME is strictly rejected.
    let good_body = b"p { color: green; }";
    let good_hash = sha256(good_body);
    let html = format!(
        r#"<!doctype html><div id="out"></div>
        <script type="importmap">
        {{
          "imports": {{
            "theme": "./theme.css",
            "bad-hash": "./bad-hash.css",
            "bad-mime": "./bad-mime.css"
          }},
          "integrity": {{
            "./theme.css": "{good_hash}",
            "./bad-hash.css": "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
          }}
        }}
        </script>
        <script type="module" nonce="css-ok">
          import theme from "theme" with {{ type: "css" }};
          let hashErr = "none";
          try {{
            await import("bad-hash", {{ with: {{ type: "css" }} }});
          }} catch (e) {{
            hashErr = e.name;
          }}
          let mimeErr = "none";
          try {{
            await import("bad-mime", {{ with: {{ type: "css" }} }});
          }} catch (e) {{
            mimeErr = e.name;
          }}
          document.getElementById("out").textContent = [
            theme.cssRules[0].selectorText,
            hashErr,
            mimeErr,
          ].join("|");
        </script>"#
    );
    let mut allowed = ParsedPage::load_with_csp(
        BASE_URL,
        &["style-src-elem 'nonce-css-ok'; script-src 'self' 'unsafe-inline'"],
        &html,
    );
    for load in allowed.sink.take() {
        let RecordedLoad::Script {
            id,
            url,
            module,
            integrity,
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Css));
        assert_eq!(integrity, good_hash);
        allowed.deliver(id, &url, "text/css", good_body);
    }
    for load in allowed.sink.take() {
        let RecordedLoad::Script {
            id,
            url,
            module,
            integrity,
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Css));
        assert!(integrity.starts_with("sha256-AAAA"));
        allowed.deliver(id, &url, "text/css", good_body);
    }
    for load in allowed.sink.take() {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        assert_eq!(module, Some(ModuleType::Css));
        allowed.deliver(id, &url, "text/plain", good_body);
    }
    assert_eq!(allowed.text("out"), "p|TypeError|TypeError");
}

#[test]
fn worker_forbids_static_css_module_without_fetching() {
    #[derive(Default)]
    struct WorkerState {
        fetches: RefCell<Vec<String>>,
        refused: RefCell<Vec<String>>,
    }

    struct Host(Rc<WorkerState>);

    impl WorkerGlobalHost for Host {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn start_module_fetch(
            &self,
            url: &url::Url,
            _: ModuleType,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            self.0.fetches.borrow_mut().push(url.to_string());
            1
        }
        fn refuse_module_fetch(&self, url: &url::Url, _: dom::RefusalReason) -> u64 {
            self.0.refused.borrow_mut().push(url.to_string());
            1
        }
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
    }

    let state = Rc::new(WorkerState::default());
    let worker_url = url::Url::parse("https://example.test/worker-css.mjs").unwrap();
    let mut engine = dom_js::V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let tokens = dom::TaskTokens::new();
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            task_waker: Some(tokens.waker()),
            ..Default::default()
        },
        ..Default::default()
    });
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: worker_url.clone(),
            origin: worker_url.origin(),
            name: String::new(),
            time_origin: Instant::now(),
            user_agent: "Machopo/1".to_owned(),
            accept_languages: Default::default(),
            webdriver: false,
            module: true,
            cross_origin_isolated: false,
            is_secure_context: true,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, worker_url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: Arc::from([]),
        },
        Box::new(Host(Rc::clone(&state))),
    );

    let root = FetchedModule {
        url: worker_url.clone(),
        source: r#"import sheet from "./sheet.css" with { type: "css" };"#.to_owned(),
        referrer_policy: None,
    };
    let ran = engine.run_module_graph(&worker_url, root, dom::ScriptCors::Anonymous);
    assert_eq!(
        ran,
        Some(false),
        "worker module graph with static CSS import must fail without running"
    );
    assert!(
        state.fetches.borrow().is_empty(),
        "worker must not fetch static CSS modules"
    );
    assert!(state.refused.borrow().is_empty());
}

#[test]
fn modulepreload_supports_json_style_media_and_rejects_text() {
    let mut page = ParsedPage::load(
        r#"<!doctype html><div id="out"></div>
        <script>
          window.log = [];
          window.addLink = (attrs) => {
            const l = document.createElement("link");
            l.rel = "modulepreload";
            for (const [k, v] of Object.entries(attrs)) l.setAttribute(k, v);
            l.onload = () => {
              window.log.push("load:" + attrs.id);
              document.getElementById("out").textContent = window.log.join(",");
            };
            l.onerror = () => {
              window.log.push("error:" + attrs.id);
              document.getElementById("out").textContent = window.log.join(",");
            };
            document.head.appendChild(l);
            return l;
          };
          addLink({ id: "json-ok", href: "./pre.json", as: "JSON" });
          addLink({ id: "css-ok", href: "./pre.css", as: "StYlE" });
          addLink({ id: "json-syntax", href: "./bad-syntax.json", as: "json" });
          addLink({ id: "json-mime", href: "./wrong-mime.js", as: "json" });
          addLink({ id: "css-mime", href: "./wrong-css.js", as: "style" });
          addLink({ id: "text-unsup", href: "./note.txt", as: "text" });
          window.mediaLink = addLink({ id: "media-toggle", href: "./m.json", as: "json", media: "not all" });
          addLink({ id: "media-empty", href: "./m-empty.css", as: "style", media: "" });
        </script>"#,
    );

    let loads = page.sink.take();
    // text-unsup and media-toggle (not all) must NOT fetch.
    assert_eq!(loads.len(), 6, "{loads:#?}");
    for load in loads {
        let RecordedLoad::Script {
            id, url, module, ..
        } = load
        else {
            panic!("unexpected refusal: {load:?}");
        };
        match url.rsplit('/').next().unwrap() {
            "pre.json" => {
                assert_eq!(module, Some(ModuleType::Json));
                page.deliver(id, &url, "application/json", br#"{"preloaded":true}"#);
            }
            "pre.css" => {
                assert_eq!(module, Some(ModuleType::Css));
                page.deliver(id, &url, "text/css", b".pre { color: navy; }");
            }
            "bad-syntax.json" => {
                assert_eq!(module, Some(ModuleType::Json));
                page.deliver(id, &url, "application/json", b"{invalid");
            }
            "wrong-mime.js" => {
                assert_eq!(module, Some(ModuleType::Json));
                page.deliver(id, &url, "text/javascript", br#"{"x":1}"#);
            }
            "wrong-css.js" => {
                assert_eq!(module, Some(ModuleType::Css));
                page.deliver(id, &url, "text/javascript", b"div {}");
            }
            "m-empty.css" => {
                assert_eq!(module, Some(ModuleType::Css));
                page.deliver(id, &url, "text/css", b"span {}");
            }
            other => panic!("unexpected url {other}"),
        }
    }

    // Switching media from "not all" to "all" on a connected modulepreload triggers fetch.
    page.run(r#"window.mediaLink.setAttribute("media", "all");"#);
    let toggled = page.sink.take();
    assert_eq!(toggled.len(), 1, "{toggled:#?}");
    let RecordedLoad::Script {
        id, url, module, ..
    } = &toggled[0]
    else {
        panic!("expected media-toggled fetch");
    };
    assert_eq!(*module, Some(ModuleType::Json));
    assert!(url.ends_with("/m.json"));
    page.deliver(*id, url, "application/json", br#"{"m":1}"#);

    // Subsequent imports of preloaded JSON, CSS, and syntax-error JSON reuse module map without re-fetching.
    page.run(
        r#"
        (async () => {
          const j = await import("./pre.json", { with: { type: "json" } });
          const c = await import("./pre.css", { with: { type: "css" } });
          let syn = "none";
          try {
            await import("./bad-syntax.json", { with: { type: "json" } });
          } catch (e) {
            syn = e.name;
          }
          window.log.push("reuse:" + j.default.preloaded + ":" + c.default.cssRules[0].selectorText + ":" + syn);
          document.getElementById("out").textContent = window.log.join(",");
        })();
        "#,
    );
    assert!(
        page.sink.take().is_empty(),
        "preloaded modules must not be re-fetched on import()"
    );

    assert_eq!(
        page.text("out"),
        "error:text-unsup,load:json-ok,load:css-ok,load:json-syntax,error:json-mime,error:css-mime,load:media-empty,load:media-toggle,reuse:true:.pre:SyntaxError"
    );
}
