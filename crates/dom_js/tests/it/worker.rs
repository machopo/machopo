//! A dedicated worker's engine (`V8WorkerEngine`): its realm's global a
//! worker's global, with the interfaces a dedicated worker has (and none a
//! window alone has), its members the global's own; its timers and the
//! messages its `Worker` posts are its tasks; what it posts, `close()` and
//! what it throws that its `onerror` doesn't cancel go to its host; its
//! script stops from another thread; `importScripts()` runs the scripts
//! its host fetches, in turn. A module worker's graph: its root given,
//! its imports fetched through its host, run once they are all there;
//! `import()` in either kind. And a window's side (`V8Engine`): a
//! `Worker` starts, posts and terminates through the window's workers'
//! host; what its worker sends comes to it as its realm's tasks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dom_api::{
    ClassicScript, EngineSettings, ScriptEngine, ScriptRunOutcome, SharedWorkerStart, WorkerEngine,
    WorkerError, WorkerGlobalHost, WorkerHost, WorkerStart,
};
use dom_js::V8WorkerEngine;

/// What the worker sent its host, and what it fetched of it.
#[derive(Default)]
pub(crate) struct Sent {
    messages: Vec<dom::SerializedMessage>,
    closed: bool,
    errors: Vec<dom_api::WorkerError>,
    /// The scripts its host has, by URL; another can't be had.
    scripts: HashMap<String, dom_api::ImportedScript>,
    /// The URLs it fetched, in order.
    fetched: Vec<String>,
    /// The `fetch()`es it started, in order.
    fetches: Vec<dom::FetchRequest>,
    /// What it asked of its host of its `fetch()`es and blob URLs, in
    /// order: `cancel <id>`, `register <url> <type> <bytes>`,
    /// `revoke <url>`.
    asked: Vec<String>,
    /// The modules it asked for, in order (their request ids from 1), their
    /// credentials modes, and whether for its owner.
    modules: Vec<(String, dom::ScriptCors, bool)>,
    /// What its policies found at the redirects of the scripts its host
    /// fetches, by URL.
    script_violations: HashMap<String, Vec<site::csp::Violation>>,
}

struct Host(Rc<RefCell<Sent>>);

impl WorkerGlobalHost for Host {
    fn post_to_owner(&self, message: dom::SerializedMessage) {
        self.0.borrow_mut().messages.push(message);
    }

    fn close(&self) {
        self.0.borrow_mut().closed = true;
    }

    fn report_error(&self, error: dom_api::WorkerError) {
        self.0.borrow_mut().errors.push(error);
    }

    fn fetch_script(&self, url: &url::Url) -> dom_api::FetchedScript {
        let mut sent = self.0.borrow_mut();
        sent.fetched.push(url.to_string());
        dom_api::FetchedScript {
            script: sent.scripts.get(url.as_str()).cloned(),
            csp_violations: sent
                .script_violations
                .remove(url.as_str())
                .unwrap_or_default(),
        }
    }

    fn start_fetch(&self, request: &dom::FetchRequest) {
        self.0.borrow_mut().fetches.push(request.clone());
    }

    fn refuse_fetch(&self, request: &dom::FetchRequest, _: dom::RefusalReason) {
        self.0
            .borrow_mut()
            .asked
            .push(format!("refuse {}", request.url));
    }

    fn refuse_module_fetch(&self, url: &url::Url, _: dom::RefusalReason) -> u64 {
        let mut sent = self.0.borrow_mut();
        sent.asked.push(format!("refuse module {url}"));
        // Past the numbers of those it asked for.
        u64::try_from(sent.asked.len()).unwrap() + 1000
    }

    fn cancel_fetch(&self, id: u64) {
        self.0.borrow_mut().asked.push(format!("cancel {id}"));
    }

    fn register_blob_url(&self, url: &str, data: &dom::BlobData) {
        let bytes = String::from_utf8_lossy(&data.shared_bytes()).into_owned();
        self.0
            .borrow_mut()
            .asked
            .push(format!("register {url} {} {bytes}", data.type_()));
    }

    fn revoke_blob_url(&self, url: &str) {
        self.0.borrow_mut().asked.push(format!("revoke {url}"));
    }

    fn start_module_fetch(
        &self,
        url: &url::Url,
        _: dom::ModuleType,
        credentials: dom::ScriptCors,
        outside: bool,
        _: Option<&url::Url>,
        _: dom::ReferrerPolicy,
    ) -> u64 {
        let mut sent = self.0.borrow_mut();
        sent.modules.push((url.to_string(), credentials, outside));
        sent.modules.len() as u64
    }
}

/// `source` is the script at `url` (of muted errors if `muted`).
fn script(sent: &Rc<RefCell<Sent>>, url: &str, source: &str, muted: bool) {
    sent.borrow_mut().scripts.insert(
        url.to_owned(),
        dom_api::ImportedScript {
            source: source.to_owned(),
            url: url.to_owned(),
            muted,
        },
    );
}

/// A worker's engine, its global of `https://example.test/w.js`, named
/// `fib`, and what it sends.
fn worker() -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    worker_of("https://example.test/w.js", Instant::now())
}

/// A worker's engine, its global of `url`, named `fib`, its time origin
/// `time_origin`, and what it sends.
pub(crate) fn worker_of(url: &str, time_origin: Instant) -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    worker_of_kind(url, time_origin, false)
}

/// `worker_of`, a module worker's if `module`.
fn worker_of_kind(
    url: &str,
    time_origin: Instant,
    module: bool,
) -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    worker_with_global_kind(dom::WorkerKind::Dedicated, url, time_origin, module)
}

fn worker_with_global_kind(
    kind: dom::WorkerKind,
    url: &str,
    time_origin: Instant,
    module: bool,
) -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    worker_with(kind, url, time_origin, module, std::sync::Arc::default())
}

/// A dedicated worker's engine, its global of `https://example.test/w.js`
/// with the policy `policy` (enforced), and what it sends.
fn worker_with_policy(policy: &str) -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let own = SelfSource::new("https", "example.test", Some(443));
    worker_with(
        dom::WorkerKind::Dedicated,
        "https://example.test/w.js",
        Instant::now(),
        false,
        [Policy::parse(
            policy,
            Disposition::Enforce,
            Delivery::Header,
            &own,
        )]
        .into(),
    )
}

fn worker_with(
    kind: dom::WorkerKind,
    url: &str,
    time_origin: Instant,
    module: bool,
    content_security_policies: std::sync::Arc<[site::csp::Policy]>,
) -> (V8WorkerEngine, Rc<RefCell<Sent>>) {
    let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
    TOKENS.with(|tokens| {
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                ..Default::default()
            },
            ..Default::default()
        });
    });
    let sent = Rc::new(RefCell::new(Sent::default()));
    let url = url::Url::parse(url).unwrap();
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: url.clone(),
            origin: url.origin(),
            name: "fib".to_owned(),
            time_origin,
            user_agent: "Machopo/1".to_owned(),
            accept_languages: Default::default(),
            webdriver: false,
            module,
            cross_origin_isolated: false,
            is_secure_context: dom_api::is_url_potentially_trustworthy(url.as_str()),
            prohibits_mixed_security_contexts:
                site::mixed_content::prohibits_mixed_security_contexts_for_url(&url),
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies,
        },
        Box::new(Host(sent.clone())),
    );
    (engine, sent)
}

pub(crate) fn run(engine: &mut V8WorkerEngine, source: &str) {
    engine.run_classic_script(&ClassicScript {
        source,
        url: "https://example.test/w.js",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
}

pub(crate) fn result(engine: &mut V8WorkerEngine, source: &str) -> String {
    // What it throws reported instead.
    run(
        engine,
        &format!(
            "try {{ testRunner.reportHarnessResults(String({source})); }} \
             catch (e) {{ testRunner.reportHarnessResults('threw ' + e); }}"
        ),
    );
    engine.take_harness_results().expect("a result")
}

thread_local! {
    /// The tokens of this test's worker's DOM, as its thread's scheduler
    /// holds them (each test is a thread of its own, with one worker).
    static TOKENS: dom::TaskTokens = dom::TaskTokens::new();
}

/// The worker's tasks whose tokens are due now, each run by its number:
/// whether one ran.
fn run_due_tasks(engine: &mut V8WorkerEngine) -> bool {
    let due = TOKENS.with(dom::TaskTokens::take_due);
    let mut ran = false;
    for number in due {
        ran |= engine.run_dom_task(number);
    }
    ran
}

/// Its tasks run until `done`, or a second passes.
fn run_tasks_until(engine: &mut V8WorkerEngine, mut done: impl FnMut(&mut V8WorkerEngine) -> bool) {
    let until = Instant::now() + Duration::from_secs(1);
    while !done(engine) {
        assert!(Instant::now() < until, "its tasks ran in time");
        if !run_due_tasks(engine) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Its tasks run till none runs for a while (10 ms): none is left to run
/// but those a while off.
pub(crate) fn run_tasks_till_idle(engine: &mut V8WorkerEngine) {
    let until = Instant::now() + Duration::from_secs(1);
    let mut quiet = 0;
    while quiet < 10 {
        assert!(Instant::now() < until, "its tasks ran in time");
        if run_due_tasks(engine) {
            quiet = 0;
        } else {
            quiet += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// `self` is the global, a `DedicatedWorkerGlobalScope` and a
/// `WorkerGlobalScope`; the first's members are its own properties
/// (WebIDL's `[Global]`), the second's its prototype's; it has no
/// `window`, `document`, `Image` or `Node`; what is
/// made of its realm is of its execution context (`AbortSignal.any()`).
#[test]
fn a_worker_s_global_is_its_realm_s() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "[self === globalThis, self instanceof DedicatedWorkerGlobalScope, \
             self instanceof WorkerGlobalScope, self instanceof EventTarget, name, \
             Object.hasOwn(self, 'postMessage'), Object.hasOwn(self, 'setTimeout'), \
             Object.hasOwn(self, 'self'), \
             Object.hasOwn(WorkerGlobalScope.prototype, 'setTimeout'), \
             Object.hasOwn(WorkerGlobalScope.prototype, 'self'), \
             typeof setTimeout, typeof queueMicrotask, typeof window, \
             typeof document, typeof Image, typeof Node, typeof NodeFilter, \
             AbortSignal.any([]).aborted].join()"
        ),
        "true,true,true,true,fib,true,false,false,true,true,function,function,undefined,undefined,undefined,undefined,undefined,false"
    );
}

/// `name` and `performance` are `[Replaceable]`: script's own value
/// replaces them.
#[test]
fn a_worker_s_name_is_replaceable() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "[name, (name = 'other', name), typeof Object.getOwnPropertyDescriptor(self, 'name').value].join()"
        ),
        "fib,other,string"
    );
    // `performance` too (HR Time's), the global's own once set.
    assert_eq!(
        result(
            &mut engine,
            "[typeof performance, (performance = 1, performance), Object.hasOwn(self, 'performance')].join()"
        ),
        "object,1,true"
    );
}

/// `location` is a `WorkerLocation` of its URL, the same each time, read
/// only (no setters, no `assign()`); `toString()` its URL.
#[test]
fn a_worker_s_location_is_its_url() {
    let (mut engine, _) = worker_of("https://example.test:8443/dir/w.js?q=1#h", Instant::now());
    assert_eq!(
        result(
            &mut engine,
            "[location instanceof WorkerLocation, location === self.location, location.href, \
              location.origin, location.protocol, location.host, location.hostname, location.port, \
              location.pathname, location.search, location.hash, String(location), \
              typeof location.assign, (location.href = 'https://other.test/', location.href), \
              typeof Location].join(' | ')"
        ),
        "true | true | https://example.test:8443/dir/w.js?q=1#h | https://example.test:8443 | \
         https: | example.test:8443 | example.test | 8443 | /dir/w.js | ?q=1 | #h | \
         https://example.test:8443/dir/w.js?q=1#h | undefined | \
         https://example.test:8443/dir/w.js?q=1#h | undefined"
    );
}

/// `navigator` is a `WorkerNavigator`, the same each time: the browser's
/// user agent, a worker's members alone (no `vendor`, no `geolocation`),
/// its own `connection`.
#[test]
fn a_worker_s_navigator_is_a_worker_navigator() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "[navigator instanceof WorkerNavigator, navigator === self.navigator, navigator.userAgent, \
              navigator.onLine, navigator.language, navigator.hardwareConcurrency > 0, \
              'vendor' in navigator, 'geolocation' in navigator, \
              navigator.connection instanceof NetworkInformation, \
              navigator.connection === navigator.connection, typeof Navigator].join(' | ')"
        ),
        "true | true | Machopo/1 | true | en-US | true | false | false | true | true | undefined"
    );
}

