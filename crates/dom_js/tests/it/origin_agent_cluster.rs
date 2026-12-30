//! `window.originAgentCluster`, `document.domain` getter, and `dom::AgentCluster`
//! keying across frames, popups, remote-to-local swaps, and workers.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use dom::NodeId;
use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FetchOrigin, FrameClient, FrameId, LoadSink,
    NewWindow, NewWindowAsked, OpenedPage, SandboxFlags, ScriptEngine, WorkerEngine,
    WorkerGlobalHost, WorkerGlobalParams,
};
use dom_js::{V8Engine, V8WorkerEngine};
use protocol::RemoteFrameToken;

use crate::frames::{created, engine, log, run};

struct NullLoadSink;
impl LoadSink for NullLoadSink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn start_image_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_script_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &dom::ScriptRequest,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

#[derive(Clone, Default)]
struct OpenClient;
impl FrameClient for OpenClient {
    fn title_changed(&mut self, _: &str) {}
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}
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
    fn create_new_window(&mut self, _: &NewWindowAsked<'_>) -> NewWindow {
        let local_token = dom_api::new_frame_token();
        let devtools_token = DevToolsFrameToken(local_token.0);
        NewWindow::Opened(Box::new(OpenedPage {
            local_token,
            devtools_token,
            hosts: dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(Self)),
                load_sink: Some(Box::new(NullLoadSink)),
                input_monitor: None,
            },
            initial_loader: Some(99),
            focused: true,
            hidden: false,
        }))
    }
}

fn eval_str(engine: &mut V8Engine, frame: FrameId, url: &str, expr: &str) -> String {
    let source = format!("window.__eval_res = String({expr});");
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source: &source,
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
    let mut results = Vec::new();
    engine
        .execute_webdriver_script(frame, 1, "return window.__eval_res;", &[], false)
        .expect("webdriver script");
    results.extend(engine.take_webdriver_results());
    let (_, value) = results.pop().expect("webdriver result");
    match value.expect("script succeeded") {
        dom_api::WebDriverValue::String(s) => s,
        other => panic!("expected string, got {other:?}"),
    }
}

#[test]
fn window_origin_agent_cluster_reflects_commit_and_is_absent_on_worker() {
    for origin_keyed in [true, false] {
        let mut engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = engine.create_page();
        let tok = dom_api::new_frame_token();
        let root = engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
        engine
            .create_sandboxed_window(
                root,
                "https://a.example.test/",
                Instant::now(),
                SandboxFlags::NONE,
                false,
                true,
                origin_keyed,
                None,
            )
            .expect("window");
        let got = eval_str(
            &mut engine,
            root,
            "https://a.example.test/",
            "JSON.stringify({ has: 'originAgentCluster' in self, val: self.originAgentCluster })",
        );
        assert_eq!(
            got,
            format!(r#"{{"has":true,"val":{origin_keyed}}}"#),
            "origin_keyed={origin_keyed}"
        );
    }

    // WorkerGlobalScope must NOT expose `originAgentCluster`.
    struct NoopWorkerHost(Arc<Mutex<Vec<String>>>);
    impl WorkerGlobalHost for NoopWorkerHost {
        fn post_to_owner(&self, message: dom::SerializedMessage) {
            let text = String::from_utf8_lossy(&message.bytes).into_owned();
            self.0.lock().unwrap().push(text);
        }
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript::default()
        }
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

    let sent = Arc::new(Mutex::new(Vec::new()));
    let url = url::Url::parse("https://a.example.test/worker.js").unwrap();
    let mut worker = V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    worker.create_global(
        WorkerGlobalParams {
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
            content_security_policies: std::sync::Arc::default(),
        },
        Box::new(NoopWorkerHost(sent.clone())),
    );
    assert_eq!(
        worker.run_classic_script(&ClassicScript {
            source: "postMessage(('originAgentCluster' in self) ? 'PRESENT' : 'ABSENT');",
            url: url.as_str(),
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        }),
        dom_api::ScriptRunOutcome::Ran
    );
    let messages = sent.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0].contains("ABSENT"),
        "WorkerGlobalScope must not define originAgentCluster: {messages:?}"
    );
}

