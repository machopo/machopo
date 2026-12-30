//! W3C Beacon `navigator.sendBeacon(url, data?)` and the shared 64 KiB
//! (`65_536` bytes) per-`ExecutionContext` keepalive quota shared with
//! `fetch(..., { keepalive: true })`.

use std::sync::Arc;
use std::time::Instant;

use dom::{BodyData, RequestCredentials, RequestMode, RequestRedirect};
use dom_api::{
    ClassicScript, EngineSettings, FetchedResponse, FetchedResponseBody, ScriptEngine,
    WorkerEngine, WorkerGlobalHost,
};
use dom_js::V8WorkerEngine;
use protocol::network::ResponseTainting;

use crate::fetch::{Sent, Sink};
use crate::history::Page;

struct DummyWorkerHost;

impl WorkerGlobalHost for DummyWorkerHost {
    fn post_to_owner(&self, _: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _: dom_api::WorkerError) {}
    fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
        dom_api::FetchedScript::default()
    }
    fn start_fetch(&self, _: &dom::FetchRequest) {}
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

fn take_fetches(sink: &Sink) -> Vec<dom::FetchRequest> {
    sink.take()
        .into_iter()
        .filter_map(|sent| match sent {
            Sent::Fetch(req, _) => Some(req),
            _ => None,
        })
        .collect()
}

fn ok_response(body: FetchedResponseBody) -> FetchedResponse {
    FetchedResponse {
        tainting: ResponseTainting::Basic,
        url: "https://a.test/endpoint".into(),
        redirected: false,
        status: 200,
        status_text: "OK".into(),
        headers: Vec::new(),
        body,
    }
}