/// `performance` counts from its time origin (when its page made it, given
/// at its start); marks and an observer work as a window's do.
#[test]
fn a_worker_s_performance_counts_from_its_time_origin() {
    let made = Instant::now() - Duration::from_millis(600);
    let (mut engine, _) = worker_of("https://example.test/w.js", made);
    assert_eq!(
        result(
            &mut engine,
            "[performance === self.performance, performance.now() >= 600, \
              Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 50, \
              performance.mark('a').name, performance.getEntriesByType('mark').length].join()"
        ),
        "true,true,true,a,1"
    );
    run(
        &mut engine,
        "globalThis.seen = []; new PerformanceObserver(list => \
           seen.push(...list.getEntries().map(e => e.name))).observe({ type: 'mark' }); \
         performance.mark('b');",
    );
    run_tasks_until(&mut engine, |engine| result(engine, "seen.length") == "1");
    assert_eq!(result(&mut engine, "seen.join()"), "b");
}

/// A worker has no `performance.timing`: its names are marks' as any
/// other (a window's are a `SyntaxError`), and measuring from one is a
/// `TypeError`, even with a mark of that name.
#[test]
fn a_worker_s_marks_may_have_timing_names() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "[performance.mark('navigationStart').name, new PerformanceMark('domComplete').name, \
              ...['navigationStart', 'domComplete'].map(name => { \
                try { performance.measure('m', name); return 'measured'; } \
                catch (e) { return e.constructor.name; } \
              })].join()"
        ),
        "navigationStart,domComplete,TypeError,TypeError"
    );
}

/// A member a window's alone has, of an interface a worker has too
/// (WebIDL's `[Exposed=Window]` on a member: `Performance.timing`), isn't
/// there: not on its prototype nor its interface object.
#[test]
fn a_worker_s_realm_has_only_the_members_exposed_there() {
    let (mut engine, _) = worker();
    let mut missing: Vec<(&str, &str)> = dom_api::INTERFACES
        .iter()
        .filter(|interface| interface.exposed.in_dedicated_worker())
        .flat_map(|interface| {
            interface
                .members
                .iter()
                .filter(|member| !member.exposed.in_dedicated_worker())
                .map(|member| (interface.name, member.name))
        })
        .collect();
    missing.dedup();
    assert!(missing.contains(&("Performance", "navigation")));
    for (interface, member) in missing {
        assert_eq!(
            result(
                &mut engine,
                &format!(
                    "Object.hasOwn({interface}.prototype, '{member}') || Object.hasOwn({interface}, '{member}')"
                )
            ),
            "false",
            "{interface}.{member}"
        );
    }
    assert_eq!(
        result(
            &mut engine,
            "[typeof performance.timing, typeof performance.navigation, 'now' in performance, \
              typeof PerformanceTiming].join()"
        ),
        "undefined,undefined,true,undefined"
    );
}

/// A worker's entries are of no navigation, and its `performance` has no more
/// than its time origin as JSON.
#[test]
fn a_worker_s_entries_as_json() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "[performance.mark('m').navigationId, performance.getEntries()[0].toJSON().navigationId, \
              Object.keys(performance.toJSON())].join()"
        ),
        "0,0,timeOrigin"
    );
}

/// A microtask its script queued runs as the script ends (HTML's "clean
/// up after running script"), before its next.
#[test]
fn a_worker_s_microtasks_run_after_its_script() {
    let (mut engine, _) = worker();
    run(
        &mut engine,
        "globalThis.ran = []; queueMicrotask(() => ran.push('microtask')); \
         Promise.resolve().then(() => ran.push('then'));",
    );
    assert_eq!(result(&mut engine, "ran.join()"), "microtask,then");
}

/// Each of the table's interfaces is there if a dedicated worker has it,
/// and isn't if not (a window's alone), as are `DOMException`'s.
#[test]
fn a_worker_s_realm_has_the_interfaces_exposed_there() {
    let (mut engine, _) = worker();
    let names: Vec<String> = dom_api::INTERFACES
        .iter()
        .filter(|desc| !desc.namespace)
        .map(|desc| {
            format!(
                "[{:?}, {}]",
                desc.name,
                desc.exposed.in_dedicated_worker() && !desc.no_interface_object
            )
        })
        .collect();
    let wrong = result(
        &mut engine,
        &format!(
            "[{}, ['DOMException', true]].filter(([name, there]) => \
             (typeof globalThis[name] === 'function') !== there).map(([name]) => name).join()",
            names.join(", ")
        ),
    );
    assert_eq!(wrong, "");
}

/// A timer is its task: a timeout runs once, an interval again till
/// cleared, `this` the global.
#[test]
fn a_worker_s_timers_are_its_tasks() {
    let (mut engine, _) = worker();
    run(
        &mut engine,
        "globalThis.log = []; \
         setTimeout(function () { log.push('timeout ' + (this === self)); }, 0); \
         const id = setInterval(() => { log.push('interval'); \
           if (log.filter(entry => entry === 'interval').length === 3) clearInterval(id); }, 1);",
    );
    run_tasks_until(&mut engine, |engine| result(engine, "log.length") == "4");
    assert_eq!(
        result(&mut engine, "log.join()"),
        "timeout true,interval,interval,interval"
    );
    // Cleared: none runs again.
    run_tasks_till_idle(&mut engine);
    assert_eq!(result(&mut engine, "log.length"), "4");
}

/// What the DOM queues of no element's is its tasks too (its global has
/// no document): a `FileReader`'s read, a `Blob`'s, `AbortSignal.timeout()`.
#[test]
fn a_worker_s_tasks_of_no_element_run() {
    let (mut engine, _) = worker();
    run(
        &mut engine,
        "globalThis.log = []; const blob = new Blob(['hi']); \
         const reader = new FileReader(); \
         reader.onload = () => log.push('read ' + reader.result); \
         reader.readAsText(blob); \
         blob.text().then(text => log.push('text ' + text)); \
         AbortSignal.timeout(1).onabort = e => log.push('aborted ' + e.target.reason.name);",
    );
    run_tasks_until(&mut engine, |engine| result(engine, "log.length") == "3");
    assert_eq!(
        result(&mut engine, "log.sort().join()"),
        "aborted TimeoutError,read hi,text hi"
    );
}

/// `postMessage()` gives its host the message, serialized; a message its
/// `Worker` posts is a `message` event at the global (its `onmessage` and
/// its listeners), of no source and no origin; `close()` tells the host.
#[test]
fn a_worker_s_messages_go_both_ways() {
    let (mut engine, sent) = worker();
    run(
        &mut engine,
        "globalThis.got = []; \
         onmessage = e => got.push('onmessage ' + e.data.n + ' ' + (e.source === null) + ' ' + JSON.stringify(e.origin)); \
         addEventListener('message', e => got.push('listener ' + (e.target === self))); \
         postMessage({ n: 40 });",
    );
    let message = sent.borrow_mut().messages.pop().expect("its message");
    assert!(sent.borrow().messages.is_empty());
    // The message it sent comes back to it as one from its `Worker`.
    engine.post_message(message);
    assert!(engine.has_dom_task_due_for(0.0), "a task due now");
    run_tasks_until(&mut engine, |engine| result(engine, "got.length") == "2");
    assert_eq!(
        result(&mut engine, "got.join()"),
        "onmessage 40 true \"\",listener true"
    );
    run(&mut engine, "close()");
    assert!(sent.borrow().closed);
}

