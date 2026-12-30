//! W3C Reporting API (`ReportingObserver`, `Report`, `ReportBody`,
//! `TestReportBody`) integration tests in V8 Window and Worker realms.

use std::time::Instant;

use dom::{DomString, ReportBodyKind};
use dom_api::{
    ClassicScript, EngineSettings, ScriptEngine, WorkerEngine, WorkerGlobalHost, WorkerGlobalParams,
};
use protocol::BoundedString;
use protocol::reporting::{
    WireCoepReportBody, WireCspViolationBody, WireDeliveredReport, WireReportBody,
};

use crate::history::Page;

struct ReportingPage {
    // Drop the GC root before the engine's Elise heap.
    document: dom::NodeRoot,
    page: Page,
}

impl ReportingPage {
    fn new(url: &str) -> Self {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let document = engine
            .create_window(engine.top_frame(), url, Instant::now())
            .expect("a window");
        let mut page = Page::of(engine);
        page.eval(
            "document.appendChild(document.createElement('html')).appendChild(document.createElement('body')); 0",
        );
        Self { page, document }
    }

    fn eval(&mut self, source: &str) -> String {
        self.page.eval(source)
    }

    fn deliver_test_report(&mut self, url: &str, message: &str) {
        let wire = WireDeliveredReport {
            report_type: BoundedString::try_new("test").expect("bounded"),
            url: BoundedString::try_new(url).expect("bounded"),
            body: WireReportBody::Test {
                message: BoundedString::try_new(message).expect("bounded"),
            },
        };
        self.page.engine.dom_mut().mutate(|cx| {
            let window = cx.window_of(self.document.get(cx.gc)).expect("window");
            let context = cx.window_context(window);
            dom_api::reporting::deliver_report_to_context(cx, context, &wire);
        });
    }

    fn queue_typed_report(&mut self, report_type: &str, url: &str, message: &str) {
        self.page.engine.dom_mut().mutate(|cx| {
            let window = cx.window_of(self.document.get(cx.gc)).expect("window");
            let context = cx.window_context(window);
            let _ = cx.queue_report(
                context,
                DomString::new(report_type),
                DomString::new(url),
                ReportBodyKind::Test {
                    message: DomString::new(message),
                },
            );
        });
    }

    fn run_all_due_tasks(&mut self) {
        self.page.engine.run_all_due_tasks();
    }
}

#[test]
fn reporting_observer_exposure_and_no_interface_objects() {
    let mut page = ReportingPage::new("https://example.test/");
    assert_eq!(
        page.eval(
            "[typeof ReportingObserver, 'ReportingObserver' in window, \
             typeof Report, 'Report' in window, \
             typeof ReportBody, 'ReportBody' in window, \
             typeof TestReportBody, 'TestReportBody' in window, \
             typeof CSPViolationReportBody, 'CSPViolationReportBody' in window, \
             (() => { try { new ReportingObserver(123); return 'ok'; } catch (e) { return e.name; } })(), \
             (() => { try { ReportingObserver(() => {}); return 'ok'; } catch (e) { return e.name; } })()\
             ].join(',')"
        ),
        "function,true,undefined,false,undefined,false,undefined,false,undefined,false,TypeError,TypeError"
    );
}

