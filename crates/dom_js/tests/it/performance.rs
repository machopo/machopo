//! `performance`: its clock (`now()`, `timeOrigin`), User Timing's marks
//! and measures (their times, `detail`, the buffer and its order, the
//! errors), `PerformanceObserver` (its task, its modes, `buffered`,
//! `takeRecords()`, `disconnect()`, `supportedEntryTypes`, the console's
//! warnings of what it ignores), and Navigation
//! Timing (the navigation entry of the timing the host gave, the
//! document's times marked as its events fire, `performance.timing` and
//! `performance.navigation`).

use dom::{NavigationTiming, NavigationType};
use dom_api::{DocumentReadiness, ScriptEngine};

use crate::history::Page;

#[test]
fn the_clock_and_user_timing() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var r = [performance === window.performance, performance instanceof EventTarget, Object.prototype.toString.call(performance), \
             performance.now() >= 0, Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 1000]; \
             var t = performance.now() * 10; r.push(Math.abs(t - Math.round(t)) < 1e-6); r.join()"
        ),
        "true,true,[object Performance],true,true,true"
    );
    assert_eq!(
        page.eval(
            "var a = performance.mark('a', { startTime: 5, detail: { x: [1] } }); var b = performance.mark('b', { startTime: 2 }); \
             var r = [a instanceof PerformanceMark, a.entryType, a.name, a.startTime, a.duration, JSON.stringify(a.detail), a.detail === a.detail, String(b.detail)]; \
             r.push(performance.getEntries().map(e => e.name).join('|'), performance.getEntriesByType('mark').length, performance.getEntriesByName('a')[0] === a); \
             var m = performance.measure('m', 'b', 'a'); r.push(m instanceof PerformanceMeasure, m.startTime, m.duration); \
             r.push(performance.measure('o', { start: 1, duration: 3 }).duration, performance.measure('p', { end: 'a', duration: 1 }).startTime, \
             performance.measure('q', { start: 'b', end: 4, detail: 7 }).detail, performance.measure('s').startTime); \
             var c = new PerformanceMark('c'); r.push(performance.getEntriesByName('c').length, c.startTime > 0); \
             performance.clearMarks('a'); r.push(performance.getEntriesByType('mark').map(e => e.name).join('|')); performance.clearMeasures(); \
             r.push(performance.getEntriesByType('measure').length); r.join(' ')"
        ),
        "true mark a 5 0 {\"x\":[1]} true null b|a 2 true true 2 3 3 4 7 0 0 true b 0"
    );
    assert_eq!(
        page.eval(
            "var r = []; var tries = [() => performance.mark('fetchStart'), () => performance.mark('x', { startTime: -1 }), \
             () => performance.measure('x', 'nope'), () => performance.measure('x', { start: 1 }, 'b'), () => performance.measure('x', {}), \
             () => performance.measure('x', { detail: 1 }), () => performance.measure('x', { start: 1, end: 2, duration: 1 }), \
             () => performance.measure('x', 'domInteractive'), () => performance.mark('x', { detail: () => {} })]; \
             for (var t of tries) { try { t(); r.push('ok'); } catch (e) { r.push(e.name); } } \
             r.push(performance.measure('n', 'navigationStart').startTime); \
             performance.mark('dup', { startTime: 1 }); performance.mark('dup', { startTime: 9 }); r.push(performance.measure('x', 'dup').startTime); r.join()"
        ),
        "SyntaxError,TypeError,SyntaxError,TypeError,ok,TypeError,TypeError,InvalidAccessError,DataCloneError,0,9"
    );
}