/// What its script throws reaches its `onerror` with the error's parts (a
/// global's `OnErrorEventHandler`), and returning `true` cancels it; a
/// timer's too.
#[test]
fn a_worker_s_errors_reach_its_onerror() {
    let (mut engine, _) = worker();
    run(
        &mut engine,
        "globalThis.errors = []; \
         onerror = (message, url, line, column, error) => { \
           errors.push([message, url, line, error.message].join(' ')); return true; }; \
         setTimeout(() => { throw new Error('later'); }, 0); \
         throw new Error('boom');",
    );
    run_tasks_until(&mut engine, |engine| result(engine, "errors.length") == "2");
    assert_eq!(
        result(&mut engine, "errors.join('|')"),
        "Uncaught Error: boom https://example.test/w.js 1 boom|Uncaught Error: later https://example.test/w.js 1 later"
    );
}

/// A worker's global has the Content Security Policies it was made with
/// (its policy container's), and a worker it starts is given them as its
/// owner's: the same list, not a copy.
#[test]
fn a_workers_global_has_its_policies_and_hands_them_to_the_workers_it_starts() {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let policies: std::sync::Arc<[Policy]> = [Policy::parse(
        "img-src 'self'",
        Disposition::Enforce,
        Delivery::Header,
        &SelfSource::new("https", "example.test", Some(443)),
    )]
    .into();
    let mut engine = V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    TOKENS.with(|tokens| {
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                ..Default::default()
            },
            ..Default::default()
        });
    });
    let url = url::Url::parse("https://example.test/w.js").unwrap();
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
            content_security_policies: policies.clone(),
        },
        Box::new(Host(Rc::default())),
    );
    let nested = Rc::new(Workers::default());
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            worker_host: Some(Box::new(OwnerHost(nested.clone()))),
            ..Default::default()
        },
        ..Default::default()
    });
    run(&mut engine, "globalThis.child = new Worker('child.js');");
    let asked = nested.asked.borrow();
    let [Asked::Start(start)] = asked.as_slice() else {
        panic!("one worker started");
    };
    assert_eq!(start.owner_content_security_policies.len(), 1);
    assert!(std::sync::Arc::ptr_eq(
        &start.owner_content_security_policies,
        &policies
    ));
}

/// `new Worker()` in a worker throws: its engine has no workers' host (no
/// nested workers).
#[test]
fn a_worker_makes_no_worker() {
    let (mut engine, _) = worker();
    assert_eq!(
        result(
            &mut engine,
            "(() => { try { new Worker('w.js'); return 'made'; } catch (e) { return e.name; } })()"
        ),
        "NotSupportedError"
    );
}

/// Its script stops when its terminator is called from another thread.
#[test]
fn a_worker_s_script_stops_from_another_thread() {
    let (terminators, terminator) = std::sync::mpsc::channel();
    let (ran, done) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let (mut engine, _) = worker();
        terminators.send(engine.terminator()).unwrap();
        run(&mut engine, "for (;;);");
        ran.send(()).unwrap();
    });
    let terminator = terminator.recv().unwrap();
    std::thread::sleep(Duration::from_millis(30));
    terminator();
    done.recv_timeout(Duration::from_secs(10))
        .expect("its script stopped");
    thread.join().unwrap();
}

/// What its script throws and its `onerror` doesn't cancel goes to its
/// host, for its `Worker`; what it cancels doesn't.
#[test]
fn a_worker_s_uncaught_errors_go_to_its_host() {
    let (mut engine, sent) = worker();
    run(
        &mut engine,
        "onerror = (message) => message.includes('canceled'); \
         setTimeout(() => { throw new Error('canceled'); }, 0); \
         throw new TypeError('reported');",
    );
    run_tasks_till_idle(&mut engine);
    assert_eq!(
        sent.borrow().errors,
        [WorkerError {
            message: "Uncaught TypeError: reported".to_owned(),
            filename: "https://example.test/w.js".to_owned(),
            lineno: 1,
            colno: 109,
        }]
    );
}

/// Its script not parsed: nothing of it runs, nothing is reported (its
/// `Worker` gets a plain `error`); one that parses and throws ran.
#[test]
fn a_worker_s_script_that_doesn_t_parse_runs_nothing() {
    let (mut engine, sent) = worker();
    let script = |source| ClassicScript {
        source,
        url: "https://example.test/w.js",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    };
    assert_eq!(
        engine.run_classic_script(&script("postMessage(1); (")),
        ScriptRunOutcome::ParseError
    );
    assert!(sent.borrow().messages.is_empty());
    assert!(sent.borrow().errors.is_empty());
    assert_eq!(
        engine.run_classic_script(&script("throw 1;")),
        ScriptRunOutcome::Ran
    );
    assert_eq!(sent.borrow().errors.len(), 1);
}

/// What its `onerror` throws while it reports another goes to its host
/// too, after that one (HTML's "report an exception": no event for it,
/// its global being in error reporting mode, but its `Worker` gets it).
#[test]
fn what_a_worker_s_onerror_throws_goes_to_its_host() {
    let (mut engine, sent) = worker();
    run(
        &mut engine,
        "onerror = () => { throw new Error('in onerror'); }; throw new Error('first');",
    );
    let messages: Vec<_> = sent
        .borrow()
        .errors
        .iter()
        .map(|error| error.message.clone())
        .collect();
    assert_eq!(
        messages,
        ["Uncaught Error: in onerror", "Uncaught Error: first"]
    );
}

/// `importScripts()` runs what its host fetched, in turn, in its realm,
/// each URL parsed against its own first (none with nothing given).
#[test]
fn import_scripts_runs_each_in_turn() {
    let (mut engine, sent) = worker();
    script(
        &sent,
        "https://example.test/a.js",
        "var got = ['a'];",
        false,
    );
    script(
        &sent,
        "https://example.test/lib/b.js",
        "got.push('b', typeof self);",
        false,
    );
    assert_eq!(
        result(
            &mut engine,
            "(importScripts(), importScripts('a.js', '/lib/b.js'), got.join())"
        ),
        "a,b,object"
    );
    assert_eq!(
        sent.borrow().fetched,
        ["https://example.test/a.js", "https://example.test/lib/b.js"]
    );
}

/// A URL that doesn't parse is a `SyntaxError`, before any is fetched; a
/// script that can't be had a `NetworkError`, and those after it aren't
/// fetched.
#[test]
fn import_scripts_fails_as_html_says() {
    let (mut engine, sent) = worker();
    script(&sent, "https://example.test/a.js", "var a = 1;", false);
    assert_eq!(
        result(&mut engine, "importScripts('a.js', 'https://[')"),
        "threw SyntaxError: Failed to execute 'importScripts' on 'WorkerGlobalScope': \
         The URL 'https://[' is invalid."
    );
    assert!(sent.borrow().fetched.is_empty());
    assert_eq!(
        result(
            &mut engine,
            "(() => { try { importScripts('gone.js', 'a.js'); } \
               catch (e) { return e.name + ' ' + e.code + ' ' + (e instanceof DOMException) \
                 + ' ' + typeof a; } })()"
        ),
        "NetworkError 19 true undefined"
    );
    assert_eq!(sent.borrow().fetched, ["https://example.test/gone.js"]);
}

/// What a script throws is what `importScripts()` throws, the very value,
/// and those after it don't run; a syntax error too. One of muted errors
/// (another origin's) throws a `NetworkError` instead.
#[test]
fn import_scripts_throws_what_a_script_threw() {
    let (mut engine, sent) = worker();
    script(
        &sent,
        "https://example.test/throws.js",
        "throw self;",
        false,
    );
    script(&sent, "https://example.test/bad.js", "(", false);
    script(
        &sent,
        "https://example.test/after.js",
        "var after = 1;",
        false,
    );
    script(&sent, "https://other.test/muted.js", "throw self;", true);
    assert_eq!(
        result(
            &mut engine,
            "(() => { try { importScripts('throws.js', 'after.js'); } \
               catch (e) { return (e === self) + ' ' + typeof after; } })()"
        ),
        "true undefined"
    );
    assert_eq!(
        result(
            &mut engine,
            "(() => { try { importScripts('bad.js'); } catch (e) { return e.name; } })()"
        ),
        "SyntaxError"
    );
    assert_eq!(
        result(
            &mut engine,
            "(() => { try { importScripts('https://other.test/muted.js'); } \
               catch (e) { return e.name; } })()"
        ),
        "NetworkError"
    );
    // Nothing reported: each was thrown to the caller.
    assert!(sent.borrow().errors.is_empty());
}

/// What a function an imported script made throws later is reported as
/// that script's: its message and URL, unless its errors are muted (another
/// origin's): then `Script error.` and nothing of where.
#[test]
fn an_imported_script_s_errors_are_its_own() {
    let (mut engine, sent) = worker();
    let boom = "var booms = (self.booms || []).concat(() => { throw new Error('boom'); });";
    script(&sent, "https://example.test/own.js", boom, false);
    script(&sent, "https://other.test/muted.js", boom, true);
    run(
        &mut engine,
        "importScripts('own.js', 'https://other.test/muted.js'); \
         for (const boom of booms) setTimeout(boom, 0);",
    );
    run_tasks_till_idle(&mut engine);
    let errors: Vec<_> = sent
        .borrow()
        .errors
        .iter()
        .map(|error| format!("{} {}", error.message, error.filename))
        .collect();
    assert_eq!(
        errors,
        [
            "Uncaught Error: boom https://example.test/own.js",
            "Script error. "
        ]
    );
}

/// What a window's workers' host was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    // Boxed: it is many times the others' size.
    Start(Box<WorkerStart>),
    /// A worker its creator's policies refused, never started.
    Refused,
    Post(u64, Vec<u8>),
    Terminate(u64),
}

/// A worker's `OffscreenCanvas`es hear of it that are lost, and the others are as they were.
/// What no context has any more is let go of as the worker's thread says so.
#[test]
fn a_workers_contexts_that_are_lost_are_there_again() {
    use crate::canvas::{Bitmaps, OFFSCREEN, OFFSCREEN_HEARD};
    let (mut engine, _) = worker();
    let bitmaps = Bitmaps::default();
    engine.bind_hosts(dom_api::WorkerHostBundle {
        canvas_layout: Some(bitmaps.layout()),
        ..Default::default()
    });
    run(&mut engine, OFFSCREEN);
    engine.canvases_lost();
    bitmaps.lose(2);
    engine.canvases_lost();
    run(
        &mut engine,
        "log.push(contexts.map(it => it.isContextLost()).join())",
    );
    run_tasks_till_idle(&mut engine);
    run(
        &mut engine,
        "log.push(contexts.map(it => it.isContextLost()).join(), contexts[2].globalAlpha)",
    );
    assert_eq!(result(&mut engine, "log.join(' / ')"), OFFSCREEN_HEARD);
    assert_eq!(bitmaps.len(), 3);
    engine.release_canvases();
    assert_eq!(bitmaps.len(), 1);
}