#[test]
fn send_beacon_body_types_headers_modes_and_validation() {
    let mut page = Page::new("https://a.test/dir/page.html");
    let sink = Sink::on(&mut page);

    // WebIDL length, all BodyInit variants, and CORS mode selection.
    let res = page.eval(
        r#"
        const buf = new ArrayBuffer(4);
        new Uint8Array(buf).set([1, 2, 3, 4]);
        const view = new Uint8Array([5, 6]);
        const fd = new FormData();
        fd.append("k", "v");
        const params = new URLSearchParams("a=1&b=2");
        [
            Navigator.prototype.sendBeacon.length,
            navigator.sendBeacon("/b0"),
            navigator.sendBeacon("/b1", null),
            navigator.sendBeacon("/b2", "hello"),
            navigator.sendBeacon("/b3", buf),
            navigator.sendBeacon("/b4", view),
            navigator.sendBeacon("/b5", new Blob(["abc"])),
            navigator.sendBeacon("/b6", new Blob(["abc"], { type: "text/plain" })),
            navigator.sendBeacon("/b7", new Blob(["abc"], { type: "application/octet-stream" })),
            navigator.sendBeacon("/b8", fd),
            navigator.sendBeacon("/b9", params),
        ].join(",")
        "#,
    );
    assert_eq!(res, "1,true,true,true,true,true,true,true,true,true,true");

    let reqs = take_fetches(&sink);
    assert_eq!(reqs.len(), 10);
    for (i, req) in reqs.iter().enumerate() {
        assert_eq!(req.url, format!("https://a.test/b{i}"));
        assert_eq!(req.method, "POST");
        assert!(req.keepalive);
        assert!(req.is_beacon);
        assert!(!req.is_xhr);
        assert_eq!(req.credentials, RequestCredentials::Include);
        assert_eq!(req.redirect, RequestRedirect::Follow);
        assert_eq!(req.initiator, "https://a.test");
        assert_eq!(
            req.referrer.as_deref(),
            Some("https://a.test/dir/page.html")
        );
    }

    // 0 & 1: no payload / null -> no Content-Type, no-cors.
    assert_eq!(reqs[0].body, None);
    assert!(reqs[0].headers.is_empty());
    assert_eq!(reqs[0].mode, RequestMode::NoCors);
    assert_eq!(reqs[1].body, None);
    assert!(reqs[1].headers.is_empty());
    assert_eq!(reqs[1].mode, RequestMode::NoCors);

    // 2: string -> text/plain;charset=UTF-8, no-cors.
    assert_eq!(
        reqs[2].body.as_ref().and_then(BodyData::as_bytes),
        Some(&b"hello"[..])
    );
    assert_eq!(
        reqs[2].headers,
        vec![("Content-Type".into(), "text/plain;charset=UTF-8".into())]
    );
    assert_eq!(reqs[2].mode, RequestMode::NoCors);

    // 3 & 4: ArrayBuffer / ArrayBufferView -> no Content-Type, no-cors.
    assert_eq!(
        reqs[3].body.as_ref().and_then(BodyData::as_bytes),
        Some(&[1u8, 2, 3, 4][..])
    );
    assert!(reqs[3].headers.is_empty());
    assert_eq!(reqs[3].mode, RequestMode::NoCors);
    assert_eq!(
        reqs[4].body.as_ref().and_then(BodyData::as_bytes),
        Some(&[5u8, 6][..])
    );
    assert!(reqs[4].headers.is_empty());
    assert_eq!(reqs[4].mode, RequestMode::NoCors);

    // 5: Blob with empty type -> no Content-Type, no-cors.
    assert_eq!(
        reqs[5].body.as_ref().and_then(BodyData::as_bytes),
        Some(&b"abc"[..])
    );
    assert!(reqs[5].headers.is_empty());
    assert_eq!(reqs[5].mode, RequestMode::NoCors);

    // 6: Blob with CORS-safelisted type -> Content-Type, no-cors.
    assert_eq!(
        reqs[6].headers,
        vec![("Content-Type".into(), "text/plain".into())]
    );
    assert_eq!(reqs[6].mode, RequestMode::NoCors);

    // 7: Blob with non-CORS-safelisted type -> Content-Type, cors (triggers preflight).
    assert_eq!(
        reqs[7].headers,
        vec![("Content-Type".into(), "application/octet-stream".into())]
    );
    assert_eq!(reqs[7].mode, RequestMode::Cors);

    // 8: FormData -> multipart/form-data, no-cors.
    assert_eq!(reqs[8].headers.len(), 1);
    assert_eq!(reqs[8].headers[0].0, "Content-Type");
    assert!(
        reqs[8].headers[0]
            .1
            .starts_with("multipart/form-data; boundary=")
    );
    assert_eq!(reqs[8].mode, RequestMode::NoCors);

    // 9: URLSearchParams -> application/x-www-form-urlencoded;charset=UTF-8, no-cors.
    assert_eq!(
        reqs[9].body.as_ref().and_then(BodyData::as_bytes),
        Some(&b"a=1&b=2"[..])
    );
    assert_eq!(
        reqs[9].headers,
        vec![(
            "Content-Type".into(),
            "application/x-www-form-urlencoded;charset=UTF-8".into()
        )]
    );
    assert_eq!(reqs[9].mode, RequestMode::NoCors);

    // Release quota for those small requests before validation checks.
    for req in &reqs {
        page.engine.fetch_keepalive_finished(req.id);
    }

    // Validation errors: missing url, invalid url, non-http(s) scheme, ReadableStream.
    let errs = page.eval(
        r#"
        const check = fn => { try { return String(fn()); } catch (e) { return e.name; } };
        [
            check(() => navigator.sendBeacon()),
            check(() => navigator.sendBeacon("http://[")),
            check(() => navigator.sendBeacon("data:text/plain,hi")),
            check(() => navigator.sendBeacon("blob:https://a.test/1")),
            check(() => navigator.sendBeacon("ftp://a.test/x")),
            check(() => navigator.sendBeacon("javascript:void(0)")),
            check(() => navigator.sendBeacon("/ok", new ReadableStream())),
        ].join(",")
        "#,
    );
    assert_eq!(
        errs,
        "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
    assert!(take_fetches(&sink).is_empty());

    // Discarded iframe: invalid inputs still throw TypeError; valid call returns false.
    let detached = page.eval(
        r#"
        const f = document.body.appendChild(document.createElement("iframe"));
        const nav = f.contentWindow.navigator;
        f.remove();
        const check = fn => { try { return String(fn()); } catch (e) { return e.name; } };
        [
            check(() => nav.sendBeacon("ftp://a.test/x")),
            check(() => nav.sendBeacon("/ok", new ReadableStream())),
            check(() => nav.sendBeacon("/ok", "hi")),
        ].join(",")
        "#,
    );
    assert_eq!(detached, "TypeError,TypeError,false");
    assert!(take_fetches(&sink).is_empty());
}

#[test]
fn send_beacon_always_parses_url_as_utf8() {
    let mut page = Page::new("https://a.test/page.html");
    let sink = Sink::on(&mut page);
    // Switch document character encoding to EUC-KR; sendBeacon must still
    // percent-encode the query string in UTF-8 per W3C Beacon §3.1.
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_encoding(doc, encoding_rs::EUC_KR);
    });

    assert_eq!(
        page.eval(r#"navigator.sendBeacon("/echo?icon=\uc544\uc774\ucf58", "x")"#),
        "true"
    );
    let reqs = take_fetches(&sink);
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].url,
        "https://a.test/echo?icon=%EC%95%84%EC%9D%B4%EC%BD%98"
    );
}