/// `timeOrigin` is the window's time origin's Unix time: a window made
/// after its DOM has a later one.
#[test]
fn the_time_origin_is_the_windows() {
    use std::time::{Duration, Instant};

    use dom_api::{ClassicScript, EngineSettings};
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    std::thread::sleep(Duration::from_millis(60));
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    engine.run_classic_script(top, &ClassicScript {
        source: "testRunner.reportHarnessResults(String(Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 30))",
        url: "https://example.test/",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    assert_eq!(engine.take_harness_results().as_deref(), Some("true"));
}

/// A navigation that started before the engine (a renderer's first): the
/// window's time origin is before the DOM was made, and its clock counts
/// from there.
#[test]
fn a_time_origin_before_the_engine() {
    use std::time::{Duration, Instant};

    use dom_api::{ClassicScript, EngineSettings};
    let started = Instant::now()
        .checked_sub(Duration::from_millis(500))
        .expect("a monotonic clock past half a second");
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    drop(
        engine
            .create_window(top, "https://example.test/", started)
            .expect("a window"),
    );
    engine.run_classic_script(top, &ClassicScript {
        source: "testRunner.reportHarnessResults(String(performance.now() >= 500 && Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 30))",
        url: "https://example.test/",
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    assert_eq!(engine.take_harness_results().as_deref(), Some("true"));
}

#[test]
fn observers_are_called_in_a_task() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "var calls = []; var o = new PerformanceObserver((list, observer, options) => calls.push([list.getEntries().map(e => e.name).join('|'), \
         list.getEntriesByType('mark').length, list.getEntriesByName('y').length, observer === o, JSON.stringify(options)].join(' '))); \
         performance.mark('early'); o.observe({ type: 'mark', buffered: true }); performance.mark('y', { startTime: 0 }); 0",
    );
    assert_eq!(page.eval("calls.length"), "0", "not yet: a task");
    while page.engine.run_due_tasks() {}
    page.eval("performance.mark('z'); performance.measure('w'); 0");
    while page.engine.run_due_tasks() {}
    assert_eq!(
        page.eval("calls.join(' ; ')"),
        "y|early 2 1 true {\"droppedEntriesCount\":0} ; z 1 0 true {}"
    );
    assert_eq!(
        page.eval(
            "var r = []; try { o.observe({ entryTypes: ['mark'] }); } catch (e) { r.push(e.name); } \
             try { o.observe({}); } catch (e) { r.push(e.name); } try { o.observe({ type: 'mark', entryTypes: ['mark'] }); } catch (e) { r.push(e.name); } \
             performance.mark('t'); r.push(o.takeRecords().map(e => e.name).join(), o.takeRecords().length); \
             var p = new PerformanceObserver(() => r.push('p called')); p.observe({ entryTypes: ['measure', 'nope'] }); try { p.observe({ type: 'mark' }); } catch (e) { r.push(e.name); } \
             o.disconnect(); performance.mark('u'); \
             var q = new PerformanceObserver(() => {}); q.observe({ entryTypes: ['mark'] }); q.observe({ entryTypes: ['measure'] }); performance.mark('v'); r.push(q.takeRecords().length); \
             var q2 = new PerformanceObserver(() => {}); q2.observe({ type: 'mark' }); q2.disconnect(); q2.observe({ type: 'measure' }); performance.mark('v2'); r.push(q2.takeRecords().length); \
             r.push(JSON.stringify(PerformanceObserver.supportedEntryTypes), Object.getOwnPropertyDescriptor(PerformanceObserver.prototype, 'supportedEntryTypes')); r.join()"
        ),
        "InvalidModificationError,TypeError,TypeError,t,0,InvalidModificationError,0,0,[\"mark\",\"measure\",\"navigation\",\"resource\"],"
    );
    // A frozen array, the same each time.
    assert_eq!(
        page.eval(
            "var types = PerformanceObserver.supportedEntryTypes; \
             [types === PerformanceObserver.supportedEntryTypes, Object.isFrozen(types)].join()"
        ),
        "true,true"
    );
    while page.engine.run_due_tasks() {}
    assert_eq!(
        page.eval("calls.length"),
        "2",
        "disconnected; `p` observes measures only"
    );
}

/// An entry type machopo doesn't make, and `buffered` with `entryTypes`, are
/// warned of in the page's console, with Chrome 152's text.
#[test]
fn what_observe_ignores_is_warned_of() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "new PerformanceObserver(() => {}).observe({ type: 'nope' }); \
         new PerformanceObserver(() => {}).observe({ entryTypes: ['mark', 'x'], buffered: true }); \
         new PerformanceObserver(() => {}).observe({ type: 'mark', buffered: true }); 0",
    );
    assert_eq!(
        page.engine
            .dom_mut()
            .take_console_notes()
            .into_iter()
            .map(|note| note.text)
            .collect::<Vec<_>>(),
        [
            "The entry type 'nope' does not exist or isn't supported.",
            "The entry type 'x' does not exist or isn't supported.",
            "The PerformanceObserver does not support buffered flag with the entryTypes argument.",
        ]
    );
    assert_eq!(
        page.engine
            .dom_mut()
            .take_console_notes()
            .into_iter()
            .map(|note| note.text)
            .collect::<Vec<_>>(),
        Vec::<String>::new()
    );
}