/// A window's workers' host: it numbers its workers from 1, and keeps the
/// messages posted to them whole (`posted`), to give back as theirs.
#[derive(Default)]
struct Workers {
    asked: RefCell<Vec<Asked>>,
    posted: RefCell<Vec<dom::SerializedMessage>>,
    shared: RefCell<Vec<SharedWorkerStart>>,
    /// The shared workers the window's policies refused.
    refused_shared: RefCell<Vec<SharedWorkerStart>>,
}

struct OwnerHost(Rc<Workers>);

impl WorkerHost for OwnerHost {
    fn start_worker(&self, start: WorkerStart) -> u64 {
        let mut asked = self.0.asked.borrow_mut();
        asked.push(Asked::Start(Box::new(start)));
        u64::try_from(
            asked
                .iter()
                .filter(|asked| matches!(asked, Asked::Start(_) | Asked::Refused))
                .count(),
        )
        .unwrap()
    }

    fn refuse_worker(&self) -> u64 {
        let mut asked = self.0.asked.borrow_mut();
        asked.push(Asked::Refused);
        u64::try_from(
            asked
                .iter()
                .filter(|asked| matches!(asked, Asked::Start(_) | Asked::Refused))
                .count(),
        )
        .unwrap()
    }

    fn start_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        let mut shared = self.0.shared.borrow_mut();
        shared.push(start);
        Some(u64::try_from(shared.len()).unwrap())
    }

    /// Numbered from 100: never one it started.
    fn refuse_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        let mut refused = self.0.refused_shared.borrow_mut();
        refused.push(start);
        Some(u64::try_from(refused.len()).unwrap() + 100)
    }

    fn post_to_worker(&self, id: u64, message: dom::SerializedMessage) {
        self.0
            .asked
            .borrow_mut()
            .push(Asked::Post(id, message.bytes.clone()));
        self.0.posted.borrow_mut().push(message);
    }

    fn terminate_worker(&self, id: u64) {
        self.0.asked.borrow_mut().push(Asked::Terminate(id));
    }
}

/// A window's engine at `https://example.test/page.html`, with a workers'
/// host.
fn page() -> (crate::TestEngine, Rc<Workers>) {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/page.html",
            Instant::now(),
        )
        .expect("a window");
    let workers = Rc::new(Workers::default());
    engine.set_worker_host(Box::new(OwnerHost(workers.clone())));
    (engine, workers)
}