#[test]
fn shared_64kib_keepalive_quota_between_send_beacon_and_fetch() {
    let mut page = Page::new("https://a.test/");
    let sink = Sink::on(&mut page);

    // 65,537 bytes fails immediately for both sendBeacon() and fetch(keepalive).
    page.eval(
        r#"
        globalThis._over = [];
        globalThis._over.push(String(navigator.sendBeacon("/a", "x".repeat(65537))));
        fetch("/b", { method: "POST", keepalive: true, body: "x".repeat(65537) }).then(
            () => globalThis._over.push("resolved"),
            e => globalThis._over.push("rejected:" + e.name),
        );
        0
        "#,
    );
    assert_eq!(
        page.eval("globalThis._over.join(',')"),
        "false,rejected:TypeError"
    );
    assert!(take_fetches(&sink).is_empty());

    // Fill exact 65,536 bytes via sendBeacon(): 0-byte beacon & 0-byte fetch still succeed,
    // while 1-byte beacon returns false and 1-byte keepalive fetch rejects with TypeError.
    page.eval(
        r#"
        globalThis._full = [];
        globalThis._full.push(String(navigator.sendBeacon("/full", "a".repeat(65536))));
        globalThis._full.push(String(navigator.sendBeacon("/empty-str", "")));
        globalThis._full.push(String(navigator.sendBeacon("/empty-null", null)));
        globalThis._full.push(String(navigator.sendBeacon("/plus1", "b")));
        fetch("/fetch-plus1", { method: "POST", keepalive: true, body: "b" }).then(
            () => globalThis._full.push("f1:ok"),
            e => globalThis._full.push("f1:" + e.name),
        );
        fetch("/fetch-empty", { method: "POST", keepalive: true, body: "" }).then(
            () => globalThis._full.push("f0:ok"),
            e => globalThis._full.push("f0:" + e.name),
        );
        0
        "#,
    );
    assert_eq!(
        page.eval("globalThis._full.join(',')"),
        "true,true,true,false,f1:TypeError"
    );
    let sent = take_fetches(&sink);
    // full (65536), empty-str (0), empty-null (0), fetch-empty (0).
    assert_eq!(sent.len(), 4);
    let full_id = sent[0].id;
    let fetch_empty_id = sent[3].id;
    page.engine.fetch_response(
        fetch_empty_id,
        Ok(ok_response(FetchedResponseBody::Inline(Arc::from([])))),
    );
    assert_eq!(
        page.eval("globalThis._full.join(',')"),
        "true,true,true,false,f1:TypeError,f0:ok"
    );

    // Releasing full_id frees 65,536 bytes (and a second release is idempotent).
    page.engine.fetch_keepalive_finished(full_id);
    page.engine.fetch_keepalive_finished(full_id);

    // Streaming keepalive fetch holds quota past header arrival (`fetch_response` with Stream)
    // until `fetch_keepalive_finished` fires; aborted keepalive fetch releases immediately.
    page.eval(
        r#"
        globalThis._ctrl = new AbortController();
        globalThis._streamRes = null;
        fetch("/stream", { method: "POST", keepalive: true, body: "s".repeat(65535) }).then(
            r => { globalThis._streamRes = r.status; }
        );
        fetch("/abortable", {
            method: "POST",
            keepalive: true,
            body: "z",
            signal: globalThis._ctrl.signal,
        }).catch(() => {});
        // Full now (65535 + 1 = 65536).
        globalThis._atCap = navigator.sendBeacon("/blocked", "q");
        globalThis._ctrl.abort();
        // Aborting the 1-byte fetch frees 1 byte, not 2.
        globalThis._twoFail = navigator.sendBeacon("/two", "qq");
        globalThis._oneOk = navigator.sendBeacon("/one", "q");
        0
        "#,
    );
    assert_eq!(
        page.eval("[globalThis._atCap, globalThis._twoFail, globalThis._oneOk].join(',')"),
        "false,false,true"
    );
    let sent = take_fetches(&sink);
    assert_eq!(sent.len(), 3);
    let stream_fetch_id = sent[0].id;
    let one_beacon_id = sent[2].id;
    page.engine.fetch_keepalive_finished(one_beacon_id);

    // Deliver streaming response headers: Promise resolves, yet the 65,535 bytes stay reserved!
    page.engine.fetch_response(
        stream_fetch_id,
        Ok(ok_response(FetchedResponseBody::Stream(999))),
    );
    assert_eq!(
        page.eval("[globalThis._streamRes, navigator.sendBeacon('/still-held', 'ab')].join(',')"),
        "200,false"
    );
    assert!(take_fetches(&sink).is_empty());

    // Now finish the stream -> 65,535 bytes released -> full 65,536-byte beacon succeeds.
    page.engine.fetch_keepalive_finished(stream_fetch_id);
    assert_eq!(
        page.eval("navigator.sendBeacon('/after-stream', 'w'.repeat(65536))"),
        "true"
    );
    let after = take_fetches(&sink);
    assert_eq!(after.len(), 1);

    // Child iframe has an independent ExecutionContext keepalive quota.
    assert_eq!(
        page.eval(
            r#"
            const f = document.body.appendChild(document.createElement("iframe"));
            f.contentWindow.navigator.sendBeacon("/child", "c".repeat(65536))
            "#
        ),
        "true"
    );
    assert_eq!(take_fetches(&sink).len(), 1);
    page.engine.fetch_keepalive_finished(after[0].id);

    // Inline keepalive fetch releases quota immediately on `fetch_response`, and
    // network error (`Err(())`) also releases immediately.
    page.eval(
        r#"
        fetch("/inline", { method: "POST", keepalive: true, body: "i".repeat(65536) }).catch(() => {});
        0
        "#,
    );
    let inline_req = take_fetches(&sink);
    assert_eq!(inline_req.len(), 1);
    page.engine.fetch_response(
        inline_req[0].id,
        Ok(ok_response(FetchedResponseBody::Inline(Arc::from([])))),
    );
    assert_eq!(
        page.eval("navigator.sendBeacon('/after-inline', 'k'.repeat(65536))"),
        "true"
    );
    let after_inline = take_fetches(&sink);
    assert_eq!(after_inline.len(), 1);
    page.engine.fetch_keepalive_finished(after_inline[0].id);

    page.eval(
        r#"
        fetch("/err", { method: "POST", keepalive: true, body: "e".repeat(65536) }).catch(() => {});
        0
        "#,
    );
    let err_req = take_fetches(&sink);
    assert_eq!(err_req.len(), 1);
    page.engine.fetch_response(err_req[0].id, Err(()));
    assert_eq!(
        page.eval("navigator.sendBeacon('/after-err', 'm'.repeat(65536))"),
        "true"
    );
}

