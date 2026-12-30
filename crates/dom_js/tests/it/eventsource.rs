//! WHATWG HTML Server-Sent Events (`EventSource`) integration tests over
//! `dom`, `dom_api`, and `dom_js` using a mock host transport.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dom::EventSourceCommand;
use dom_api::{ClassicScript, EngineSettings, ScriptEngine, WorkerEngine};
use dom_js::V8WorkerEngine;
use protocol::network::{MAX_LAST_EVENT_ID_BYTES, NetError, NetErrorCode, ResponseHead};

fn new_window(url: &str, secure: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            url,
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            secure,
            true,
            None,
        )
        .expect("window");
    eval(&mut engine, "var log = [];");
    engine
}

fn eval(engine: &mut crate::TestEngine, source: &str) {
    engine.run_classic_script(
        engine.top_frame(),
        &ClassicScript {
            source,
            url: "https://example.test/dir/page.html",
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

fn read_log(engine: &mut crate::TestEngine) -> String {
    eval(engine, "testRunner.reportHarnessResults(log.join(' | '));");
    engine
        .take_harness_results()
        .unwrap_or_else(|| "<no harness result>".to_owned())
}

struct EventSourceRecorder(Rc<RefCell<Vec<EventSourceCommand>>>);

impl dom::DomSink for EventSourceRecorder {
    fn submit_event_source(&self, command: EventSourceCommand) {
        self.0.borrow_mut().push(command);
    }
}

fn attach_recorder(engine: &mut crate::TestEngine) -> Rc<RefCell<Vec<EventSourceCommand>>> {
    let commands = Rc::new(RefCell::new(Vec::new()));
    engine
        .dom_mut()
        .set_sink(Box::new(EventSourceRecorder(Rc::clone(&commands))));
    commands
}

fn sse_head(url: &str, status: u16, content_type: Option<&str>) -> ResponseHead {
    let mut headers = Vec::new();
    if let Some(ct) = content_type {
        headers.push(("content-type".to_owned(), ct.to_owned()));
    }
    ResponseHead {
        url: url.to_owned(),
        status,
        status_text: String::new(),
        redirected: false,
        tainting: protocol::network::ResponseTainting::Basic,
        mime_type: String::new(),
        charset: None,
        headers,
        timing: None,
        remote_address: None,
        protocol: "http/1.1".to_owned(),
        encoded_headers_length: 0,
        cache_state: protocol::network::CacheState::NotCached,
        fresh_until: None,
        timing_allow_passed: false,
        effective_referrer: None,
        permanent_redirect_url: None,
        activate_storage_access_load: false,
    }
}

#[test]
fn surface_exposure_url_resolution_credentials_and_non_serializable() {
    for (url, secure) in [
        ("http://example.test/dir/index.html", false),
        ("https://example.test/dir/index.html", true),
    ] {
        let mut engine = new_window(url, secure);
        let commands = attach_recorder(&mut engine);
        eval(
            &mut engine,
            r#"
            log.push([
                typeof EventSource,
                EventSource.CONNECTING,
                EventSource.OPEN,
                EventSource.CLOSED,
                EventSource.prototype.CONNECTING,
                EventSource.prototype.OPEN,
                EventSource.prototype.CLOSED,
            ].join(','));
            try {
                new EventSource('http://this is invalid/');
                log.push('no-throw');
            } catch (e) {
                log.push(e.name);
            }
            const a = new EventSource('feed#frag');
            const b = new EventSource('', { withCredentials: true });
            log.push([a.url, a.withCredentials, a.readyState, b.url, b.withCredentials].join(','));
            try {
                structuredClone(a);
                log.push('cloned');
            } catch (e) {
                log.push(e.name);
            }
            a.close();
            a.close();
            log.push('after-close:' + a.readyState);
            "#,
        );
        let scheme = if secure { "https" } else { "http" };
        assert_eq!(
            read_log(&mut engine),
            format!(
                "function,0,1,2,0,1,2 | SyntaxError | {scheme}://example.test/dir/feed#frag,false,0,{scheme}://example.test/dir/index.html,true | DataCloneError | after-close:2"
            )
        );
        let recorded = commands.borrow();
        assert_eq!(recorded.len(), 3);
        assert!(matches!(
            &recorded[0],
            EventSourceCommand::Connect {
                with_credentials: false,
                last_event_id,
                ..
            } if last_event_id.is_empty()
        ));
        assert!(matches!(
            &recorded[1],
            EventSourceCommand::Connect {
                with_credentials: true,
                ..
            }
        ));
        assert!(matches!(&recorded[2], EventSourceCommand::Cancel { .. }));
    }
}

#[test]
fn cross_realm_url_resolution_and_message_event_realm() {
    let mut engine = new_window("https://example.test/outer/page.html", true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        document
            .appendChild(document.createElement('html'))
            .appendChild(document.createElement('body'));
        const iframe = document.createElement('iframe');
        document.body.appendChild(iframe);
        "#,
    );
    let top = engine.top_frame();
    let child_frame = engine
        .dom_mut()
        .read(|cx| dom_api::frame_tree::local_children(cx, top)[0]);
    engine
        .create_window(
            child_frame,
            "https://example.test/inner/sub/frame.html",
            Instant::now(),
        )
        .expect("child window");
    eval(
        &mut engine,
        r#"
        const es = new frames[0].EventSource('events.sse');
        log.push('url:' + es.url);
        es.onmessage = (e) => {
            log.push([
                e.data,
                e.constructor === frames[0].MessageEvent,
                e.constructor === window.MessageEvent,
                e.origin,
            ].join(','));
        };
        "#,
    );
    let conn_id = match commands.borrow().as_slice() {
        [
            EventSourceCommand::Connect {
                connection_id, url, ..
            },
        ] => {
            assert_eq!(url, "https://example.test/inner/sub/events.sse");
            *connection_id
        }
        other => panic!("expected Connect, got {other:?}"),
    };
    engine.dom_mut().mutate(|cx| {
        assert!(dom_api::event_source_response_head(
            cx,
            conn_id,
            sse_head(
                "https://example.test/inner/sub/events.sse",
                200,
                Some("text/event-stream"),
            ),
        ));
        assert!(dom_api::event_source_chunk(cx, conn_id, b"data: hi\n\n"));
    });
    engine.run_all_due_tasks();
    assert_eq!(
        read_log(&mut engine),
        "url:https://example.test/inner/sub/events.sse | hi,true,false,https://example.test"
    );
}

#[test]
fn streaming_events_redirect_url_reconnect_and_last_event_id() {
    let mut engine = new_window("https://example.test/index.html", true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        const es = new EventSource('/initial');
        es.onopen = (e) => {
            log.push(['open', es.readyState, es.url, e.bubbles, e.cancelable, e.isTrusted].join(','));
        };
        es.onmessage = (e) => {
            log.push(['msg', e.data, e.lastEventId, e.origin].join(','));
        };
        es.addEventListener('ping', (e) => {
            log.push(['ping', e.data, e.lastEventId].join(','));
        });
        es.onerror = () => {
            log.push('err:' + es.readyState);
        };
        "#,
    );
    let conn1 = match commands.borrow().as_slice() {
        [
            EventSourceCommand::Connect {
                connection_id, url, ..
            },
        ] => {
            assert_eq!(url, "https://example.test/initial");
            *connection_id
        }
        other => panic!("expected first Connect, got {other:?}"),
    };

    // Permanent 301 redirect to another origin: `es.url` stays `/initial`,
    // `MessageEvent.origin` is the final origin, and reconnect hits the 301 URL.
    let mut head1 = sse_head(
        "https://other.test/final-stream",
        200,
        Some("text/event-stream; charset=windows-1252"),
    );
    head1.permanent_redirect_url = Some("https://other.test/perm-stream".to_owned());
    engine.dom_mut().mutate(|cx| {
        assert!(dom_api::event_source_response_head(cx, conn1, head1));
        assert!(dom_api::event_source_chunk(
            cx,
            conn1,
            "retry: 10\nid: …\ndata: first\n\nevent: ping\ndata: pong\n\nid: uncommitted\ndata: cut".as_bytes(),
        ));
        dom_api::event_source_complete(cx, conn1, None);
    });
    engine.run_all_due_tasks();
    assert_eq!(
        read_log(&mut engine),
        "open,1,https://example.test/initial,false,false,true | msg,first,…,https://other.test | ping,pong,… | err:0"
    );

    // Wait past `retry: 10` ms and fire the due reconnect timer.
    std::thread::sleep(Duration::from_millis(25));
    engine.run_all_due_tasks();
    let recorded = commands.borrow();
    assert_eq!(recorded.len(), 2);
    match &recorded[1] {
        EventSourceCommand::Connect {
            connection_id,
            url,
            last_event_id,
            ..
        } => {
            assert_ne!(*connection_id, conn1);
            assert_eq!(url, "https://other.test/perm-stream");
            assert_eq!(last_event_id, "…");
        }
        other => panic!("expected reconnect Connect, got {other:?}"),
    }
}

#[test]
fn fatal_errors_close_in_listener_window_stop_and_id_limit() {
    let mut engine = new_window("https://example.test/index.html", true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        const badStatus = new EventSource('/status-500');
        badStatus.onerror = () => log.push('badStatus:' + badStatus.readyState);

        const badMime = new EventSource('/bad-mime');
        badMime.onerror = () => log.push('badMime:' + badMime.readyState);

        const corsFail = new EventSource('/cors-fail');
        corsFail.onerror = () => log.push('corsFail:' + corsFail.readyState);

        const closeInErr = new EventSource('/close-in-err');
        closeInErr.onerror = () => {
            log.push('closeInErr:' + closeInErr.readyState);
            closeInErr.close();
        };

        const oversizedId = new EventSource('/big-id');
        oversizedId.onerror = () => log.push('bigId:' + oversizedId.readyState);

        const stopped = new EventSource('/stopped');
        stopped.onerror = () => log.push('stopped:' + stopped.readyState);
        "#,
    );
    let ids: Vec<u64> = commands
        .borrow()
        .iter()
        .filter_map(|c| match c {
            EventSourceCommand::Connect { connection_id, .. } => Some(*connection_id),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 6);

    engine.dom_mut().mutate(|cx| {
        assert!(!dom_api::event_source_response_head(
            cx,
            ids[0],
            sse_head(
                "https://example.test/status-500",
                500,
                Some("text/event-stream")
            ),
        ));
        assert!(!dom_api::event_source_response_head(
            cx,
            ids[1],
            sse_head("https://example.test/bad-mime", 200, Some("text/plain")),
        ));
        dom_api::event_source_complete(cx, ids[2], Some(NetError::cors_blocked("cors blocked")));
        // Transient pre-open error -> CONNECTING + error; listener calls close() so no timer fires.
        dom_api::event_source_complete(
            cx,
            ids[3],
            Some(NetError::new(NetErrorCode::ConnectionRefused, "refused")),
        );
        // Oversized `id:` (> 64 KiB) fails locally to CLOSED + error + Cancel.
        assert!(dom_api::event_source_response_head(
            cx,
            ids[4],
            sse_head(
                "https://example.test/big-id",
                200,
                Some("text/event-stream")
            ),
        ));
        let mut huge_id = Vec::with_capacity(MAX_LAST_EVENT_ID_BYTES + 16);
        huge_id.extend_from_slice(b"id: ");
        huge_id.resize(huge_id.len() + MAX_LAST_EVENT_ID_BYTES + 1, b'a');
        huge_id.push(b'\n');
        assert!(!dom_api::event_source_chunk(cx, ids[4], &huge_id));
    });
    // Drain the queued failures and reconnect (whose `onerror` calls `close()`)
    // before invoking `window.stop()` on the remaining open `stopped` source.
    engine.run_all_due_tasks();
    eval(&mut engine, "window.stop();");
    engine.run_all_due_tasks();

    assert_eq!(
        read_log(&mut engine),
        "badStatus:2 | badMime:2 | corsFail:2 | closeInErr:0 | bigId:2 | stopped:2"
    );
    // All 6 EventSources are now CLOSED and unrooted.
    let top = engine.top_frame();
    let active = engine.dom_mut().read(|cx| {
        let doc = dom_api::frame_tree::document(cx, top).unwrap();
        let win = cx.window_of(doc).unwrap();
        cx.active_event_sources_for_testing(cx.window_context(win))
    });
    assert_eq!(active, 0);
}

#[test]
fn gc_rooting_survives_collection_and_navigation_aborts_active_sources() {
    let mut engine = new_window("https://example.test/index.html", true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        (() => {
            const orphan = new EventSource('/orphan');
            orphan.onmessage = (e) => {
                log.push('orphan:' + e.data);
                orphan.close();
            };
            const kept = new EventSource('/kept');
            kept.onerror = () => log.push('should-not-fire-on-nav');
        })();
        "#,
    );
    eval(&mut engine, "gc();");
    let ids: Vec<u64> = commands
        .borrow()
        .iter()
        .filter_map(|c| match c {
            EventSourceCommand::Connect { connection_id, .. } => Some(*connection_id),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);

    engine.dom_mut().mutate(|cx| {
        assert!(dom_api::event_source_response_head(
            cx,
            ids[0],
            sse_head(
                "https://example.test/orphan",
                200,
                Some("text/event-stream")
            ),
        ));
        assert!(dom_api::event_source_chunk(cx, ids[0], b"data: alive\n\n"));
    });
    engine.run_all_due_tasks();
    assert_eq!(read_log(&mut engine), "orphan:alive");

    // Replacing top-level document silently aborts `kept` and emits Cancel.
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/next.html", Instant::now())
        .expect("next window");
    let cancels: Vec<u64> = commands
        .borrow()
        .iter()
        .filter_map(|c| match c {
            EventSourceCommand::Cancel { connection_id } => Some(*connection_id),
            _ => None,
        })
        .collect();
    assert_eq!(cancels, vec![ids[0], ids[1]]);
}

#[test]
fn exposed_and_functional_in_dedicated_and_shared_workers_even_when_insecure() {
    struct NoopWorkerHost;
    impl dom_api::WorkerGlobalHost for NoopWorkerHost {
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
            0
        }
    }

    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
        let tokens = dom::TaskTokens::default();
        let commands = Rc::new(RefCell::new(Vec::<EventSourceCommand>::new()));
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                dom_sink: Some(Box::new(EventSourceRecorder(Rc::clone(&commands)))),
                ..Default::default()
            },
            ..Default::default()
        });
        let url = url::Url::parse("http://worker.test/w.js").unwrap();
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
                is_secure_context: false,
                prohibits_mixed_security_contexts: false,
                insecure_requests_policy:
                    site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                referrer_policy: dom::ReferrerPolicy::Default,
                content_security_policies: std::sync::Arc::default(),
            },
            Box::new(NoopWorkerHost),
        );
        engine.run_classic_script(&ClassicScript {
            source: r#"
                const out = [typeof EventSource, EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED];
                const es = new EventSource('/sse', { withCredentials: true });
                es.onopen = () => out.push('open:' + es.url + ':' + es.withCredentials);
                es.onmessage = (e) => {
                    out.push('msg:' + e.origin + ':' + e.lastEventId + ':' + e.data);
                    testRunner.reportHarnessResults(out.join('|'));
                };
            "#,
            url: url.as_str(),
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });
        let conn_id = match commands.borrow_mut().remove(0) {
            EventSourceCommand::Connect {
                connection_id,
                document: None,
                loader: None,
                url,
                with_credentials: true,
                ..
            } => {
                assert_eq!(url, "http://worker.test/sse");
                connection_id
            }
            other => panic!("expected worker Connect, got {other:?}"),
        };
        assert!(engine.event_source_response_head(
            conn_id,
            sse_head("http://worker.test/sse", 200, Some("text/event-stream")),
        ));
        assert!(engine.event_source_chunk(conn_id, b"id: 42\ndata: from-worker\n\n"));
        for number in tokens.take_due() {
            engine.run_dom_task(number);
        }
        assert_eq!(
            engine.take_harness_results().as_deref(),
            Some(
                "function|0|1|2|open:http://worker.test/sse:true|msg:http://worker.test:42:from-worker"
            ),
            "kind={kind:?}"
        );
        commands.borrow_mut().clear();
        engine.teardown();
        assert_eq!(
            *commands.borrow(),
            vec![EventSourceCommand::Cancel {
                connection_id: conn_id
            }]
        );
    }
}