fn page_result(engine: &mut crate::TestEngine, source: &str) -> String {
    engine.run_classic_script(
        engine.top_frame(),
        &ClassicScript {
            source: &format!(
                "try {{ testRunner.reportHarnessResults(String({source})); }} \
                 catch (e) {{ testRunner.reportHarnessResults('threw ' + e); }}"
            ),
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
    engine.take_harness_results().expect("a result")
}

/// `new Worker()` starts its worker through the window's host; what the
/// worker posts is a `message` at the `Worker` as its realm's task, `null`
/// its source and empty its origin; what it threw an `error` at the
/// `Worker` as a task too, and at the window if that isn't canceled.
#[test]
fn a_window_s_worker_hears_from_its_worker() {
    let (mut engine, workers) = page();
    assert_eq!(
        page_result(
            &mut engine,
            "(() => { globalThis.got = []; \
               globalThis.worker = new Worker('w.js', { name: 'fib' }); \
               worker.onmessage = e => got.push('message ' + e.data.n + ' ' + (e.source === null) + ' ' + JSON.stringify(e.origin)); \
               worker.onerror = e => { got.push('worker error ' + e.message + ' ' + e.lineno + ' ' + e.error); \
                 if (e.message.includes('handled')) e.preventDefault(); }; \
               onerror = message => got.push('window error ' + message); \
               worker.postMessage({ n: 40 }); return typeof worker; })()"
        ),
        "object"
    );
    let origin = url::Url::parse("https://example.test/").unwrap().origin();
    assert!(matches!(
        &workers.asked.borrow()[..],
        [Asked::Start(start), Asked::Post(1, _)]
            if start.url.as_str() == "https://example.test/w.js"
                && start.name == "fib"
                && start.owner_origin == Some(origin)
    ));
    // What it posted comes back as its worker's.
    let message = workers.posted.borrow_mut().pop().unwrap();
    engine.worker_message(1, message);
    engine.run_due_tasks();
    for (message, lineno) in [("Uncaught Error: handled", 2), ("Uncaught Error: boom", 3)] {
        engine.worker_error(
            1,
            &WorkerError {
                message: message.to_owned(),
                filename: "https://example.test/w.js".to_owned(),
                lineno,
                colno: 7,
            },
        );
    }
    // A worker that isn't the window's: nothing.
    engine.worker_error(
        2,
        &WorkerError {
            message: "elsewhere".to_owned(),
            filename: String::new(),
            lineno: 0,
            colno: 0,
        },
    );
    // Each a task of the window's: none fired yet.
    assert_eq!(
        page_result(&mut engine, "got.join('|')"),
        "message 40 true \"\""
    );
    engine.run_due_tasks();
    assert_eq!(
        page_result(&mut engine, "got.join('|')"),
        "message 40 true \"\"|worker error Uncaught Error: handled 2 null|\
         worker error Uncaught Error: boom 3 null|window error Uncaught Error: boom"
    );
}

/// After `terminate()`, its host terminates its worker once, nothing more
/// is posted to it, and nothing of it comes to the `Worker`, even what it
/// sent before (HTML's: its port's queue emptied); after its worker closed
/// itself, nothing comes either.
#[test]
fn a_terminated_worker_is_heard_no_more() {
    let (mut engine, workers) = page();
    page_result(
        &mut engine,
        "(() => { globalThis.got = []; \
           globalThis.a = new Worker('a.js'); a.onmessage = e => got.push('a ' + e.data); \
           globalThis.b = new Worker('b.js'); b.onmessage = e => got.push('b ' + e.data); \
           a.postMessage('x'); b.postMessage('y'); })()",
    );
    let y = workers.posted.borrow_mut().pop().unwrap();
    let x = workers.posted.borrow_mut().pop().unwrap();
    // `a`'s message queued, then `a` terminated before it ran.
    engine.worker_message(1, x);
    page_result(
        &mut engine,
        "(a.terminate(), a.terminate(), a.postMessage('late'))",
    );
    engine.run_due_tasks();
    // `b` closed itself: its later message is no more its `Worker`'s.
    engine.worker_closed(2);
    engine.worker_message(2, y);
    engine.worker_error(
        2,
        &WorkerError {
            message: "late".to_owned(),
            filename: String::new(),
            lineno: 0,
            colno: 0,
        },
    );
    engine.run_due_tasks();
    assert_eq!(page_result(&mut engine, "got.length"), "0");
    assert_eq!(
        workers
            .asked
            .borrow()
            .iter()
            .filter(|asked| !matches!(asked, Asked::Start(_)))
            .cloned()
            .collect::<Vec<_>>()
            .iter()
            .map(|asked| match asked {
                Asked::Post(id, _) => format!("post {id}"),
                Asked::Terminate(id) => format!("terminate {id}"),
                Asked::Start(_) | Asked::Refused => unreachable!(),
            })
            .collect::<Vec<_>>(),
        ["post 1", "post 2", "terminate 1"]
    );
}

/// A document's workers end with it: an iframe's as it is removed, a
/// window's as its frame gets another document.
#[test]
fn a_document_s_workers_end_with_it() {
    let (mut engine, workers) = page();
    page_result(
        &mut engine,
        "(() => { document.append(document.createElement('html')); \
           const f = document.createElement('iframe'); document.documentElement.append(f); \
           globalThis.inner = new f.contentWindow.Worker('inner.js'); \
           globalThis.outer = new Worker('outer.js'); f.remove(); })()",
    );
    let ended = |workers: &Workers| {
        workers
            .asked
            .borrow()
            .iter()
            .filter_map(|asked| match asked {
                Asked::Terminate(id) => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // The iframe's (the first made) ended; the window's runs on.
    assert_eq!(ended(&workers), [1]);
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/next.html",
            Instant::now(),
        )
        .expect("a window");
    assert_eq!(ended(&workers), [1, 2]);
}

/// A worker's `fetch()` goes to its host as the call returns, of no
/// document, as the worker's origin; its response settles its promise as
/// a task of the worker's, a network error rejects it, and an abort
/// cancels its request and rejects it with the reason.
#[test]
fn a_worker_s_fetch_goes_to_its_host() {
    let (mut engine, sent) = worker();
    run(
        &mut engine,
        "globalThis.got = []; \
         fetch('a?x', { method: 'POST', body: 'hi' }) \
           .then(r => r.text().then(t => got.push(`${r.status} ${r.url} ${t}`))); \
         fetch('b').catch(e => got.push(e.name)); \
         globalThis.c = new AbortController(); \
         fetch('c', { signal: c.signal }).catch(e => got.push(e.name));",
    );
    let fetches = sent.borrow().fetches.clone();
    let asked: Vec<_> = fetches
        .iter()
        .map(|request| {
            let body = request
                .body
                .as_ref()
                .and_then(dom::BodyData::as_bytes)
                .map(String::from_utf8_lossy);
            format!(
                "{} {} {:?} {} {body:?}",
                request.method, request.url, request.document, request.initiator
            )
        })
        .collect();
    assert_eq!(
        asked,
        [
            "POST https://example.test/a?x None https://example.test Some(\"hi\")",
            "GET https://example.test/b None https://example.test None",
            "GET https://example.test/c None https://example.test None",
        ]
    );
    run(&mut engine, "c.abort();");
    assert_eq!(sent.borrow().asked, [format!("cancel {}", fetches[2].id)]);
    engine.fetch_response(
        fetches[0].id,
        Ok(dom_api::FetchedResponse {
            tainting: protocol::network::ResponseTainting::Basic,
            url: "https://example.test/a?x".to_owned(),
            redirected: false,
            status: 201,
            status_text: "Created".to_owned(),
            headers: Vec::new(),
            body: dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(&b"there"[..])),
        }),
    );
    engine.fetch_response(fetches[1].id, Err(()));
    // Aborted: no more of it.
    engine.fetch_response(fetches[2].id, Err(()));
    assert_eq!(
        result(&mut engine, "got.join()"),
        "AbortError,201 https://example.test/a?x there,TypeError"
    );
}

/// A blob URL the worker makes goes to its host with the blob's type and
/// bytes, and so does its revoke; another origin's isn't revoked.
#[test]
fn a_worker_s_blob_urls_go_to_its_host() {
    let (mut engine, sent) = worker();
    let url = result(
        &mut engine,
        "(() => { const url = URL.createObjectURL(new Blob(['hi'], { type: 'text/plain' })); \
           URL.revokeObjectURL('blob:https://other.test/1'); \
           URL.revokeObjectURL(url); return url; })()",
    );
    assert!(url.starts_with("blob:https://example.test/"), "{url}");
    assert_eq!(
        sent.borrow().asked,
        [
            format!("register {url} text/plain hi"),
            format!("revoke {url}")
        ]
    );
}

/// The module at `url` of `source`, as its fetch gives it.
fn module(url: &str, source: &str) -> dom_api::module::FetchedModule {
    dom_api::module::FetchedModule {
        url: url::Url::parse(url).unwrap(),
        source: source.to_owned(),
        referrer_policy: None,
    }
}

/// A module worker's graph: its root (redirected: its imports resolve
/// against where it ended up) runs once its import has come through its
/// host, with the worker's credentials mode; top-level `await`,
/// `import.meta.url`; `importScripts()` is a `TypeError` in it.
#[test]
fn a_module_worker_runs_its_graph() {
    let (mut engine, sent) = worker_of_kind("https://example.test/w.mjs", Instant::now(), true);
    let root = module(
        "https://example.test/new/w.mjs",
        "import { x } from './a.mjs'; await 0; \
         let imported; try { importScripts('c.js'); } catch (e) { imported = e.name; } \
         testRunner.reportHarnessResults([x, import.meta.url, imported].join());",
    );
    let url = url::Url::parse("https://example.test/w.mjs").unwrap();
    assert_eq!(
        engine.run_module_graph(&url, root, dom::ScriptCors::UseCredentials),
        None
    );
    assert_eq!(
        sent.borrow().modules,
        [(
            "https://example.test/new/a.mjs".to_owned(),
            dom::ScriptCors::UseCredentials,
            true
        )]
    );
    assert!(sent.borrow().fetched.is_empty());
    assert_eq!(engine.take_harness_results(), None, "not run yet");
    let a = module("https://example.test/new/a.mjs", "export const x = 1;");
    assert_eq!(engine.module_fetched(1, Some(a)), Some(true));
    assert_eq!(
        engine.take_harness_results().as_deref(),
        Some("1,https://example.test/new/w.mjs,TypeError")
    );
    // Not again.
    assert_eq!(engine.module_fetched(1, None), None);
}

/// A module worker's graph that can't run: one of its modules failed to
/// fetch, or one doesn't parse (its root at once).
#[test]
fn a_module_worker_s_graph_that_can_t_run() {
    let url = url::Url::parse("https://example.test/w.mjs").unwrap();
    let (mut engine, _) = worker_of_kind(url.as_str(), Instant::now(), true);
    let root = module(url.as_str(), "import './gone.mjs';");
    assert_eq!(
        engine.run_module_graph(&url, root, dom::ScriptCors::Anonymous),
        None
    );
    assert_eq!(engine.module_fetched(1, None), Some(false));
    let (mut engine, _) = worker_of_kind(url.as_str(), Instant::now(), true);
    let root = module(url.as_str(), "export {");
    assert_eq!(
        engine.run_module_graph(&url, root, dom::ScriptCors::Anonymous),
        Some(false)
    );
}

/// `import()` in a classic worker: its graph fetched through the host,
/// resolved against the script's URL (`about:blank`'s for a muted one);
/// settled as it comes (a failed one rejected); what the worker's graph is
/// isn't touched.
#[test]
fn a_worker_imports_modules() {
    let (mut engine, sent) = worker();
    run(
        &mut engine,
        "const got = []; \
         import('./m.mjs').then(m => got.push(m.y)); \
         import('./gone.mjs').catch(e => got.push(e.name)); \
         import('lodash').catch(e => got.push('bare ' + e.name));",
    );
    assert_eq!(
        sent.borrow()
            .modules
            .iter()
            .map(|(url, _, outside)| (url.as_str(), *outside))
            .collect::<Vec<_>>(),
        [
            ("https://example.test/m.mjs", false),
            ("https://example.test/gone.mjs", false)
        ]
    );
    let m = module("https://example.test/m.mjs", "export const y = 2;");
    assert_eq!(engine.module_fetched(1, Some(m)), None);
    assert_eq!(engine.module_fetched(2, None), None);
    assert_eq!(
        result(&mut engine, "got.join()"),
        "bare TypeError,2,TypeError"
    );
    // From another origin's script (muted), against `about:blank`: a
    // relative specifier resolves to nothing, and nothing is fetched.
    script(
        &sent,
        "https://other.test/x.js",
        "import('./n.mjs').catch(e => got.push('muted ' + e.name));",
        true,
    );
    run(&mut engine, "importScripts('https://other.test/x.js');");
    assert_eq!(result(&mut engine, "got.pop()"), "muted TypeError");
    assert_eq!(sent.borrow().modules.len(), 2);
}

#[test]
fn shared_worker_global_scope_and_connect_event() {
    let (mut engine, sent) = worker_with_global_kind(
        dom::WorkerKind::Shared,
        "https://example.test/sw.js",
        Instant::now(),
        false,
    );
    assert_eq!(
        result(
            &mut engine,
            "[self instanceof SharedWorkerGlobalScope, \
              self instanceof WorkerGlobalScope, \
              'DedicatedWorkerGlobalScope' in self, \
              'SharedWorker' in self, \
              'Worker' in self, \
              'postMessage' in self, \
              'onmessage' in self, \
              'onconnect' in self, \
              self.name].join()"
        ),
        "true,true,false,false,true,false,false,true,fib"
    );
    // All exposed interfaces (excluding `[no_interface_object]`) match
    // `Exposed::in_shared_worker()`.
    let pairs: Vec<_> = dom_api::INTERFACES
        .iter()
        .map(|desc| {
            format!(
                "[{:?}, {}]",
                desc.name,
                desc.exposed.in_shared_worker() && !desc.no_interface_object
            )
        })
        .collect();
    assert_eq!(
        result(
            &mut engine,
            &format!(
                "[{}].filter(([n, want]) => (n in self) !== want).map(([n]) => n).join()",
                pairs.join(",")
            )
        ),
        ""
    );
    // Static import in classic script is a top-level parse error; eval() /
    // JSON.parse() SyntaxError is a runtime error that stays on the global
    // and never calls `host.report_error`.
    let script = |source| ClassicScript {
        source,
        url: "https://example.test/sw.js",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    };
    assert_eq!(
        engine.run_classic_script(&script("import './x.js';")),
        ScriptRunOutcome::ParseError
    );
    assert!(sent.borrow().errors.is_empty());
    run(
        &mut engine,
        "globalThis.seenErrors = []; \
         self.addEventListener('error', e => seenErrors.push(e.message));",
    );
    assert_eq!(
        engine.run_classic_script(&script("eval('(');")),
        ScriptRunOutcome::Ran
    );
    assert_eq!(
        engine.run_classic_script(&script("JSON.parse('{');")),
        ScriptRunOutcome::Ran
    );
    assert_eq!(result(&mut engine, "seenErrors.length"), "2");
    assert!(
        sent.borrow().errors.is_empty(),
        "shared worker runtime errors must not propagate to host"
    );
    // Uncaught errors from a nested dedicated Worker report on the
    // SharedWorkerGlobalScope without propagating out to `host.report_error`.
    let nested = Rc::new(Workers::default());
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            worker_host: Some(Box::new(OwnerHost(nested))),
            ..Default::default()
        },
        ..Default::default()
    });
    run(&mut engine, "globalThis.child = new Worker('child.js');");
    engine.worker_error(
        1,
        &WorkerError {
            message: "Uncaught Error: nested".to_owned(),
            filename: "https://example.test/child.js".to_owned(),
            lineno: 1,
            colno: 1,
        },
    );
    run_tasks_till_idle(&mut engine);
    assert_eq!(result(&mut engine, "seenErrors.length"), "3");
    assert!(
        sent.borrow().errors.is_empty(),
        "nested dedicated worker errors must not propagate past SharedWorkerGlobalScope"
    );
    // `connect` MessageEvent has data === "", source === ports[0], trusted,
    // and leaves the port unstarted until script enables it.
    run(
        &mut engine,
        "globalThis.connected = ''; \
         self.onconnect = e => { \
           connected = [e.isTrusted, e.type, e.data === '', typeof e.data, \
             e.ports.length, e.source === e.ports[0], e.origin === '', \
             e.lastEventId === '', e instanceof MessageEvent].join(); \
           globalThis.connectedPort = e.ports[0]; \
         };",
    );
    let (_client_end, worker_end) = dom::PortEnd::pair();
    engine.dispatch_connect(worker_end);
    assert_eq!(
        result(&mut engine, "connected"),
        "true,connect,true,string,1,true,true,true,true"
    );
    // `name` is `[Replaceable]`.
    run(&mut engine, "self.name = 'custom';");
    assert_eq!(result(&mut engine, "self.name"), "custom");
    // `close()` notifies the host.
    run(&mut engine, "close();");
    assert!(sent.borrow().closed);
}