#[test]
fn reporting_observer_delivery_to_json_types_and_take_records() {
    let mut page = ReportingPage::new("https://example.test/page");
    page.eval(
        "var got = []; \
         var filtered = []; \
         var allEmpty = []; \
         var obs = new ReportingObserver(function(reports, observer) { \
             got.push({ \
                 thisOk: this === obs, \
                 argOk: observer === obs, \
                 len: reports.length, \
                 items: reports.map(r => ({ \
                     type: r.type, \
                     url: r.url, \
                     msg: r.body.message, \
                     jsonEq: JSON.stringify(r) === JSON.stringify(r.toJSON()), \
                     bodyJsonEq: JSON.stringify(r.body) === JSON.stringify(r.body.toJSON()), \
                     json: JSON.stringify(r), \
                 })) \
             }); \
         }); \
         obs.observe(); \
         var fObs = new ReportingObserver(rs => filtered.push(rs.map(r => r.body.message)), { types: ['other'] }); \
         fObs.observe(); \
         var eObs = new ReportingObserver(rs => allEmpty.push(rs.map(r => r.body.message)), { types: [] }); \
         eObs.observe(); 0",
    );

    page.deliver_test_report("https://example.test/page", "hello");
    assert_eq!(page.eval("got.length"), "0", "delivery must be async task");

    // takeRecords() drains synchronously before the task runs.
    assert_eq!(
        page.eval(
            "eObs.takeRecords().map(r => r.body.message).join(',') + '|' + eObs.takeRecords().length"
        ),
        "hello|0"
    );

    page.run_all_due_tasks();

    assert_eq!(
        page.eval("allEmpty.length"),
        "0",
        "drained observer must not fire"
    );
    assert_eq!(
        page.eval("filtered.length"),
        "0",
        "non-matching type must not fire"
    );
    assert_eq!(
        page.eval(
            "[got.length, got[0].thisOk, got[0].argOk, got[0].len, \
             got[0].items[0].type, got[0].items[0].url, got[0].items[0].msg, \
             got[0].items[0].jsonEq, got[0].items[0].bodyJsonEq, got[0].items[0].json].join('|')"
        ),
        "1|true|true|1|test|https://example.test/page|hello|true|true|{\"type\":\"test\",\"url\":\"https://example.test/page\",\"body\":{\"message\":\"hello\"}}"
    );
}

#[test]
fn reporting_observer_buffered_order_cap_disconnect_and_nested() {
    let mut page = ReportingPage::new("https://example.test/");

    // Queue 105 'test' reports interleaved with an 'alpha' report to test
    // per-type 100 cap AND cross-type global generation order.
    for idx in 0..50 {
        page.deliver_test_report("https://example.test/", &format!("t{idx}"));
    }
    page.queue_typed_report("alpha", "https://example.test/", "mid-alpha");
    for idx in 50..105 {
        page.deliver_test_report("https://example.test/", &format!("t{idx}"));
    }

    page.eval(
        "var buf = []; \
         var obs = new ReportingObserver(rs => buf.push(rs.map(r => r.type + ':' + r.body.message)), { buffered: true }); \
         obs.observe(); \
         obs.observe(); 0",
    );
    page.run_all_due_tasks();

    assert_eq!(
        page.eval(
            "[buf.length, buf[0].length, buf[0][0], buf[0][45], buf[0][46], buf[0][100]].join('|')"
        ),
        "1|101|test:t5|alpha:mid-alpha|test:t50|test:t104"
    );

    // disconnect() must preserve already-queued reports while stopping future ones.
    page.eval(
        "var disc = []; \
         var dObs = new ReportingObserver(rs => disc.push(rs.map(r => r.body.message))); \
         dObs.observe(); 0",
    );
    page.deliver_test_report("https://example.test/", "before-disconnect");
    page.eval("dObs.disconnect(); 0");
    page.deliver_test_report("https://example.test/", "after-disconnect");
    page.run_all_due_tasks();
    assert_eq!(
        page.eval("JSON.stringify(disc)"),
        r#"[["before-disconnect"]]"#
    );

    // Nested buffered observer registered inside a callback runs in a follow-up task.
    page.eval(
        "var nested = []; \
         var outer = new ReportingObserver(rs => { \
             nested.push('outer:' + rs[0].body.message); \
             var inner = new ReportingObserver(irs => nested.push('inner:' + irs.length), { buffered: true, types: ['alpha'] }); \
             inner.observe(); \
         }, { types: ['test'] }); \
         outer.observe(); 0",
    );
    page.deliver_test_report("https://example.test/", "trigger-nested");
    page.run_all_due_tasks();
    assert_eq!(
        page.eval("JSON.stringify(nested)"),
        r#"["outer:trigger-nested","inner:1"]"#
    );
}

