//! WHATWG WebSockets API (`WebSocket` and `CloseEvent`) integration tests over
//! `dom`, `dom_api`, and `dom_js` using a mock host transport.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use dom::{WebSocketCommand, WebSocketEvent, WebSocketSendPayload};
use dom_api::{ClassicScript, EngineSettings, ScriptEngine, WorkerEngine};
use dom_js::V8WorkerEngine;

fn new_window(url: &str, secure: bool, cross_origin_isolated: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            url,
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            cross_origin_isolated,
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

struct WebSocketRecorder(Rc<RefCell<Vec<WebSocketCommand>>>);

impl dom::DomSink for WebSocketRecorder {
    fn submit_websocket(&self, command: WebSocketCommand) {
        self.0.borrow_mut().push(command);
    }
}

fn attach_recorder(engine: &mut crate::TestEngine) -> Rc<RefCell<Vec<WebSocketCommand>>> {
    let commands = Rc::new(RefCell::new(Vec::new()));
    engine
        .dom_mut()
        .set_sink(Box::new(WebSocketRecorder(Rc::clone(&commands))));
    commands
}

#[test]
fn surface_exposure_close_event_and_non_serializable() {
    for (url, secure) in [
        ("http://example.test/index.html", false),
        ("https://example.test/index.html", true),
    ] {
        let mut engine = new_window(url, secure, false);
        let dom_sink = engine.dom_mut().install_recording_sink();
        eval(
            &mut engine,
            r#"
            log.push([
                typeof WebSocket,
                typeof CloseEvent,
                WebSocket.CONNECTING,
                WebSocket.OPEN,
                WebSocket.CLOSING,
                WebSocket.CLOSED,
                WebSocket.prototype.CONNECTING,
                WebSocket.prototype.OPEN,
                WebSocket.prototype.CLOSING,
                WebSocket.prototype.CLOSED,
            ].join(','));
            const def = new CloseEvent('close');
            log.push([
                def instanceof Event,
                def instanceof CloseEvent,
                def.type,
                def.bubbles,
                def.cancelable,
                def.composed,
                def.wasClean,
                def.code,
                def.reason,
            ].join(','));
            const custom = new CloseEvent('bye', {
                bubbles: true,
                cancelable: true,
                composed: true,
                wasClean: true,
                code: 65536 + 4001,
                reason: 'hi\uD800!',
            });
            log.push([
                custom.bubbles,
                custom.cancelable,
                custom.composed,
                custom.wasClean,
                custom.code,
                custom.reason === 'hi\uFFFD!',
            ].join(','));
            const ws = new WebSocket('ws://example.test/chat');
            for (const value of [ws, def]) {
                try {
                    structuredClone(value);
                    log.push('cloned');
                } catch (e) {
                    log.push(e.name);
                }
            }
            "#,
        );
        assert_eq!(
            read_log(&mut engine),
            "function,function,0,1,2,3,0,1,2,3 | true,true,close,false,false,false,false,0, | true,true,true,true,4001,true | DataCloneError | DataCloneError"
        );
        let queued = dom_sink.take_websocket_commands();
        assert!(matches!(
            queued.as_slice(),
            [WebSocketCommand::Open { url, protocols, .. }]
                if url == "ws://example.test/chat" && protocols.is_empty()
        ));
    }
}

#[test]
fn constructor_resolves_urls_and_validates_protocols_union() {
    let mut engine = new_window("https://example.test/dir/page.html", true, true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        const rel = new WebSocket('/chat');
        const sub = new WebSocket('sub', 'v1');
        const fromHttp = new WebSocket('http://plain.test:8080/a', ['Chat', 'chat']);
        const fromHttps = new WebSocket('https://tls.test/b', new Set(['alpha', 'beta']));
        const fromNull = new WebSocket('ws://null.test', null);
        let iterGets = 0;
        const singleIter = {
            get [Symbol.iterator]() {
                iterGets++;
                return function* () { yield 'p1'; yield 'p2'; };
            }
        };
        const fromIter = new WebSocket('wss://iter.test/c', singleIter);
        const fromObj = new WebSocket('wss://obj.test/d', { toString() { return 'custom'; } });
        log.push([
            rel.url,
            sub.url,
            fromHttp.url,
            fromHttps.url,
            fromNull.url,
            iterGets,
        ].join(','));
        for (const [u, p] of [
            ['http://[invalid', undefined],
            ['ftp://example.test/ws', undefined],
            ['ws://example.test/ws#frag', undefined],
            ['ws://example.test/ws#', undefined],
            ['ws://example.test/ws', ''],
            ['ws://example.test/ws', 'bad protocol'],
            ['ws://example.test/ws', ['dup', 'dup']],
            ['ws://example.test/ws', 'a'.repeat(70000)],
        ]) {
            try {
                new WebSocket(u, p);
                log.push('ok');
            } catch (e) {
                log.push(e.name);
            }
        }
        try {
            new WebSocket('ws://example.test/ws', { [Symbol.iterator]: 42 });
            log.push('ok');
        } catch (e) {
            log.push(e.name);
        }
        // `fromObj` stays referenced only to confirm URL serialization.
        log.push(fromIter.readyState + ':' + fromObj.extensions + ':' + fromObj.protocol);
        "#,
    );
    assert_eq!(
        read_log(&mut engine),
        "wss://example.test/chat,wss://example.test/dir/sub,ws://plain.test:8080/a,wss://tls.test/b,ws://null.test/,1 | SyntaxError | SyntaxError | SyntaxError | SyntaxError | SyntaxError | SyntaxError | SyntaxError | SyntaxError | TypeError | 0::"
    );
    let recorded: Vec<(String, Vec<String>)> = commands
        .borrow()
        .iter()
        .map(|cmd| match cmd {
            WebSocketCommand::Open { url, protocols, .. } => (url.clone(), protocols.clone()),
            other => panic!("expected Open, got {other:?}"),
        })
        .collect();
    assert_eq!(
        recorded,
        vec![
            ("wss://example.test/chat".to_owned(), vec![]),
            (
                "wss://example.test/dir/sub".to_owned(),
                vec!["v1".to_owned()]
            ),
            (
                "ws://plain.test:8080/a".to_owned(),
                vec!["Chat".to_owned(), "chat".to_owned()]
            ),
            (
                "wss://tls.test/b".to_owned(),
                vec!["alpha".to_owned(), "beta".to_owned()]
            ),
            ("ws://null.test/".to_owned(), vec!["null".to_owned()]),
            (
                "wss://iter.test/c".to_owned(),
                vec!["p1".to_owned(), "p2".to_owned()]
            ),
            ("wss://obj.test/d".to_owned(), vec!["custom".to_owned()]),
        ]
    );
}

#[test]
fn send_buffered_amount_binary_type_quota_and_close_semantics() {
    let mut engine = new_window("https://example.test/dir/page.html", true, true);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        var ws = new WebSocket('wss://echo.test:8443/live', ['chat']);
        log.push('init-bt:' + ws.binaryType);
        ws.binaryType = 'unknown';
        log.push('ignored-bt:' + ws.binaryType);
        try {
            ws.send();
            log.push('no-arg-ok');
        } catch (e) {
            log.push('no-arg:' + e.name);
        }
        try {
            ws.send('early');
            log.push('early-ok');
        } catch (e) {
            log.push('early:' + e.name + ':' + ws.bufferedAmount);
        }
        ws.onopen = () => {
            log.push('open:' + ws.readyState + ':' + ws.protocol);
        };
        ws.onmessage = (ev) => {
            if (typeof ev.data === 'string') {
                log.push('text:' + ev.origin + ':' + ev.isTrusted + ':' + ev.ports.length + ':' + ev.data);
            } else if (ev.data instanceof Blob) {
                log.push('blob:' + ev.data.size + ':' + JSON.stringify(ev.data.type));
                ws.binaryType = 'arraybuffer';
            } else if (ev.data instanceof ArrayBuffer) {
                log.push('ab:' + Array.from(new Uint8Array(ev.data)).join(','));
            }
        };
        ws.onerror = () => log.push('error:' + ws.readyState);
        ws.onclose = (ev) => log.push('close:' + (ev instanceof CloseEvent) + ':' + ev.wasClean + ':' + ev.code + ':' + ev.reason);
        "#,
    );
    let socket_id = match commands.borrow_mut().remove(0) {
        WebSocketCommand::Open { socket_id, .. } => socket_id,
        other => panic!("expected Open, got {other:?}"),
    };

    engine.dom_mut().mutate(|cx| {
        assert!(cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::Opened {
                protocol: "chat".to_owned(),
                extensions: String::new(),
            },
        ));
    });
    engine.run_all_due_tasks();

    eval(
        &mut engine,
        r#"
        ws.send('hi\uD800');
        const backing = new Uint8Array([10, 20, 30, 40, 50]);
        ws.send(backing.buffer);
        ws.send(backing.subarray(1, 4));
        ws.send(new Blob(['xy']));
        ws.send(new URLSearchParams({ a: '1' }));
        ws.send(null);
        ws.send(undefined);
        // 5 ('hi' + U+FFFD) + 5 + 3 + 2 + 3 ('a=1') + 4 ('null') + 9 ('undefined') = 31
        log.push('buf:' + ws.bufferedAmount);
        for (const shared of [new SharedArrayBuffer(4), new Uint8Array(new SharedArrayBuffer(4))]) {
            try {
                ws.send(shared);
                log.push('sab-ok');
            } catch (e) {
                log.push('sab:' + e.name);
            }
        }
        "#,
    );
    let sent: Vec<WebSocketCommand> = commands.borrow_mut().drain(..).collect();
    assert_eq!(sent.len(), 7);
    assert_eq!(
        sent[0],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Text("hi\u{FFFD}".to_owned()),
        }
    );
    assert_eq!(
        sent[1],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Binary(vec![10, 20, 30, 40, 50]),
        }
    );
    assert_eq!(
        sent[2],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Binary(vec![20, 30, 40]),
        }
    );
    assert!(matches!(
        &sent[3],
        WebSocketCommand::Send {
            payload: WebSocketSendPayload::Blob(blob),
            ..
        } if blob.size() == 2
    ));
    assert_eq!(
        sent[4],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Text("a=1".to_owned()),
        }
    );
    assert_eq!(
        sent[5],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Text("null".to_owned()),
        }
    );
    assert_eq!(
        sent[6],
        WebSocketCommand::Send {
            socket_id,
            payload: WebSocketSendPayload::Text("undefined".to_owned()),
        }
    );

    // Queue SendAck plus three messages back to back; quota must not return until tasks run,
    // and switching binaryType inside the first binary handler must affect the second.
    engine.dom_mut().mutate(|cx| {
        cx.queue_websocket_event(socket_id, WebSocketEvent::SendAck { bytes: 11 });
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::TextMessage {
                data: "pong".to_owned(),
                byte_len: 4,
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::BinaryMessage {
                data: vec![1, 2, 3],
                byte_len: 3,
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::BinaryMessage {
                data: vec![4, 5],
                byte_len: 2,
            },
        );
    });
    assert!(
        commands.borrow().is_empty(),
        "quota releases only on task dispatch"
    );
    engine.run_all_due_tasks();
    assert_eq!(
        *commands.borrow(),
        vec![
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 4,
            },
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 3,
            },
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 2,
            },
        ]
    );
    commands.borrow_mut().clear();

    // Closing validates code/reason, transitions to CLOSING, ignores subsequent send traffic
    // (still increasing bufferedAmount), and suppresses late message events while still
    // returning their flow-control quota.
    eval(
        &mut engine,
        r#"
        log.push('buf-after-ack:' + ws.bufferedAmount);
        for (const bad of [0, 999, 1001, 2999, 5000, NaN, -1, Infinity]) {
            try {
                ws.close(bad);
                log.push('bad-code-ok');
            } catch (e) {
                log.push(e.name);
            }
        }
        try {
            ws.close(1000, 'x'.repeat(124));
            log.push('long-ok');
        } catch (e) {
            log.push('long:' + e.name);
        }
        try {
            ws.close(1000, 'x'.repeat(121) + '\uD800');
            log.push('surr-ok');
        } catch (e) {
            log.push('surr:' + e.name);
        }
        ws.close(3001.5, 'r'.repeat(123));
        ws.close(1000, 'second-ignored');
        ws.send('dropped');
        log.push('closing:' + ws.readyState + ':' + ws.bufferedAmount);
        "#,
    );
    assert_eq!(
        *commands.borrow(),
        vec![WebSocketCommand::Close {
            socket_id,
            code: Some(3002),
            reason: "r".repeat(123),
        }]
    );
    commands.borrow_mut().clear();

    engine.dom_mut().mutate(|cx| {
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::TextMessage {
                data: "suppressed".to_owned(),
                byte_len: 10,
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::TextMessage {
                data: String::new(),
                byte_len: 0,
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::BinaryMessage {
                data: Vec::new(),
                byte_len: 0,
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                reason: String::new(),
            },
        );
        cx.queue_websocket_event(
            socket_id,
            WebSocketEvent::Closed {
                failed: false,
                was_clean: true,
                code: 1000,
                reason: "dup".to_owned(),
            },
        );
    });
    engine.run_all_due_tasks();
    assert_eq!(
        *commands.borrow(),
        vec![
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 10,
            },
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 0,
            },
            WebSocketCommand::MessageDelivered {
                socket_id,
                bytes: 0,
            },
        ]
    );
    assert_eq!(
        read_log(&mut engine),
        "init-bt:blob | ignored-bt:blob | no-arg:TypeError | early:InvalidStateError:0 | open:1:chat | buf:31 | sab:TypeError | sab:TypeError | text:wss://echo.test:8443:true:0:pong | blob:3:\"\" | ab:4,5 | buf-after-ack:20 | InvalidAccessError | InvalidAccessError | InvalidAccessError | InvalidAccessError | InvalidAccessError | InvalidAccessError | InvalidAccessError | InvalidAccessError | long:SyntaxError | surr:SyntaxError | closing:2:27 | error:3 | close:true:false:1006:"
    );
}