#[test]
fn shared_worker_constructor_options_and_plain_error_event() {
    let (mut engine, workers) = page();
    assert_eq!(
        page_result(
            &mut engine,
            "(() => { \
               globalThis.w1 = new SharedWorker('a.js'); \
               globalThis.w2 = new SharedWorker('b.js', 'named'); \
               globalThis.w3 = new SharedWorker('c.js', null); \
               globalThis.w4 = new SharedWorker('d.js', { name: 'opt', type: 'classic', credentials: 'omit' }); \
               globalThis.w5 = new SharedWorker('e.js', { type: 'module', credentials: 'include' }); \
               return [w1 instanceof SharedWorker, w1.port instanceof MessagePort, \
                 w1.port === w1.port, 'terminate' in w1, 'postMessage' in w1].join(); \
             })()"
        ),
        "true,true,true,false,false"
    );
    let summary: Vec<_> = workers
        .shared
        .borrow()
        .iter()
        .map(|s| {
            (
                s.url.as_str().to_owned(),
                s.name.clone(),
                s.module,
                s.credentials,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                "https://example.test/a.js".to_owned(),
                String::new(),
                false,
                dom::ScriptCors::Anonymous
            ),
            (
                "https://example.test/b.js".to_owned(),
                "named".to_owned(),
                false,
                dom::ScriptCors::Anonymous
            ),
            (
                "https://example.test/c.js".to_owned(),
                String::new(),
                false,
                dom::ScriptCors::Anonymous
            ),
            (
                "https://example.test/d.js".to_owned(),
                "opt".to_owned(),
                false,
                dom::ScriptCors::Omit
            ),
            (
                "https://example.test/e.js".to_owned(),
                String::new(),
                true,
                dom::ScriptCors::UseCredentials
            ),
        ]
    );
    // Invalid URL throws SyntaxError; invalid enum throws TypeError.
    assert!(page_result(&mut engine, "new SharedWorker('http://[')").contains("SyntaxError"));
    assert!(
        page_result(&mut engine, "new SharedWorker('a.js', { type: 'bogus' })")
            .contains("TypeError")
    );
    assert!(
        page_result(
            &mut engine,
            "new SharedWorker('a.js', { credentials: 'bogus' })"
        )
        .contains("TypeError")
    );
    // `shared_worker_error` fires a plain trusted Event('error') (not ErrorEvent)
    // and never triggers window.onerror.
    page_result(
        &mut engine,
        "(() => { \
           globalThis.errLog = []; \
           globalThis.winErr = 0; \
           window.onerror = () => { winErr++; }; \
           w1.onerror = e => errLog.push([e.type, e.isTrusted, e.bubbles, e.cancelable, e instanceof Event, e instanceof ErrorEvent].join()); \
         })()",
    );
    engine.shared_worker_error(1);
    engine.shared_worker_error(1);
    assert_eq!(
        page_result(&mut engine, "errLog.join('|') + ':' + winErr"),
        "error,true,false,false,true,false:0"
    );
    // Navigating away does not send dedicated-worker `terminate` for SharedWorker objects.
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/next.html",
            Instant::now(),
        )
        .expect("a window");
    assert!(workers.asked.borrow().is_empty());
}

#[test]
fn workers_expose_is_secure_context_and_random_uuid_by_flag() {
    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        for (secure, expected) in [(true, "true,true,36,false"), (false, "false,false,0,false")] {
            let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
            TOKENS.with(|tokens| {
                engine.bind_hosts(dom_api::WorkerHostBundle {
                    common: dom_api::CommonThreadHosts {
                        task_waker: Some(tokens.waker()),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            });
            let sent = Rc::new(RefCell::new(Sent::default()));
            let url = url::Url::parse("https://example.test/w.js").unwrap();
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
                    is_secure_context: secure,
                    prohibits_mixed_security_contexts: secure,
                    insecure_requests_policy:
                        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                    agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                    referrer_policy: dom::ReferrerPolicy::Default,
                    content_security_policies: std::sync::Arc::default(),
                },
                Box::new(Host(sent.clone())),
            );
            assert_eq!(
                result(
                    &mut engine,
                    "[self.isSecureContext, 'randomUUID' in crypto, \
                      typeof crypto.randomUUID === 'function' ? crypto.randomUUID().length : 0, \
                      'WakeLock' in self].join()"
                ),
                expected,
                "kind={kind:?} secure={secure}"
            );
        }
    }
}

#[test]
fn dedicated_worker_animation_frames_semantics_and_shared_worker_omission() {
    // `SharedWorkerGlobalScope` must NOT expose `AnimationFrameProvider`.
    let mut shared =
        V8WorkerEngine::new(EngineSettings { web_tests: true }, dom::WorkerKind::Shared);
    TOKENS.with(|tokens| {
        shared.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                ..Default::default()
            },
            ..Default::default()
        });
    });
    let shared_sent = Rc::new(RefCell::new(Sent::default()));
    let url = url::Url::parse("https://example.test/sw.js").unwrap();
    shared.create_global(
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
            agent_cluster: dom::AgentCluster::unique(),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: std::sync::Arc::default(),
        },
        Box::new(Host(shared_sent)),
    );
    assert_eq!(
        result(
            &mut shared,
            "['requestAnimationFrame' in self, 'cancelAnimationFrame' in self, \
              typeof self.requestAnimationFrame, typeof self.cancelAnimationFrame].join()"
        ),
        "false,false,undefined,undefined"
    );
    assert!(!shared.has_animation_frames());

    // `DedicatedWorkerGlobalScope` exposes both with `length === 1` and full
    // HTML animation-frame callback ordering, microtask checkpoints, canceling,
    // exception reporting, re-entrancy, and `unsigned long` (`ToUint32`) handles.
    let (mut engine, sent) = worker();
    assert!(!engine.has_animation_frames());
    assert_eq!(
        result(
            &mut engine,
            "(() => { \
               'use strict'; \
               let bad = 'none'; \
               try { requestAnimationFrame(123); } catch (e) { bad = e.name; } \
               globalThis.log = []; \
               globalThis.times = []; \
               const h1 = requestAnimationFrame(function(t) { \
                 log.push('cb1:' + (this === undefined)); \
                 times.push(t); \
                 cancelAnimationFrame(h2); \
                 Promise.resolve().then(() => log.push('micro1')); \
                 requestAnimationFrame(t2 => { log.push('nested'); times.push(t2); }); \
               }); \
               const h2 = requestAnimationFrame(() => log.push('cb2-cancelled')); \
               const h3 = requestAnimationFrame(t => { \
                 log.push('cb3'); \
                 times.push(t); \
                 throw new Error('raf-boom'); \
               }); \
               const h4 = requestAnimationFrame(t => { \
                 log.push('cb4'); \
                 times.push(t); \
                 Promise.resolve().then(() => log.push('micro4')); \
               }); \
               const h5 = requestAnimationFrame(() => log.push('cb5-wrap-cancelled')); \
               cancelAnimationFrame(-1); \
               cancelAnimationFrame(4294967296 + h5); \
               return [typeof requestAnimationFrame, requestAnimationFrame.length, \
                       cancelAnimationFrame.length, bad, h1, h2, h3, h4, h5].join(','); \
             })()"
        ),
        "function,1,1,TypeError,1,2,3,4,5"
    );
    assert!(engine.has_animation_frames());

    let t1 = Instant::now() + std::time::Duration::from_millis(16);
    engine.run_animation_frames(t1);
    assert!(
        engine.has_animation_frames(),
        "nested rAF requested during frame 1 waits for frame 2"
    );
    assert_eq!(
        result(
            &mut engine,
            "[log.join('|'), times.length, times[0] >= 0, \
              times[0] === times[1], times[1] === times[2]].join(',')"
        ),
        "cb1:true|micro1|cb3|cb4|micro4,3,true,true,true"
    );
    let errors: Vec<_> = sent
        .borrow()
        .errors
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(errors, ["Uncaught Error: raf-boom"]);

    let t2 = t1 + std::time::Duration::from_millis(17);
    engine.run_animation_frames(t2);
    assert!(!engine.has_animation_frames());
    assert_eq!(
        result(
            &mut engine,
            "[log.join('|'), times.length, times[3] > times[0]].join(',')"
        ),
        "cb1:true|micro1|cb3|cb4|micro4|nested,4,true"
    );
}

#[test]
fn report_error_in_dedicated_and_shared_workers() {
    let (mut dedicated, d_sent) = worker_with_global_kind(
        dom::WorkerKind::Dedicated,
        "https://example.test/worker.js",
        Instant::now(),
        false,
    );
    assert_eq!(
        result(
            &mut dedicated,
            "(() => { \
              const out = []; \
              try { self.reportError(); } catch (e) { out.push(e.name + ':' + e.message.includes(\"'WorkerGlobalScope'\")); } \
              self.addEventListener('error', (e) => { out.push('u:' + e.error.message + ':' + (e.lineno > 0) + ':' + (e.colno > 0)); }, { once: true }); \
              self.reportError(new Error('uncanceled')); \
              self.addEventListener('error', (e) => { out.push('c:' + e.error.message); e.preventDefault(); }, { once: true }); \
              self.reportError(new Error('canceled')); \
              return out.join('|'); \
            })()"
        ),
        "TypeError:true|u:uncanceled:true:true|c:canceled"
    );
    let forwarded: Vec<_> = d_sent
        .borrow()
        .errors
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(forwarded, ["Uncaught Error: uncanceled"]);

    // SharedWorker runtime errors stay on the worker global and are never forwarded to clients.
    let (mut shared, s_sent) = worker_with_global_kind(
        dom::WorkerKind::Shared,
        "https://example.test/shared.js",
        Instant::now(),
        false,
    );
    assert_eq!(
        result(
            &mut shared,
            "(() => { \
              let got = 'none'; \
              self.addEventListener('error', (e) => { got = e.error.message; }, { once: true }); \
              self.reportError(new Error('shared-boom')); \
              return got; \
            })()"
        ),
        "shared-boom"
    );
    assert!(s_sent.borrow().errors.is_empty());
}

/// The window's document with `policy` (enforced).
fn with_policy(engine: &mut crate::TestEngine, policy: &str) {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let own = SelfSource::new("https", "example.test", Some(443));
    let policies: std::sync::Arc<[Policy]> = [Policy::parse(
        policy,
        Disposition::Enforce,
        Delivery::Header,
        &own,
    )]
    .into();
    let top = engine.top_frame();
    let document = engine.local_root_document(top).expect("its document");
    engine.dom_mut().mutate(|cx| {
        cx.set_document_content_security_policies(document.get(cx.gc), policies);
    });
}