#[test]
fn the_navigation_entry_and_the_legacy_timing() {
    let mut page = Page::new("https://example.test/doc");
    let top = page.engine.top_frame();
    page.engine.set_navigation_timing(
        top,
        NavigationTiming {
            navigation_type: NavigationType::Reload,
            resource: dom::ResourceTiming {
                initiator: dom::ResourceInitiator::Navigation,
                fetch_start: Some(1.0),
                request_start: Some(2.0),
                response_start: Some(3.0),
                response_end: Some(4.0),
                next_hop_protocol: "h2".into(),
                delivery: dom::ResourceDelivery::Network,
                encoded_body_size: 10,
                decoded_body_size: 20,
                response_status: 200,
                content_type: "text/html".into(),
                server_timing: site::server_timing::parse("render;dur=3"),
                ..dom::ResourceTiming::default()
            },
            dom_loading: Some(4.5),
            confidence_high: true,
            ..NavigationTiming::default()
        },
    );
    page.eval("var log = []; var o = new PerformanceObserver(list => log.push(list.getEntries()[0].entryType)); o.observe({ type: 'navigation' }); 0");
    page.engine
        .document_ready(top, DocumentReadiness::Interactive);
    page.engine
        .document_ready(top, DocumentReadiness::ContentLoaded);
    // Its times coarsened to 100 µs, jittered a tick at most: rounded to
    // the whole milliseconds given.
    assert_eq!(
        page.eval(
            "var n = performance.getEntriesByType('navigation')[0]; [n instanceof PerformanceNavigationTiming, n instanceof PerformanceResourceTiming, \
             n.name, n.entryType, n.startTime, n.type, Math.round(n.fetchStart), Math.round(n.requestStart), Math.round(n.responseStart), Math.round(n.responseEnd), n.nextHopProtocol, n.transferSize, \
             n.encodedBodySize, n.decodedBodySize, n.responseStatus, n.contentType, n.initiatorType, n.domInteractive > 0, n.domContentLoadedEventEnd >= n.domContentLoadedEventStart, \
             n.loadEventEnd, n.duration, n.confidence.value, n.confidence !== n.confidence, String(n.notRestoredReasons), n.serverTiming.map(t => t.name + t.duration), n.redirectCount].join(' ')"
        ),
        "true true https://example.test/doc navigation 0 reload 1 2 3 4 h2 310 10 20 200 text/html navigation true true 0 0 high true null render3 0"
    );
    page.eval("var inLoad; addEventListener('load', () => { inLoad = performance.now(); }); 0");
    page.engine.document_ready(top, DocumentReadiness::Loaded);
    while page.engine.run_due_tasks() {}
    // `navigationStart` is the time origin floored to a millisecond, not
    // clamped (as Chrome's); `timeOrigin` is clamped, and may go up a tick
    // past it: from it to a millisecond after.
    assert_eq!(
        page.eval(
            "var t = performance.timing; [log.join(), n.loadEventEnd >= inLoad && inLoad >= n.loadEventStart && n.loadEventStart >= n.domComplete && n.domComplete > 0, n.duration === n.loadEventEnd, \
             t === performance.timing, performance.timeOrigin - t.navigationStart >= 0 && performance.timeOrigin - t.navigationStart <= 1, t.fetchStart - t.navigationStart, t.unloadEventStart, t.redirectStart, \
             t.loadEventEnd >= t.navigationStart, performance.navigation.type, performance.navigation.redirectCount, PerformanceNavigation.TYPE_RELOAD, \
             performance.measure('d', 'fetchStart', 'responseEnd').duration].join(' ')"
        ),
        "navigation true true true true 1 0 0 true 1 0 1 3"
    );
}