#[test]
fn reporting_observer_works_in_dedicated_worker() {
    let mut worker = dom_js::V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let tokens = dom::TaskTokens::new();
    worker.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            task_waker: Some(tokens.waker()),
            ..Default::default()
        },
        ..Default::default()
    });
    let url = url::Url::parse("https://example.test/worker.js").expect("url");
    let origin = url.origin();
    let params = WorkerGlobalParams {
        url,
        origin: origin.clone(),
        name: String::new(),
        module: false,
        time_origin: Instant::now(),
        cross_origin_isolated: false,
        is_secure_context: true,
        prohibits_mixed_security_contexts: true,
        insecure_requests_policy:
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
        agent_cluster: dom::AgentCluster::origin_keyed(0, origin),
        user_agent: String::new(),
        accept_languages: Default::default(),
        webdriver: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        content_security_policies: std::sync::Arc::default(),
    };
    worker.create_global(params, Box::new(NoopWorkerHost));
    let outcome = worker.run_classic_script(&ClassicScript {
        source: "var seen = []; \
                 var exposed = [typeof ReportingObserver, typeof Report, typeof ReportBody].join(','); \
                 var obs = new ReportingObserver(rs => { \
                     seen.push(rs[0].type + ':' + rs[0].body.message + ':' + JSON.stringify(rs[0])); \
                     testRunner.reportHarnessResults(exposed + '|' + seen.join(';')); \
                 }); \
                 obs.observe();",
        url: "https://example.test/worker.js",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    assert_eq!(outcome, dom_api::ScriptRunOutcome::Ran);
    worker.deliver_report(&WireDeliveredReport {
        report_type: BoundedString::try_new("test").expect("bounded"),
        url: BoundedString::try_new("https://example.test/worker.js").expect("bounded"),
        body: WireReportBody::Test {
            message: BoundedString::try_new("from-worker").expect("bounded"),
        },
    });
    loop {
        let due = tokens.take_due();
        if due.is_empty() {
            break;
        }
        for number in due {
            let _ = worker.run_dom_task(number);
        }
    }
    assert_eq!(
        worker.take_harness_results().as_deref(),
        Some(
            "function,undefined,undefined|test:from-worker:{\"type\":\"test\",\"url\":\"https://example.test/worker.js\",\"body\":{\"message\":\"from-worker\"}}"
        )
    );
}

#[test]
fn csp_violation_delivers_report_body_without_observer_dedup_and_dedups_network_queue() {
    let mut page = ReportingPage::new("https://example.test/doc.html#secret");
    let doc_url = url::Url::parse("https://example.test/doc.html#secret").unwrap();
    let policies = site::csp::parse(
        "img-src 'none'; report-to csp-ep; report-uri /ignored",
        site::csp::Disposition::Enforce,
        site::csp::Delivery::Header,
        &site::csp::SelfSource::of_url(&doc_url),
    );
    page.page.engine.dom_mut().mutate(|cx| {
        let doc = page.document.get(cx.gc);
        cx.set_document_content_security_policies(doc, std::sync::Arc::from(policies));
    });

    page.eval(
        "var seen = []; \
         var obs = new ReportingObserver(rs => { \
             for (const r of rs) { \
                 seen.push({ \
                     type: r.type, \
                     url: r.url, \
                     documentURL: r.body.documentURL, \
                     referrer: r.body.referrer, \
                     blockedURL: r.body.blockedURL, \
                     effectiveDirective: r.body.effectiveDirective, \
                     originalPolicy: r.body.originalPolicy, \
                     sourceFile: r.body.sourceFile, \
                     sample: r.body.sample, \
                     disposition: r.body.disposition, \
                     statusCode: r.body.statusCode, \
                     lineNumber: r.body.lineNumber, \
                     columnNumber: r.body.columnNumber, \
                     jsonEq: JSON.stringify(r) === JSON.stringify(r.toJSON()), \
                     bodyJson: JSON.stringify(r.body), \
                 }); \
             } \
         }, { types: ['csp-violation'] }); \
         obs.observe(); 0",
    );

    // Trigger two identical blocked URLs and one distinct blocked URL.
    page.page.engine.dom_mut().mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let ctx = dom::CspContext::document(doc);
        let meta = site::csp::FetchMetadata::default();
        assert!(!cx.csp_allows_request(
            ctx,
            site::csp::RequestDestination::Image,
            &meta,
            "https://evil.test/a.png#frag"
        ));
        assert!(!cx.csp_allows_request(
            ctx,
            site::csp::RequestDestination::Image,
            &meta,
            "https://evil.test/a.png#other"
        ));
        assert!(!cx.csp_allows_request(
            ctx,
            site::csp::RequestDestination::Image,
            &meta,
            "https://evil.test/b.png"
        ));
    });

    // Network queue deduplicates identical (document_url, blocked_url, ...) tuples,
    // keeping 2 distinct entries and honoring report-to precedence over report-uri.
    let pending = page.page.engine.dom_mut().take_pending_csp_reports();
    assert_eq!(pending.len(), 2, "duplicate blocked URL must be deduped");
    assert_eq!(pending[0].report_to.as_deref(), Some("csp-ep"));
    assert!(pending[0].report_uris.is_empty());
    assert_eq!(pending[0].fields.blocked_url, "https://evil.test/a.png");
    assert_eq!(pending[1].fields.blocked_url, "https://evil.test/b.png");

    // ReportingObserver must NOT deduplicate: it receives all 3 violations.
    page.run_all_due_tasks();
    assert_eq!(page.eval("seen.length"), "3");
    assert_eq!(
        page.eval(
            "[seen[0].type, seen[0].url, seen[0].documentURL, seen[0].referrer, \
              seen[0].blockedURL, seen[0].effectiveDirective, seen[0].originalPolicy, \
              seen[0].sourceFile === null, seen[0].sample, seen[0].disposition, \
              seen[0].statusCode, seen[0].lineNumber === null, seen[0].columnNumber === null, \
              seen[0].jsonEq].join('|')"
        ),
        "csp-violation|https://example.test/doc.html|https://example.test/doc.html||https://evil.test/a.png|img-src|img-src 'none'; report-to csp-ep; report-uri /ignored|true||enforce|0|true|true|true"
    );
    assert_eq!(
        page.eval("seen[0].bodyJson"),
        r#"{"documentURL":"https://example.test/doc.html","referrer":"","blockedURL":"https://evil.test/a.png","effectiveDirective":"img-src","originalPolicy":"img-src 'none'; report-to csp-ep; report-uri /ignored","sourceFile":null,"sample":"","disposition":"enforce","statusCode":0,"lineNumber":null,"columnNumber":null}"#
    );

    // Browser-originated WireReportBody::CspViolation also delivers cleanly.
    let wire_fields = site::csp::CspViolationReportFields {
        document_url: "https://example.test/doc.html".to_owned(),
        referrer: String::new(),
        blocked_url: "https://example.test/doc.html".to_owned(),
        effective_directive: "frame-ancestors".to_owned(),
        original_policy: "frame-ancestors 'none'".to_owned(),
        source_file: None,
        sample: String::new(),
        disposition: site::csp::Disposition::Report,
        status_code: 200,
        line_number: None,
        column_number: None,
    };
    let wire = WireDeliveredReport {
        report_type: BoundedString::try_new("csp-violation").expect("bounded"),
        url: BoundedString::try_new("https://example.test/doc.html").expect("bounded"),
        body: WireReportBody::CspViolation(Box::new(WireCspViolationBody::from_fields(
            &wire_fields,
        ))),
    };
    page.page.engine.dom_mut().mutate(|cx| {
        let window = cx.window_of(page.document.get(cx.gc)).expect("window");
        let context = cx.window_context(window);
        dom_api::reporting::deliver_report_to_context(cx, context, &wire);
    });
    page.run_all_due_tasks();
    assert_eq!(
        page.eval(
            "[seen.length, seen[3].effectiveDirective, seen[3].disposition, seen[3].statusCode].join('|')"
        ),
        "4|frame-ancestors|report|200"
    );
}

