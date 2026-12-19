//! W3C Reporting API (`ReportingObserver`, `Report`, `ReportBody`,
//! `TestReportBody`) integration tests in V8 Window and Worker realms.

use std::time::Instant;

use dom::{DomString, ReportBodyKind};
use dom_api::{
    ClassicScript, EngineSettings, ScriptEngine, WorkerEngine, WorkerGlobalHost, WorkerGlobalParams,
};
use protocol::BoundedString;
use protocol::reporting::{WireDeliveredReport, WireReportBody};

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
             (() => { try { new ReportingObserver(123); return 'ok'; } catch (e) { return e.name; } })(), \
             (() => { try { ReportingObserver(() => {}); return 'ok'; } catch (e) { return e.name; } })()\
             ].join(',')"
        ),
        "function,true,undefined,false,undefined,false,undefined,false,TypeError,TypeError"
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
    worker.set_task_waker(tokens.waker());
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
        agent_cluster: dom::AgentCluster::origin_keyed(0, origin),
        user_agent: String::new(),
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

struct NoopWorkerHost;

impl WorkerGlobalHost for NoopWorkerHost {
    fn post_to_owner(&self, _message: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _error: dom_api::WorkerError) {}
    fn fetch_script(&self, _url: &url::Url) -> Option<dom_api::ImportedScript> {
        None
    }
    fn start_fetch(&self, _request: &dom::FetchRequest) {}
    fn cancel_fetch(&self, _id: u64) {}
    fn register_blob_url(&self, _url: &str, _data: &dom::BlobData) {}
    fn revoke_blob_url(&self, _url: &str) {}
    fn start_module_fetch(
        &self,
        _url: &url::Url,
        _credentials: dom::ScriptCors,
        _outside: bool,
        _referrer: Option<&url::Url>,
        _referrer_policy: dom::ReferrerPolicy,
    ) -> u64 {
        0
    }
}