/// `Event.timeStamp` is coarsened against the same clamped time origin as
/// `performance.now()`: whatever the window's time origin offset modulo 100 µs,
/// `before <= event.timeStamp <= after` holds monotonically.
#[test]
fn event_time_stamp_is_monotonic_with_performance_now() {
    use std::time::{Duration, Instant};

    use dom_api::{ClassicScript, EngineSettings};
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    for shift in (0..100).step_by(5) {
        let started = Instant::now()
            .checked_sub(Duration::from_micros(500_000 + shift))
            .expect("a monotonic clock past half a second");
        drop(
            engine
                .create_window(top, "https://example.test/", started)
                .expect("a window"),
        );
        engine.run_classic_script(
            top,
            &ClassicScript {
                source: "let bad = null; \
                         for (let i = 0; i < 400; i++) { \
                           const before = performance.now(); \
                           const e = new Event('x'); \
                           const after = performance.now(); \
                           if (e.timeStamp < before || e.timeStamp > after) { \
                             bad = `${before} <= ${e.timeStamp} <= ${after}`; \
                             break; \
                           } \
                         } \
                         testRunner.reportHarnessResults(bad ?? 'ok');",
                url: "https://example.test/",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        assert_eq!(
            engine.take_harness_results().as_deref(),
            Some("ok"),
            "shift {shift} us"
        );
    }
}

/// A load of `name` that `page`'s document asked for at `start` and that is
/// over 5 ms later, told of as the host does.
fn load_ends(page: &mut Page, name: &str, start: f64) {
    load_ends_with(page, name, start, "");
}

/// The same, whose server measured what `server_timing` has.
fn load_ends_with(page: &mut Page, name: &str, start: f64, server_timing: &str) {
    let top = page.engine.top_frame();
    let document = page.engine.local_root_document(top).expect("a document");
    page.engine.dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        let context = cx.window_context(cx.window_of(document).expect("a window"));
        let timing = dom::ResourceTiming {
            initiator: dom::ResourceInitiator::Img,
            fetch_start: Some(start),
            response_end: Some(start + 5.0),
            server_timing: site::server_timing::parse(server_timing),
            ..dom::ResourceTiming::default()
        };
        dom_api::add_resource_timing(cx, context, name, start, timing);
    });
}

/// `resource` entries are listed with the others in the order they started,
/// though the first to end is the first in the buffer; the marks' `clear`s
/// leave them, and theirs leaves the marks.
#[test]
fn resource_entries_beside_the_others() {
    let mut page = Page::new("https://example.test/");
    load_ends(&mut page, "https://example.test/b", 20.0);
    load_ends(&mut page, "https://example.test/a", 10.0);
    assert_eq!(
        page.eval(
            "performance.mark('m', { startTime: 15 }); performance.mark('n', { startTime: 30 }); \
             var names = () => performance.getEntries().map(e => e.name.split('/').pop()).join(); \
             var e = performance.getEntriesByName('https://example.test/a', 'resource')[0]; \
             var r = [names(), performance.getEntriesByType('resource').map(e => e.name.split('/').pop()).join(), \
             e.entryType, Math.round(e.startTime), Math.round(e.duration), e === performance.getEntriesByType('resource')[0]]; \
             performance.clearMarks('m'); r.push(names()); performance.clearResourceTimings(); r.push(names()); r.join(' ')"
        ),
        "a,m,b,n a,b resource 10 5 true a,b,n n"
    );
}

/// A full buffer: the entries that don't fit wait for the page to be told, in
/// one task, and go in if its listener clears the buffer or makes it larger, or
/// else are dropped; a smaller limit drops nothing that is there. The observers
/// have them all, and are told how many were dropped, once.
#[test]
fn a_full_resource_buffer() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "var log = []; \
         var names = () => performance.getEntriesByType('resource').map(e => e.name.split('/').pop()).join(''); \
         var seen = ''; \
         new PerformanceObserver((list, o, { droppedEntriesCount }) => { \
           seen += list.getEntries().map(e => e.name.split('/').pop()).join('') + '-' + droppedEntriesCount + ' '; \
         }).observe({ type: 'resource' }); \
         performance.onresourcetimingbufferfull = e => { log.push('full ' + names() + ' ' + e.target.constructor.name + e.bubbles); then?.(); }; \
         var then = null; performance.setResourceTimingBufferSize(2); 0",
    );
    let load = |page: &mut Page, names: &str| {
        for name in names.chars() {
            load_ends(page, &format!("https://example.test/{name}"), 1.0);
        }
    };
    let run = |page: &mut Page| while page.engine.run_due_tasks() {};
    // Exactly full: nothing to tell of.
    load(&mut page, "ab");
    run(&mut page);
    assert_eq!(
        page.eval("log.join() + '|' + names() + '|' + seen"),
        "|ab|ab-0 "
    );
    // Two wait, and there is no room for them.
    load(&mut page, "cd");
    assert_eq!(page.eval("log.join() + '|' + names()"), "|ab");
    run(&mut page);
    assert_eq!(
        page.eval("log.join() + '|' + names() + '|' + seen"),
        "full ab Performancefalse|ab|ab-0 cd-undefined "
    );
    // Room for one: told again of the other.
    page.eval(
        "log = []; then = () => { performance.setResourceTimingBufferSize(3); }; seen = ''; 0",
    );
    load(&mut page, "ef");
    run(&mut page);
    assert_eq!(
        page.eval("log.join() + '|' + names()"),
        "full ab Performancefalse,full abe Performancefalse|abe"
    );
    // Cleared: they are all that is there.
    page.eval("log = []; then = () => performance.clearResourceTimings(); 0");
    load(&mut page, "gh");
    run(&mut page);
    assert_eq!(
        page.eval("log.join() + '|' + names()"),
        "full abe Performancefalse|gh"
    );
    // Cleared before the task: the page isn't told, and one that came after
    // the one that waits goes in after it.
    page.eval("log = []; then = null; 0");
    load(&mut page, "ij");
    page.eval("performance.clearResourceTimings(); 0");
    load(&mut page, "k");
    run(&mut page);
    assert_eq!(page.eval("log.join() + '|' + names()"), "|jk");
    // A smaller limit leaves what is there.
    page.eval("performance.setResourceTimingBufferSize(1); 0");
    run(&mut page);
    assert_eq!(page.eval("log.join() + '|' + names()"), "|jk");
    // An observer made now is told how many never went in: `c`, `d`, `f`, and
    // those that had to wait, as Chrome counts them; one of marks, none.
    page.eval(
        "seen = ''; \
         for (const type of ['resource', 'mark']) new PerformanceObserver((list, o, { droppedEntriesCount }) => { \
           seen += type + droppedEntriesCount + ' '; }).observe({ type, buffered: true }); \
         performance.mark('m'); 0",
    );
    run(&mut page);
    assert_eq!(page.eval("seen"), "resource8 mark0 ");
}