/// A `Worker` or a `SharedWorker` whose script the window's policies
/// refuse (`worker-src`, here falling back to `script-src`) is never
/// started: its host is told so, which fails it as a script that couldn't
/// be had (an `error` at it), and a violation is told at the document
/// first. One they allow starts; `'strict-dynamic'` allows any.
#[test]
fn a_worker_its_creators_policies_refuse_is_never_started() {
    let (mut engine, workers) = page();
    with_policy(&mut engine, "script-src 'self'");
    assert_eq!(
        page_result(
            &mut engine,
            "(() => { globalThis.got = []; \
               addEventListener('securitypolicyviolation', e => \
                 got.push([e.target === document, e.effectiveDirective, e.violatedDirective, e.blockedURI].join(' '))); \
               globalThis.refused = new Worker('https://other.test/w.js'); \
               refused.onerror = () => got.push('error'); \
               globalThis.started = new Worker('w.js'); \
               globalThis.shared = new SharedWorker('https://other.test/s.js'); \
               return typeof refused + ' ' + typeof shared; })()"
        ),
        "object object"
    );
    let asked: Vec<_> = workers
        .asked
        .borrow()
        .iter()
        .map(|asked| match asked {
            Asked::Start(start) => format!("start {}", start.url),
            Asked::Refused => "refused".to_owned(),
            Asked::Post(id, _) => format!("post {id}"),
            Asked::Terminate(id) => format!("terminate {id}"),
        })
        .collect();
    assert_eq!(asked, ["refused", "start https://example.test/w.js"]);
    assert!(workers.shared.borrow().is_empty());
    assert_eq!(workers.refused_shared.borrow().len(), 1);
    engine.run_due_tasks();
    assert_eq!(
        page_result(&mut engine, "got.join('|')"),
        "true worker-src worker-src https://other.test/w.js|\
         true worker-src worker-src https://other.test/s.js"
    );
    // What its host posts for the refused one: as a script that couldn't
    // be had.
    engine.worker_script_failed(1);
    engine.run_due_tasks();
    assert!(page_result(&mut engine, "got.join('|')").ends_with("|error"));

    let (mut engine, workers) = page();
    with_policy(&mut engine, "worker-src 'strict-dynamic'");
    page_result(&mut engine, "new Worker('https://other.test/w.js')");
    assert!(matches!(&workers.asked.borrow()[..], [Asked::Start(_)]));
}

/// What a worker's creator's policies found at a redirect of its script
/// (the browser follows them) is told at the creator's document, as one
/// found there; nothing for a worker that isn't its.
#[test]
fn a_workers_scripts_violations_are_told_at_its_creator() {
    use site::csp::{Delivery, Disposition, FetchMetadata, Policy, RequestDestination, SelfSource};

    let (mut engine, _) = page();
    page_result(
        &mut engine,
        "(() => { globalThis.got = []; \
           addEventListener('securitypolicyviolation', e => \
             got.push([e.target === document, e.effectiveDirective, e.blockedURI].join(' '))); \
           globalThis.worker = new Worker('w.js'); \
           globalThis.shared = new SharedWorker('s.js'); })()",
    );
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies = [Policy::parse(
        "worker-src 'self'",
        Disposition::Enforce,
        Delivery::Header,
        &own,
    )];
    let asked = url::Url::parse("https://example.test/w.js").unwrap();
    let violations = site::csp::violations_of_request(
        &policies,
        RequestDestination::Worker,
        &FetchMetadata::default(),
        &url::Url::parse("https://other.test/w.js").unwrap(),
        &asked,
        true,
    );
    assert_eq!(violations.len(), 1);
    engine.worker_csp_violations(2, violations.clone());
    engine.worker_csp_violations(1, violations.clone());
    engine.run_due_tasks();
    assert_eq!(
        page_result(&mut engine, "got.join('|')"),
        "true worker-src https://example.test/w.js"
    );
    // A `SharedWorker`'s, by its connection's number.
    engine.shared_worker_csp_violations(2, violations.clone());
    engine.shared_worker_csp_violations(1, violations);
    engine.run_due_tasks();
    assert_eq!(
        page_result(&mut engine, "got.join('|')"),
        "true worker-src https://example.test/w.js|true worker-src https://example.test/w.js"
    );
}

/// What its host says of the loads that ended is for the worker's own
/// `performance`, on its clock, and what it says of a worker's script's for that
/// of whoever has its `Worker`, a page or a worker; nothing for a worker that
/// isn't theirs.
#[test]
fn loads_are_told_of_to_whom_they_are_for() {
    let ended = |name: &str| {
        let start = Instant::now();
        let end = start + std::time::Duration::from_millis(5);
        let by = dom::ResourceInitiator::Other;
        vec![dom::EndedLoad::unknown(
            None,
            name.to_owned(),
            by,
            start,
            end,
        )]
    };
    let told = "performance.getEntriesByType('resource').map(e => \
         [e.name, e.initiatorType, Math.round(e.duration), e.startTime >= 0 && e.startTime <= performance.now()].join(' ')).join('|')";
    let make = "(() => { globalThis.child = new Worker('w.js'); })()";

    let (mut engine, _) = page();
    page_result(&mut engine, make);
    engine.worker_loads_ended(2, ended("https://example.test/other.js"));
    engine.worker_loads_ended(1, ended("https://example.test/w.js"));
    assert_eq!(
        page_result(&mut engine, told),
        "https://example.test/w.js other 5 true"
    );

    let (mut engine, _) = worker();
    let workers = Rc::new(Workers::default());
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            worker_host: Some(Box::new(OwnerHost(workers))),
            ..Default::default()
        },
        ..Default::default()
    });
    result(&mut engine, make);
    engine.worker_loads_ended(2, ended("https://example.test/other.js"));
    engine.worker_loads_ended(1, ended("https://example.test/w.js"));
    engine.loads_ended(ended("https://example.test/a"));
    assert_eq!(
        result(&mut engine, told),
        "https://example.test/w.js other 5 true|https://example.test/a other 5 true"
    );
}

/// A worker's requests are asked of its own policies before they are
/// sent: a `fetch()` they refuse is handed to its host refused, an
/// `importScripts()` never fetched (a `NetworkError`), an `import()`
/// handed refused; what its host found at a script's redirects is told
/// too. Each violation is a `securitypolicyviolation` at its global.
#[test]
fn a_workers_requests_are_asked_of_its_own_policies() {
    use site::csp::{Delivery, Disposition, FetchMetadata, Policy, RequestDestination, SelfSource};

    let (mut engine, sent) = worker_with_policy("connect-src 'self'; script-src 'self'");
    script(&sent, "https://example.test/moved.js", "1", false);
    let own = SelfSource::new("https", "example.test", Some(443));
    let policies = [Policy::parse(
        "script-src 'self'",
        Disposition::Report,
        Delivery::Header,
        &own,
    )];
    let moved = url::Url::parse("https://example.test/moved.js").unwrap();
    sent.borrow_mut().script_violations.insert(
        moved.to_string(),
        site::csp::violations_of_request(
            &policies,
            RequestDestination::Script,
            &FetchMetadata::default(),
            &url::Url::parse("https://other.test/moved.js").unwrap(),
            &moved,
            true,
        ),
    );
    assert_eq!(
        result(
            &mut engine,
            "(() => { globalThis.got = []; \
               addEventListener('securitypolicyviolation', e => \
                 got.push([e.target === self, e.effectiveDirective, e.blockedURI, e.disposition].join(' '))); \
               fetch('https://other.test/data').catch(e => got.push('fetch ' + e.name)); \
               fetch('https://example.test/data'); \
               try { importScripts('https://other.test/s.js'); } catch (e) { got.push('importScripts ' + e.name); } \
               importScripts('https://example.test/moved.js'); \
               import('https://other.test/m.js').catch(() => {}); \
               return 'ran'; })()"
        ),
        "ran"
    );
    {
        let sent = sent.borrow();
        let fetched: Vec<_> = sent
            .fetches
            .iter()
            .map(|fetch| fetch.url.as_str())
            .collect();
        assert_eq!(fetched, ["https://example.test/data"]);
        assert_eq!(sent.fetched, ["https://example.test/moved.js"]);
        assert!(sent.modules.is_empty());
        assert_eq!(
            sent.asked,
            [
                "refuse https://other.test/data",
                "refuse module https://other.test/m.js"
            ]
        );
    }
    // Its thread's loads' redirects, asked as they come: told by the URL
    // first asked for.
    let connect = RequestDestination::Empty;
    assert!(engine.csp_allows_redirect(
        connect,
        "https://example.test/a",
        "https://example.test/b"
    ));
    assert!(!engine.csp_allows_redirect(connect, "https://example.test/a", "https://other.test/b"));
    run_tasks_till_idle(&mut engine);
    assert_eq!(
        result(&mut engine, "got.join('|')"),
        "importScripts NetworkError|\
         true connect-src https://other.test/data enforce|\
         true script-src-elem https://other.test/s.js enforce|\
         true script-src-elem https://example.test/moved.js report|\
         true script-src-elem https://other.test/m.js enforce|\
         true connect-src https://example.test/a enforce"
    );
    // Its console's: what its thread prints.
    let notes: Vec<_> = engine
        .take_console_notes()
        .into_iter()
        .filter(|note| note.source == dom::ConsoleSource::Security)
        .map(|note| (note.document, note.url))
        .collect();
    assert_eq!(notes.len(), 5, "{notes:?}");
    assert!(
        notes
            .iter()
            .all(|note| *note == (None, "https://example.test/w.js".to_owned())),
        "{notes:?}"
    );
}