#[test]
fn coep_report_body_exposes_attributes_omits_optional_destination_and_hides_constructor() {
    let mut page = ReportingPage::new("https://example.test/coep.html");
    assert_eq!(page.eval("typeof COEPReportBody"), "undefined");

    page.eval(
        "var seen = []; \
         var obs = new ReportingObserver(rs => { \
             for (const r of rs) { \
                 seen.push({ \
                     type: r.type, \
                     url: r.url, \
                     bodyType: r.body.type, \
                     blockedURL: r.body.blockedURL, \
                     destination: r.body.destination, \
                     disposition: r.body.disposition, \
                     json: JSON.stringify(r.toJSON()), \
                     bodyJson: JSON.stringify(r.body), \
                 }); \
             } \
         }, { types: ['coep'] }); \
         obs.observe(); 0",
    );

    let corp = site::reporting::CoepReportFields {
        report_type: site::reporting::CoepReportType::Corp,
        blocked_url: "https://other.test/script.js".to_owned(),
        destination: Some("script".to_owned()),
        disposition: site::reporting::ReportDisposition::Reporting,
    };
    let nav = site::reporting::CoepReportFields {
        report_type: site::reporting::CoepReportType::Navigation,
        blocked_url: "https://other.test/child.html".to_owned(),
        destination: None,
        disposition: site::reporting::ReportDisposition::Enforce,
    };
    for fields in [&corp, &nav] {
        let wire = WireDeliveredReport {
            report_type: BoundedString::try_new("coep").expect("bounded"),
            url: BoundedString::try_new("https://example.test/coep.html").expect("bounded"),
            body: WireReportBody::Coep(Box::new(WireCoepReportBody::from_fields(fields))),
        };
        page.page.engine.dom_mut().mutate(|cx| {
            let window = cx.window_of(page.document.get(cx.gc)).expect("window");
            let context = cx.window_context(window);
            dom_api::reporting::deliver_report_to_context(cx, context, &wire);
        });
    }
    page.run_all_due_tasks();

    assert_eq!(page.eval("seen.length"), "2");
    assert_eq!(
        page.eval(
            "[seen[0].type, seen[0].url, seen[0].bodyType, seen[0].blockedURL, seen[0].destination, seen[0].disposition].join('|')"
        ),
        "coep|https://example.test/coep.html|corp|https://other.test/script.js|script|reporting"
    );
    assert_eq!(
        page.eval("seen[0].bodyJson"),
        r#"{"type":"corp","blockedURL":"https://other.test/script.js","destination":"script","disposition":"reporting"}"#
    );
    assert_eq!(
        page.eval(
            "[seen[1].type, seen[1].bodyType, seen[1].blockedURL, seen[1].destination === null, seen[1].disposition].join('|')"
        ),
        "coep|navigation|https://other.test/child.html|true|enforce"
    );
    assert_eq!(
        page.eval("seen[1].bodyJson"),
        r#"{"type":"navigation","blockedURL":"https://other.test/child.html","disposition":"enforce"}"#
    );
}

struct NoopWorkerHost;

impl WorkerGlobalHost for NoopWorkerHost {
    fn post_to_owner(&self, _message: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _error: dom_api::WorkerError) {}
    fn fetch_script(&self, _url: &url::Url) -> dom_api::FetchedScript {
        None.into()
    }
    fn start_fetch(&self, _request: &dom::FetchRequest) {}
    fn cancel_fetch(&self, _id: u64) {}
    fn register_blob_url(&self, _url: &str, _data: &dom::BlobData) {}
    fn revoke_blob_url(&self, _url: &str) {}
    fn start_module_fetch(
        &self,
        _url: &url::Url,
        _module_type: dom::ModuleType,
        _credentials: dom::ScriptCors,
        _outside: bool,
        _referrer: Option<&url::Url>,
        _referrer_policy: dom::ReferrerPolicy,
    ) -> u64 {
        0
    }
}