/// `serverTiming`: a new array each time, of the same objects, on a `resource`
/// entry (a navigation entry's is with its other members, above), and not the
/// document's of one whose server said nothing.
#[test]
fn what_a_server_measured() {
    let mut page = Page::new("https://example.test/");
    let top = page.engine.top_frame();
    let navigation = NavigationTiming {
        resource: dom::ResourceTiming {
            server_timing: site::server_timing::parse("render;dur=3"),
            ..dom::ResourceTiming::default()
        },
        ..NavigationTiming::default()
    };
    page.engine.set_navigation_timing(top, navigation);
    let timing = r#"db;dur=2.5;desc="the query", App"#;
    load_ends_with(&mut page, "https://example.test/a", 1.0, timing);
    load_ends(&mut page, "https://example.test/b", 2.0);
    assert_eq!(
        page.eval(
            "var [a, b] = performance.getEntriesByType('resource'); var t = a.serverTiming; \
             [t.map(m => [m.name, m.duration, m.description].join('/')).join(), t[0] instanceof PerformanceServerTiming, \
              a.serverTiming !== t && a.serverTiming[1] === t[1] && t[0] !== t[1], Object.isFrozen(t), JSON.stringify(t), \
              b.serverTiming.length].join(' ')"
        ),
        r#"db/2.5/the query,App/0/ true true true [{"name":"db","duration":2.5,"description":"the query"},{"name":"App","duration":0,"description":""}] 0"#
    );
    assert_eq!(
        page.eval("try { new PerformanceServerTiming() } catch (e) { e.name }"),
        "TypeError"
    );
}

/// Every entry of a document has its number, which another document's differ
/// from; a constructed one has its realm's. A worker's is 0.
#[test]
fn the_navigation_an_entry_is_of() {
    let mut page = Page::new("https://example.test/");
    load_ends(&mut page, "https://example.test/a", 1.0);
    assert_eq!(
        page.eval(
            "performance.mark('m'); performance.measure('n'); \
             var ids = new Set([...performance.getEntries(), new PerformanceMark('o')].map(e => e.navigationId)); \
             var [id] = ids; [ids.size, id >= 100 && id <= 10000, performance.getEntries().length].join()"
        ),
        "1,true,3"
    );
    // Any two may be the same by chance, not four.
    let others: std::collections::HashSet<_> = (0..4)
        .map(|_| Page::new("https://example.test/").eval("performance.mark('m').navigationId"))
        .collect();
    assert!(others.len() > 1, "{others:?}");
}