#[test]
fn close_clamping_omitted_code_racing_open_gc_rooting_and_discard_abort() {
    let mut engine = new_window("https://example.test/page.html", true, false);
    let commands = attach_recorder(&mut engine);
    eval(
        &mut engine,
        r#"
        const a = new WebSocket('wss://example.test/a');
        a.onopen = () => log.push('a-open');
        a.onclose = (e) => log.push('a-close:' + e.code);
        a.close(undefined, 'stripped-without-code');

        const b = new WebSocket('wss://example.test/b');
        b.close(999.6);
        const c = new WebSocket('wss://example.test/c');
        c.close(1000.5);
        const d = new WebSocket('wss://example.test/d');
        d.close(3000.5);

        // Unreferenced active socket must remain alive across forced GC until close fires.
        (() => {
            const orphan = new WebSocket('wss://example.test/orphan');
            orphan.onclose = (e) => log.push('orphan-closed:' + e.code);
        })();
        gc();
        "#,
    );
    let cmds: Vec<WebSocketCommand> = commands.borrow_mut().drain(..).collect();
    let open_ids: Vec<u64> = cmds
        .iter()
        .filter_map(|c| match c {
            WebSocketCommand::Open { socket_id, .. } => Some(*socket_id),
            _ => None,
        })
        .collect();
    assert_eq!(open_ids.len(), 5);
    let close_args: Vec<(Option<u16>, String)> = cmds
        .iter()
        .filter_map(|c| match c {
            WebSocketCommand::Close { code, reason, .. } => Some((*code, reason.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        close_args,
        vec![
            (None, String::new()),
            (Some(1000), String::new()),
            (Some(1000), String::new()),
            (Some(3000), String::new()),
        ]
    );

    // Racing Opened after close() in CONNECTING must be suppressed.
    engine.dom_mut().mutate(|cx| {
        cx.queue_websocket_event(
            open_ids[0],
            WebSocketEvent::Opened {
                protocol: String::new(),
                extensions: String::new(),
            },
        );
        cx.queue_websocket_event(
            open_ids[0],
            WebSocketEvent::Closed {
                failed: false,
                was_clean: false,
                code: 1006,
                reason: String::new(),
            },
        );
        cx.queue_websocket_event(
            open_ids[4],
            WebSocketEvent::Closed {
                failed: false,
                was_clean: true,
                code: 1000,
                reason: String::new(),
            },
        );
    });
    engine.run_all_due_tasks();
    assert_eq!(read_log(&mut engine), "a-close:1006 | orphan-closed:1000");

    // Replacing the top-level document (and discarding documents generally)
    // aborts the remaining 3 sockets (b, c, d).
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/next.html", Instant::now())
        .expect("next window");
    let aborted: Vec<u64> = commands
        .borrow()
        .iter()
        .filter_map(|c| match c {
            WebSocketCommand::Abort { socket_id } => Some(*socket_id),
            _ => None,
        })
        .collect();
    assert_eq!(aborted, vec![open_ids[1], open_ids[2], open_ids[3]]);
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

    let shared_ids = std::sync::Arc::new(base::AtomicSequenceNumber::<u64>::starting_at(1));
    let mut seen_ids = Vec::new();
    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
        let ids = std::sync::Arc::clone(&shared_ids);
        let tokens = dom::TaskTokens::default();
        let commands = Rc::new(RefCell::new(Vec::<WebSocketCommand>::new()));
        engine.bind_hosts(dom_api::WorkerHostBundle {
            common: dom_api::CommonThreadHosts {
                task_waker: Some(tokens.waker()),
                dom_sink: Some(Box::new(WebSocketRecorder(Rc::clone(&commands)))),
                dom_runtime: Some(dom::DomRuntimeConfig {
                    websocket_ids: Some(Box::new(move || ids.get_next())),
                    ..Default::default()
                }),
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
                const out = [typeof WebSocket, typeof CloseEvent];
                const ws = new WebSocket('/sock');
                ws.onopen = () => { out.push('open:' + ws.url); ws.send('ping'); };
                ws.onmessage = (e) => {
                    out.push('msg:' + e.origin + ':' + e.data);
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
        let socket_id = match commands.borrow_mut().remove(0) {
            WebSocketCommand::Open {
                socket_id,
                loader: None,
                url,
                ..
            } => {
                assert_eq!(url, "ws://worker.test/sock");
                socket_id
            }
            other => panic!("expected worker Open, got {other:?}"),
        };
        assert!(!seen_ids.contains(&socket_id));
        seen_ids.push(socket_id);
        assert!(engine.queue_websocket_event(
            socket_id,
            WebSocketEvent::Opened {
                protocol: String::new(),
                extensions: String::new(),
            },
        ));
        assert!(engine.queue_websocket_event(
            socket_id,
            WebSocketEvent::TextMessage {
                data: "pong".to_owned(),
                byte_len: 4,
            },
        ));
        for number in tokens.take_due() {
            engine.run_dom_task(number);
        }
        assert_eq!(
            engine.take_harness_results().as_deref(),
            Some("function|function|open:ws://worker.test/sock|msg:ws://worker.test:pong"),
            "kind={kind:?}"
        );
        commands.borrow_mut().clear();
        engine.teardown();
        assert_eq!(
            *commands.borrow(),
            vec![WebSocketCommand::Abort { socket_id }]
        );
    }
}
