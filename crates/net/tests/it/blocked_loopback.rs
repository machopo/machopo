//! Loopback port blocking (`BlockedLoopbackPorts`): prevents web-originated
//! HTTP(S) requests, redirects, cached responses, DNS-rebinding mappings, and
//! WebSocket handshakes from reaching local browser control servers.

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams, WebSocketOpenParams};
use protocol::network::{
    LoadResult, NetErrorCode, RequestDestination, ResourceRequest, TrustedParams,
};
use protocol::websocket::WebSocketClientEvent;
use url::{Origin, Url};

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

fn fetch(network: &NetworkContext, url: &str) -> LoadResult {
    let (tx, rx) = unbounded();
    let request = ResourceRequest::try_new(url, RequestDestination::Document).unwrap();
    crate::whole::fetch(network, request, move |result| {
        let _ = tx.send(result);
    });
    rx.recv_timeout(Duration::from_secs(15))
        .expect("network service answers")
}

fn port_of(server: &TestServer) -> u16 {
    Url::parse(&server.url("/")).unwrap().port().unwrap()
}

#[test]
fn blocks_literal_loopback_localhost_redirects_dns_rebinding_and_cache() {
    let blocked_server = server(&[(
        "/json",
        Route::ok("application/json", "[]").with_header("Cache-Control", "max-age=3600"),
    )]);
    let blocked_port = port_of(&blocked_server);

    let allowed_server = server(&[
        ("/ok", Route::ok("text/plain", "allowed")),
        (
            "/redirect-ip",
            Route::new(302, "").with_header("Location", &blocked_server.url("/json")),
        ),
        (
            "/redirect-localhost",
            Route::new(302, "")
                .with_header("Location", &format!("http://localhost:{blocked_port}/json")),
        ),
        (
            "/redirect-rebind",
            Route::new(302, "").with_header(
                "Location",
                &format!("http://rebind.test:{blocked_port}/json"),
            ),
        ),
    ]);

    let rules = HostMappingRules::parse(&format!(
        "MAP rebind.test 127.0.0.1, MAP rebind6.test ::ffff:127.0.0.1, MAP rebind0.test 0.0.0.0, \
         MAP to-port.test 127.0.0.1:{blocked_port}, MAP from-port.test 127.0.0.1:1",
    ))
    .unwrap();
    let params = NetworkContextParams {
        host_resolver_rules: rules,
        blocked_loopback_ports: vec![blocked_port],
        ..Default::default()
    };
    let network = NetworkContext::start(params).unwrap();

    // Direct literal IPs, IPv4-mapped IPv6, unspecified, localhost, and DNS rebinding all fail with BlockedByClient.
    for url in [
        format!("http://127.0.0.1:{blocked_port}/json"),
        format!("http://[::1]:{blocked_port}/json"),
        format!("http://[::ffff:127.0.0.1]:{blocked_port}/json"),
        format!("http://0.0.0.0:{blocked_port}/json"),
        format!("http://localhost:{blocked_port}/json"),
        format!("http://sub.localhost:{blocked_port}/json"),
        format!("http://rebind.test:{blocked_port}/json"),
        format!("http://rebind6.test:{blocked_port}/json"),
        format!("http://rebind0.test:{blocked_port}/json"),
        // The rule's port, and the URL's over the rule's.
        "http://to-port.test/json".to_owned(),
        format!("http://from-port.test:{blocked_port}/json"),
        allowed_server.url("/redirect-ip"),
        allowed_server.url("/redirect-localhost"),
        allowed_server.url("/redirect-rebind"),
    ] {
        let err = fetch(&network, &url).expect_err(&format!("{url} must be blocked"));
        assert_eq!(
            err.code,
            NetErrorCode::BlockedByClient,
            "{url}: unexpected error {err:?}"
        );
    }
    assert!(
        blocked_server.requests().is_empty(),
        "blocked server must receive zero HTTP requests: {:?}",
        blocked_server.requests()
    );

    // A different (unblocked) loopback port still works normally.
    let ok = fetch(&network, &allowed_server.url("/ok")).expect("unblocked port allowed");
    assert_eq!(ok.head.status, 200);
    assert_eq!(ok.body, b"allowed");

    // Dynamic blocking via `block_loopback_port` also prevents serving previously
    // cached entries on that port.
    let dynamic_server = server(&[(
        "/cached",
        Route::ok("text/plain", "secret").with_header("Cache-Control", "max-age=3600"),
    )]);
    let dynamic_port = port_of(&dynamic_server);
    let first = fetch(&network, &dynamic_server.url("/cached")).expect("cached before block");
    assert_eq!(first.body, b"secret");
    network.block_loopback_port(dynamic_port);
    let after_block = fetch(&network, &dynamic_server.url("/cached"))
        .expect_err("dynamically blocked port must not be served from cache");
    assert_eq!(after_block.code, NetErrorCode::BlockedByClient);
}

#[test]
fn blocks_websocket_connections_to_blocked_loopback_ports() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let blocked_port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();

    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_flag = Arc::clone(&accepted);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let accept_thread = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            if listener.accept().is_ok() {
                accepted_flag.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let rules = HostMappingRules::parse(&format!(
        "MAP ws-rebind.test 127.0.0.1, MAP ws-to-port.test 127.0.0.1:{blocked_port}"
    ))
    .unwrap();
    let network = NetworkContext::start(NetworkContextParams {
        host_resolver_rules: rules,
        blocked_loopback_ports: vec![blocked_port],
        ..Default::default()
    })
    .unwrap();

    for (idx, url_str) in [
        format!("ws://127.0.0.1:{blocked_port}/devtools/browser"),
        format!("ws://localhost:{blocked_port}/devtools/browser"),
        format!("ws://ws-rebind.test:{blocked_port}/devtools/browser"),
        "ws://ws-to-port.test/devtools/browser".to_owned(),
    ]
    .into_iter()
    .enumerate()
    {
        let (tx, rx) = unbounded();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: (idx as u64) + 1,
                url: Url::parse(&url_str).unwrap(),
                protocols: Vec::new(),
                origin: Origin::Tuple("http".into(), url::Host::Domain("evil.test".into()), 80),
                top_frame_origin: None,
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev: WebSocketClientEvent| {
                let _ = tx.send(ev);
            }),
        );
        let ev = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("websocket closes with error");
        assert!(
            matches!(
                ev,
                WebSocketClientEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            ),
            "{url_str}: expected abnormal close 1006, got {ev:?}"
        );
    }

    stop.store(true, Ordering::Relaxed);
    let _ = accept_thread.join();
    assert!(
        !accepted.load(Ordering::SeqCst),
        "blocked WebSocket must never reach TCP accept on the local control server"
    );
}