/// `toJSON()`: each has its members in Chrome 159's order, of an entry all of
/// its own type's whichever interface's it is called as, though the page has
/// put others in front of its getters; what is an object stays that.
#[test]
fn as_json() {
    let mut page = Page::new("https://example.test/");
    let top = page.engine.top_frame();
    let timing = NavigationTiming {
        resource: dom::ResourceTiming {
            initiator: dom::ResourceInitiator::Navigation,
            fetch_start: Some(1.0),
            server_timing: site::server_timing::parse("render;dur=3"),
            ..dom::ResourceTiming::default()
        },
        confidence_high: true,
        ..NavigationTiming::default()
    };
    page.engine.set_navigation_timing(top, timing);
    load_ends_with(&mut page, "https://example.test/a", 1.0, "db");
    page.eval(
        "var mark = performance.mark('m', { detail: 1 }), measure = performance.measure('n'), \
             [navigation] = performance.getEntriesByType('navigation'), [resource] = performance.getEntriesByType('resource'); \
         var keys = o => Object.keys(o).join(); \
         var same = o => Object.entries(o.toJSON()).every(([k, v]) => v === o[k] || k === 'serverTiming' || k === 'confidence'); 0",
    );
    let entry = "name,entryType,startTime,duration,navigationId";
    let network = "initiatorType,deliveryType,nextHopProtocol,renderBlockingStatus,contentType,\
         contentEncoding,workerStart,workerRouterEvaluationStart,workerCacheLookupStart,\
         workerMatchedRouterSource,workerFinalRouterSource,workerMatchedSourceType,\
         workerFinalSourceType,redirectStart,redirectEnd,fetchStart,domainLookupStart,\
         domainLookupEnd,connectStart,secureConnectionStart,connectEnd,requestStart,responseStart,\
         firstInterimResponseStart,finalResponseHeadersStart,responseEnd,transferSize,\
         encodedBodySize,decodedBodySize,responseStatus,serverTiming";
    let document = "unloadEventStart,unloadEventEnd,domInteractive,domContentLoadedEventStart,\
         domContentLoadedEventEnd,domComplete,loadEventStart,loadEventEnd,type,redirectCount,\
         activationStart,criticalCHRestart,notRestoredReasons,confidence";
    let legacy = "connectStart,secureConnectionStart,unloadEventEnd,domainLookupStart,\
         domainLookupEnd,responseStart,connectEnd,responseEnd,requestStart,domLoading,\
         redirectStart,loadEventEnd,domComplete,navigationStart,loadEventStart,\
         domContentLoadedEventEnd,unloadEventStart,redirectEnd,domInteractive,fetchStart,\
         domContentLoadedEventStart";
    for (object, members) in [
        ("mark", entry.to_owned()),
        ("measure", entry.to_owned()),
        ("resource", [entry, network].join(",")),
        ("navigation", [entry, network, document].join(",")),
        ("performance", "timeOrigin,timing,navigation".to_owned()),
        ("performance.timing", legacy.to_owned()),
        ("performance.navigation", "type,redirectCount".to_owned()),
        (
            "navigation.confidence",
            "randomizedTriggerRate,value".to_owned(),
        ),
        (
            "resource.serverTiming[0]",
            "name,duration,description".to_owned(),
        ),
    ] {
        assert_eq!(
            page.eval(&format!("keys({object}.toJSON())")),
            members,
            "{object}"
        );
        assert_eq!(page.eval(&format!("same({object})")), "true", "{object}");
        assert_eq!(
            page.eval(&format!(
                "{object}.toJSON() !== {object}.toJSON() && {object}.toJSON().constructor === Object"
            )),
            "true",
            "{object}"
        );
    }
    assert_eq!(
        page.eval(
            "var j = resource.toJSON(), n = navigation.toJSON(); \
             [j.serverTiming[0] === resource.serverTiming[0], Object.isFrozen(j.serverTiming), \
              n.confidence instanceof PerformanceTimingConfidence, n.serverTiming[0].name, n.confidence.value, \
              keys(PerformanceEntry.prototype.toJSON.call(navigation)) === keys(n)].join()"
        ),
        "true,true,true,render,high,true"
    );
    assert_eq!(
        page.eval(
            "Object.defineProperty(mark, 'name', { value: 'x' }); \
             var wrong = f => { try { f(); } catch (e) { return e.name; } }; \
             [mark.name, mark.toJSON().name, JSON.parse(JSON.stringify(performance)).navigation.type, \
              wrong(() => performance.toJSON.call(mark)), wrong(() => PerformanceMark.prototype.toJSON.call({}))].join()"
        ),
        "x,m,0,TypeError,TypeError"
    );
}