#[test]
fn origin_agent_cluster_survives_iframe_removal_and_inherits_across_blank_popup_and_swap() {
    // Site-keyed parent: initial `about:blank` iframe inherits `false`,
    // sandboxed opaque iframe gets `true`, and both survive `iframe.remove()`.
    let mut engine = engine();
    let top = engine.top_frame();
    let top_doc = engine
        .create_sandboxed_window(
            top,
            "https://a.example.test/",
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            false,
            None,
        )
        .expect("top window");
    run(
        &mut engine,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         var f1 = document.createElement('iframe');
         document.body.appendChild(f1);
         var w1 = f1.contentWindow;
         log.push(self.originAgentCluster, w1.originAgentCluster);
         f1.remove();
         log.push(w1.originAgentCluster);

         var f2 = document.createElement('iframe');
         f2.sandbox = 'allow-scripts';
         document.body.appendChild(f2);",
    );
    let made = created(&mut engine, &[]);
    let child2 = made[0].0;
    // Even if committed with `origin_agent_cluster: false`, SandboxFlags::ORIGIN
    // forces opaque origin => originAgentCluster === true.
    let doc2 = engine
        .create_sandboxed_window(
            child2,
            "https://a.example.test/sand",
            Instant::now(),
            SandboxFlags::ORIGIN,
            false,
            true,
            false,
            None,
        )
        .expect("sandboxed child");
    assert!(
        engine
            .dom_mut()
            .read(|cx| cx.document_origin_agent_cluster(doc2.get(cx.gc)))
    );
    assert_eq!(log(&mut engine), "false / false / false");

    // An `about:blank` of another document's origin is keyed as that one
    // is: site-keyed (`false`), whatever its own commit says.
    run(
        &mut engine,
        "var f3 = document.createElement('iframe');
         document.body.appendChild(f3);",
    );
    let made3 = created(&mut engine, &[child2]);
    let child3 = made3[0].0;
    let blank_doc = engine
        .create_sandboxed_window(
            child3,
            "about:blank",
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            true,
            Some(&top_doc),
        )
        .expect("about:blank");
    assert!(
        !engine
            .dom_mut()
            .read(|cx| cx.document_origin_agent_cluster(blank_doc.get(cx.gc))),
        "an origin's source's site-keyed OAC must carry over"
    );

    // `window.open()` initial `about:blank` inherits opener's `originAgentCluster`.
    for origin_keyed in [true, false] {
        let mut popup_engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = popup_engine.create_page();
        let tok = dom_api::new_frame_token();
        let root = popup_engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
        popup_engine
            .local_root(root)
            .unwrap()
            .bind_hosts(dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(OpenClient)),
                ..Default::default()
            });
        let url = "https://a.example.test/opener";
        popup_engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                false,
                dom_api::is_url_potentially_trustworthy(url),
                origin_keyed,
                None,
            )
            .expect("opener");
        let got = eval_str(
            &mut popup_engine,
            root,
            url,
            "(() => { const w = window.open(); return w.originAgentCluster; })()",
        );
        assert_eq!(
            got,
            origin_keyed.to_string(),
            "popup origin_keyed={origin_keyed}"
        );
    }

    // And its opener's Content Security Policies (its policy container's):
    // the same list, not a copy.
    {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};

        let mut popup_engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = popup_engine.create_page();
        let tok = dom_api::new_frame_token();
        let root = popup_engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
        popup_engine
            .local_root(root)
            .unwrap()
            .bind_hosts(dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(OpenClient)),
                ..Default::default()
            });
        let url = "https://a.example.test/opener";
        let opener = popup_engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                false,
                true,
                true,
                None,
            )
            .expect("opener");
        let policies: std::sync::Arc<[Policy]> = [Policy::parse(
            "img-src 'self'",
            Disposition::Enforce,
            Delivery::Header,
            &SelfSource::new("https", "a.example.test", Some(443)),
        )]
        .into();
        popup_engine.dom_mut().read(|cx| {
            cx.set_document_content_security_policies(opener.get(cx.gc), policies.clone());
        });
        assert_eq!(
            eval_str(&mut popup_engine, root, url, "window.open().location.href"),
            "about:blank"
        );
        let opened: Vec<std::sync::Arc<[Policy]>> = popup_engine.dom_mut().read(|cx| {
            cx.pages()
                .into_iter()
                .filter_map(|page| cx.frame_document(cx.page_main_frame(page)?))
                .filter(|document| cx.node_id(*document) != cx.node_id(opener.get(cx.gc)))
                .map(|document| cx.document_content_security_policies(document))
                .collect()
        });
        let [popup] = opened.as_slice() else {
            panic!("one window opened: {}", opened.len());
        };
        assert!(std::sync::Arc::ptr_eq(popup, &policies));
    }

    // `swap_remote_to_local` initial `about:blank` inherits parent's `originAgentCluster`.
    for origin_keyed in [true, false] {
        let mut swap_engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = swap_engine.create_page();
        let main_tok = dom_api::new_frame_token();
        let root = swap_engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
        swap_engine
            .local_root(root)
            .unwrap()
            .bind_hosts(dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(OpenClient)),
                ..Default::default()
            });
        let url = "https://a.example.test/";
        swap_engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                false,
                dom_api::is_url_potentially_trustworthy(url),
                origin_keyed,
                None,
            )
            .expect("parent");
        swap_engine.run_classic_script(
            root,
            &ClassicScript {
                source: "document.appendChild(document.createElement('html'))
                    .appendChild(document.createElement('body'))
                    .appendChild(document.createElement('iframe')).id = 'f';",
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
        let child_id = swap_engine.child_frames(root)[0];
        let child_tok = swap_engine.frame_token(child_id).unwrap();
        let remote = RemoteFrameToken([0x42; 16]);
        swap_engine
            .swap_local_to_remote(
                child_tok,
                remote,
                protocol::renderer::FrameReplicationState::default(),
            )
            .expect("made remote");
        let new_local = dom_api::new_frame_token();
        swap_engine
            .swap_remote_to_local(
                remote,
                new_local,
                DevToolsFrameToken(new_local.0),
                SandboxFlags::NONE,
            )
            .expect("made local");
        let got = eval_str(
            &mut swap_engine,
            root,
            url,
            "document.getElementById('f').contentWindow.originAgentCluster",
        );
        assert_eq!(
            got,
            origin_keyed.to_string(),
            "swap origin_keyed={origin_keyed}"
        );
    }
}