#[test]
fn worker_has_no_send_beacon_and_enforces_keepalive_quota() {
    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
        let parsed = url::Url::parse("https://example.test/w.js").unwrap();
        engine.create_global(
            dom_api::WorkerGlobalParams {
                url: parsed.clone(),
                origin: parsed.origin(),
                name: String::new(),
                time_origin: Instant::now(),
                user_agent: site::user_agent::user_agent(),
                accept_languages: Default::default(),
                webdriver: false,
                module: false,
                cross_origin_isolated: false,
                is_secure_context: true,
                prohibits_mixed_security_contexts: true,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                agent_cluster: dom::AgentCluster::origin_keyed(0, parsed.origin()),
                referrer_policy: dom::ReferrerPolicy::Default,
                content_security_policies: std::sync::Arc::default(),
            },
            Box::new(DummyWorkerHost),
        );
        engine.run_classic_script(&ClassicScript {
            source: r#"
                globalThis._res = [];
                globalThis._res.push('sendBeacon' in navigator);
                globalThis._res.push('sendBeacon' in WorkerNavigator.prototype);
                fetch('/k1', { method: 'POST', keepalive: true, body: 'x'.repeat(65536) }).catch(() => {});
                fetch('/k2', { method: 'POST', keepalive: true, body: 'y' }).then(
                    () => globalThis._res.push('k2:ok'),
                    e => globalThis._res.push('k2:' + e.name),
                );
            "#,
            url: "https://example.test/w.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });
        engine.run_classic_script(&ClassicScript {
            source: "testRunner.reportHarnessResults(globalThis._res.join(','));",
            url: "https://example.test/w.js",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });
        assert_eq!(
            engine.take_harness_results().as_deref(),
            Some("false,false,k2:TypeError"),
            "worker kind {kind:?}"
        );
    }
}