/// What the browser found at the redirects of a worker's `EventSource`
/// (it follows them) is told at the worker's global; what its creator's
/// policies found of a worker it made is told at its own global, the
/// creator's, for that `Worker`. Nothing for a connection or a worker that
/// isn't its.
#[test]
fn a_workers_browser_found_violations_are_told_at_its_global() {
    use site::csp::{FetchMetadata, RequestDestination};

    let (mut engine, _) = worker_with_policy("connect-src 'self'; worker-src 'self'");
    let dom_sink = dom::RecordingDomSink::new();
    let nested = Rc::new(Workers::default());
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            dom_sink: Some(Box::new(Rc::clone(&dom_sink))),
            worker_host: Some(Box::new(OwnerHost(nested.clone()))),
            ..Default::default()
        },
        ..Default::default()
    });
    assert_eq!(
        result(
            &mut engine,
            "(() => { globalThis.got = []; \
               addEventListener('securitypolicyviolation', e => \
                 got.push([e.target === self, e.effectiveDirective, e.blockedURI].join(' '))); \
               globalThis.source = new EventSource('https://example.test/sse'); \
               globalThis.child = new Worker('child.js'); return 'made'; })()"
        ),
        "made"
    );
    let connection = dom_sink
        .take_event_source_commands()
        .into_iter()
        .find_map(|command| match command {
            dom::EventSourceCommand::Connect { connection_id, .. } => Some(connection_id),
            _ => None,
        })
        .expect("its connection");
    let found = |destination, asked: &str| {
        let own = site::csp::SelfSource::new("https", "example.test", Some(443));
        let policies = [site::csp::Policy::parse(
            "connect-src 'self'; worker-src 'self'",
            site::csp::Disposition::Enforce,
            site::csp::Delivery::Header,
            &own,
        )];
        let asked = url::Url::parse(asked).unwrap();
        site::csp::violations_of_request(
            &policies,
            destination,
            &FetchMetadata::default(),
            &url::Url::parse("https://other.test/moved").unwrap(),
            &asked,
            true,
        )
    };
    let sse = "https://example.test/sse";
    let child = "https://example.test/child.js";
    engine.event_source_csp_violations(connection + 1, found(RequestDestination::Empty, sse));
    engine.event_source_csp_violations(connection, found(RequestDestination::Empty, sse));
    engine.worker_csp_violations(2, found(RequestDestination::Worker, child));
    engine.worker_csp_violations(1, found(RequestDestination::Worker, child));
    run_tasks_till_idle(&mut engine);
    assert_eq!(
        result(&mut engine, "got.join('|')"),
        "true connect-src https://example.test/sse|true worker-src https://example.test/child.js"
    );
}

/// A module worker's graph's static imports aren't its own policies' to
/// ask (its creator's are, by its host): asked of its host as they are;
/// its `import()`'s are its own.
#[test]
fn a_module_workers_static_imports_are_not_asked_of_its_own_policies() {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let own = SelfSource::new("https", "example.test", Some(443));
    let (mut engine, sent) = worker_with(
        dom::WorkerKind::Dedicated,
        "https://example.test/w.mjs",
        Instant::now(),
        true,
        [Policy::parse(
            "script-src 'none'",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        )]
        .into(),
    );
    let root = module(
        "https://example.test/w.mjs",
        "import { x } from './a.mjs'; import('./b.mjs').catch(() => {});",
    );
    let url = url::Url::parse("https://example.test/w.mjs").unwrap();
    assert_eq!(
        engine.run_module_graph(&url, root, dom::ScriptCors::Anonymous),
        None
    );
    assert_eq!(
        sent.borrow().modules,
        [(
            "https://example.test/a.mjs".to_owned(),
            dom::ScriptCors::Anonymous,
            true
        )]
    );
    assert!(sent.borrow().asked.is_empty());
    let a = module("https://example.test/a.mjs", "export const x = 1;");
    assert_eq!(engine.module_fetched(1, Some(a)), Some(true));
    assert_eq!(
        sent.borrow().asked,
        ["refuse module https://example.test/b.mjs"]
    );
}

/// A worker's strings compiled as script are asked of its own policies,
/// which it has from its start: refused, `eval` throws and a string timer
/// is none, each told at its global; WebAssembly too.
#[test]
fn a_workers_strings_are_asked_of_its_own_policies() {
    let (mut engine, _) = worker_with_policy("script-src 'self'");
    assert_eq!(
        result(
            &mut engine,
            "(() => { globalThis.got = []; \
               addEventListener('securitypolicyviolation', e => \
                 got.push([e.target === self, e.blockedURI, e.effectiveDirective].join(' '))); \
               var thrown; try { eval('1'); } catch (e) { thrown = e.name; } \
               var module; try { new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])); } \
               catch (e) { module = e.name; } \
               return [thrown, setTimeout('1'), module, eval(2)].join(); })()"
        ),
        "EvalError,0,CompileError,2"
    );
    run_tasks_till_idle(&mut engine);
    assert_eq!(
        result(&mut engine, "got.join('|')"),
        "true eval script-src|true wasm-eval script-src|true eval script-src"
    );

    let (mut engine, _) = worker_with_policy("img-src 'none'");
    assert_eq!(result(&mut engine, "eval('3')"), "3");
}

/// Workers share `IndexedDbSink` and `StreamSink` directly via `WorkerHostBundle`
/// (without routing through `WorkerGlobalHost`), and `WorkerEngine::teardown`
/// aborts active `DomSink` resources and clears local IndexedDB scopes without
/// sending a `ForgetScope` (whose worker-local scope id would collide with main-thread
/// document scopes).
#[test]
fn worker_uses_shared_indexed_db_sink_and_teardown_cleans_local_state() {
    use std::cell::Cell;

    use dom_api::{IndexedDbSink, OutboundIdbRequest, StreamSink};
    use protocol::indexed_db::{IdbHostRequest, IdbSource};

    struct RecordingIdbSink(Rc<RefCell<Vec<IdbHostRequest>>>);
    impl IndexedDbSink for RecordingIdbSink {
        fn send(&self, request: OutboundIdbRequest) {
            if let OutboundIdbRequest::Ready(req) = request {
                self.0.borrow_mut().push(req);
            }
        }
    }

    struct RecordingStreamSink(Rc<RefCell<Vec<u64>>>);
    impl StreamSink for RecordingStreamSink {
        fn cancel_fetch_stream(&self, stream_id: u64) {
            self.0.borrow_mut().push(stream_id);
        }
    }

    struct TokenHost(protocol::WorkerToken);
    impl dom_api::WorkerGlobalHost for TokenHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn close(&self) {}
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript {
                script: None,
                csp_violations: Vec::new(),
            }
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
            0
        }
        fn worker_token(&self) -> Option<protocol::WorkerToken> {
            Some(self.0)
        }
    }

    let worker_token = protocol::WorkerToken::Dedicated(protocol::DedicatedWorkerToken([7; 16]));
    let mut engine = V8WorkerEngine::new(
        EngineSettings { web_tests: true },
        dom::WorkerKind::Dedicated,
    );
    let url = url::Url::parse("https://example.test/idb-worker.js").unwrap();
    let dom_sink = dom::RecordingDomSink::new();
    let idb_sent = Rc::new(RefCell::new(Vec::new()));
    let stream_starts = Rc::new(RefCell::new(Vec::new()));
    let next_idb = Rc::new(Cell::new(100u64));
    let next_idb_ref = Rc::clone(&next_idb);
    TOKENS.with(|tokens| {
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                dom_sink: Some(Box::new(Rc::clone(&dom_sink))),
                indexed_db_sink: Some(Box::new(RecordingIdbSink(Rc::clone(&idb_sent)))),
                indexed_db_ids: Some(Box::new(move || {
                    let id = next_idb_ref.get();
                    next_idb_ref.set(id + 1);
                    id
                })),
                stream_sink: Some(Box::new(RecordingStreamSink(Rc::clone(&stream_starts)))),
                ..Default::default()
            },
            ..Default::default()
        });
    });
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
            content_security_policies: std::sync::Arc::default(),
        },
        Box::new(TokenHost(worker_token)),
    );

    run(
        &mut engine,
        "globalThis.req = indexedDB.open('wdb', 1); \
         globalThis.ws = new WebSocket('wss://example.test/sock'); \
         globalThis.bc = new BroadcastChannel('chan');",
    );

    // IndexedDB open was dispatched directly through the shared `IndexedDbSink`.
    assert!(
        matches!(
            idb_sent.borrow().as_slice(),
            [IdbHostRequest::Open {
                source,
                request_id: 100,
                ..
            }] if *source == IdbSource::Worker(worker_token)
        ),
        "expected Worker Open on IndexedDbSink, got {:?}",
        idb_sent.borrow()
    );
    idb_sent.borrow_mut().clear();

    // Delivering `UpgradeNeeded` commits the versionchange transaction via
    // `ScriptHost::send_indexed_db` through the same shared `IndexedDbSink`.
    engine.indexed_db_event(dom_api::AdoptedIdbEvent::plain(
        protocol::indexed_db::IdbClientEvent::UpgradeNeeded {
            request_id: 100,
            connection_id: 1,
            transaction_id: 200,
            old_version: 0,
            new_version: 1,
            metadata: protocol::indexed_db::BoundedIdbMetadata::try_encode(
                &protocol::indexed_db::IdbDatabaseMetadata {
                    name: protocol::indexed_db::IdbString::from_utf8("wdb"),
                    version: 1,
                    next_store_id: 1,
                    next_index_id: 1,
                    object_stores: Vec::new(),
                },
            )
            .unwrap(),
        },
    ));
    assert!(
        matches!(
            idb_sent.borrow().as_slice(),
            [IdbHostRequest::CommitTransaction {
                source,
                transaction_id: 200,
            }] if *source == IdbSource::Worker(worker_token)
        ),
        "expected Worker CommitTransaction via ScriptHost::send_indexed_db, got {:?}",
        idb_sent.borrow()
    );
    idb_sent.borrow_mut().clear();
    let _ = dom_sink.take_websocket_commands();
    let _ = dom_sink.take_broadcast_channel_commands();

    // `teardown()` aborts DomSink resources and clears local IDB scopes without
    // emitting `ForgetScope`.
    engine.teardown();

    let ws_cmds = dom_sink.take_websocket_commands();
    assert!(
        ws_cmds
            .iter()
            .any(|cmd| matches!(cmd, dom::WebSocketCommand::Abort { .. })),
        "expected WebSocket Abort on teardown, got {ws_cmds:?}"
    );
    let bc_cmds = dom_sink.take_broadcast_channel_commands();
    assert!(
        bc_cmds
            .iter()
            .any(|cmd| matches!(cmd, dom::BroadcastChannelCommand::Unregister { .. })),
        "expected BroadcastChannel Unregister on teardown, got {bc_cmds:?}"
    );
    assert!(
        idb_sent.borrow().is_empty(),
        "worker teardown must not send ForgetScope, got {:?}",
        idb_sent.borrow()
    );
}