#[test]
fn document_domain_getter_covers_tuple_ip_opaque_and_windowless_documents() {
    for (url, expected_domain) in [
        ("https://sub.example.test:8443/path?q=1", "sub.example.test"),
        ("http://127.0.0.1:8080/page", "127.0.0.1"),
        ("http://[::1]:8080/page", "[::1]"),
        ("data:text/html,<p>hi</p>", ""),
        ("about:blank", ""),
    ] {
        let mut engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = engine.create_page();
        let tok = dom_api::new_frame_token();
        let root = engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
        engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                false,
                dom_api::is_url_potentially_trustworthy(url),
                true,
                None,
            )
            .expect("window");
        let got = eval_str(&mut engine, root, url, "document.domain");
        assert_eq!(got, expected_domain, "url={url}");
    }

    // Windowless documents inherit creator's origin (`new Document()`,
    // `createHTMLDocument()`, `createDocument()`, `DOMParser`,
    // `parseHTMLUnsafe`), while a `<template>`'s contents' owner document
    // has an opaque origin.
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let tok = dom_api::new_frame_token();
    let root = engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
    let url = "https://sub.example.test:8443/index.html";
    engine
        .create_sandboxed_window(
            root,
            url,
            Instant::now(),
            SandboxFlags::NONE,
            false,
            dom_api::is_url_potentially_trustworthy(url),
            true,
            None,
        )
        .expect("window");
    let got = eval_str(
        &mut engine,
        root,
        url,
        "(() => {
           document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
           const f = document.body.appendChild(document.createElement('iframe'));
           return JSON.stringify({
             doc: document.domain,
             blank: f.contentDocument.domain,
             ctor: new Document().domain,
             htmlDoc: document.implementation.createHTMLDocument().domain,
             xmlDoc: document.implementation.createDocument(null, '').domain,
             parser: new DOMParser().parseFromString('<p>a</p>', 'text/html').domain,
             template: document.createElement('template').content.ownerDocument.domain,
             unsafeParse: Document.parseHTMLUnsafe('<p>a</p>').domain,
           });
         })()",
    );
    assert_eq!(
        got,
        r#"{"doc":"sub.example.test","blank":"sub.example.test","ctor":"sub.example.test","htmlDoc":"sub.example.test","xmlDoc":"sub.example.test","parser":"sub.example.test","template":"","unsafeParse":"sub.example.test"}"#
    );

    // Sandboxed document with `SandboxFlags::ORIGIN` returns empty string.
    let mut sand_engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = sand_engine.create_page();
    let tok = dom_api::new_frame_token();
    let root = sand_engine.create_local_root(page, tok, DevToolsFrameToken(tok.0));
    sand_engine
        .create_sandboxed_window(
            root,
            url,
            Instant::now(),
            SandboxFlags::ORIGIN,
            false,
            dom_api::is_url_potentially_trustworthy(url),
            true,
            None,
        )
        .expect("sandboxed");
    assert_eq!(eval_str(&mut sand_engine, root, url, "document.domain"), "");
}
