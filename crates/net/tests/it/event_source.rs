//! Network-layer tests for `EventSource` requests: CORS-preflight exemption
//! for UTF-8 `Last-Event-ID`, `Cache-Control: no-cache` bypassing the HTTP
//! cache, permanent vs temporary redirect tracking, bad-port and Mixed Content
//! blocking, CORS error flagging, and non-blocking missing `Content-Type`.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::time::Duration;

use crossbeam_channel::bounded;
use net::test_server::{Route, TestServer};
use net::{AtRedirects, NetworkContext, NetworkContextParams, UrlLoaderClient};
use protocol::network::{
    CompletionStatus, CredentialsMode, EventSourceRequest, LoadFlags, LoadResult, NetErrorCode,
    RedirectInfo, RedirectMode, RequestDestination, RequestMode, ResourceRequest, ResponseHead,
    TrustedParams,
};

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

fn es_request(url: &str, initiator: &str, last_event_id: Option<&str>) -> ResourceRequest {
    let mut req = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
    req.initiator = Some(initiator.to_owned());
    req.mode = RequestMode::Cors;
    req.credentials = CredentialsMode::SameOrigin;
    req.redirect = RedirectMode::Follow;
    req.load_flags = LoadFlags {
        disable_cache: true,
        bypass_cache: true,
        ..LoadFlags::default()
    };
    req.stream_response = true;
    req.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
    req.event_source = Some(EventSourceRequest {
        last_event_id: last_event_id.map(str::to_owned),
    });
    req
}

fn fetch_sync(network: &NetworkContext, req: ResourceRequest) -> LoadResult {
    let (tx, rx) = bounded(1);
    let _handle = crate::whole::fetch(network, req, move |res| {
        let _ = tx.send(res);
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("network fetch completes")
}

#[test]
fn cross_origin_last_event_id_skips_preflight_sends_utf8_and_bypasses_cache() {
    let srv = server(&[(
        "/events",
        Route::ok("text/event-stream", "data: ok\n\n")
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("Cache-Control", "max-age=3600"),
    )]);
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();

    // Cross-origin EventSource with non-ASCII UTF-8 Last-Event-ID must NOT
    // send an OPTIONS preflight, must transmit raw UTF-8 bytes, and must bypass
    // the HTTP cache with `Cache-Control: no-cache`.
    for _ in 0..2 {
        let req = es_request(
            &srv.url("/events"),
            "https://other.example",
            Some("id-…-42"),
        );
        let res = fetch_sync(&network, req).expect("EventSource load succeeds");
        assert_eq!(res.head.status, 200);
        assert!(!res.head.cache_state.is_cached());
    }

    let seen = srv.requests();
    assert_eq!(seen.len(), 2, "both loads hit the server without preflight");
    for req in &seen {
        assert_eq!(req.method, "GET");
        let cc = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
            .map(|(_, v)| v.as_str());
        assert_eq!(cc, Some("no-cache"));
        let last_id = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("last-event-id"))
            .map(|(_, v)| v.as_str())
            .expect("Last-Event-ID header present");
        let raw_bytes: Vec<u8> = last_id.chars().map(|c| c as u8).collect();
        assert_eq!(raw_bytes, "id-…-42".as_bytes());
    }

    // Contrast: ordinary fetch() (no `event_source`) with `Last-Event-ID`
    // MUST still send a CORS preflight (and fail here since server lacks
    // Access-Control-Allow-Headers).
    let mut normal =
        ResourceRequest::try_new(srv.url("/events"), RequestDestination::Empty).unwrap();
    normal.initiator = Some("https://other.example".to_owned());
    normal.mode = RequestMode::Cors;
    normal.headers = vec![("Last-Event-ID".to_owned(), "1".to_owned())];
    let err = fetch_sync(&network, normal).expect_err("normal fetch needs preflight");
    assert_eq!(err.code, NetErrorCode::Failed);
    assert!(err.is_cors_error);
    assert!(
        srv.requests().iter().any(|r| r.method == "OPTIONS"),
        "normal fetch issued CORS preflight"
    );
}

#[test]
fn tracks_leading_permanent_redirects_and_stops_at_temporary_redirects() {
    let srv = server(&[
        ("/p1", Route::redirect(301, "/p2")),
        ("/p2", Route::redirect(308, "/t1")),
        ("/t1", Route::redirect(302, "/p3")),
        ("/p3", Route::redirect(301, "/final")),
        ("/temp-only", Route::redirect(307, "/p3")),
        ("/final", Route::ok("text/event-stream", "data: done\n\n")),
    ]);
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let origin = srv.url("/");
    let origin = origin.trim_end_matches('/');

    // 301 -> 308 -> 302 -> 301: permanent target stops at /t1 (after 308).
    let res = fetch_sync(&network, es_request(&srv.url("/p1"), origin, None)).unwrap();
    assert_eq!(res.head.url, srv.url("/final"));
    assert_eq!(
        res.head.permanent_redirect_url.as_deref(),
        Some(srv.url("/t1").as_str())
    );

    // 307 -> 301: leading temporary redirect prevents updating permanent URL.
    let res = fetch_sync(&network, es_request(&srv.url("/temp-only"), origin, None)).unwrap();
    assert_eq!(res.head.url, srv.url("/final"));
    assert_eq!(res.head.permanent_redirect_url, None);
}

#[test]
fn blocks_bad_ports_mixed_content_and_marks_cors_errors() {
    let srv = server(&[
        ("/no-cors", Route::ok("text/event-stream", "data: x\n\n")),
        (
            "/to-insecure",
            Route::redirect(302, "http://remote.example:8080/events")
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();

    // Bad port (22) blocked with UnsafePort.
    let bad_port = es_request("http://127.0.0.1:22/events", "http://127.0.0.1", None);
    let err = fetch_sync(&network, bad_port).unwrap_err();
    assert_eq!(err.code, NetErrorCode::UnsafePort);
    assert!(!err.is_cors_error);

    // Mixed content: https initiator -> insecure non-loopback http target.
    let mixed = es_request(
        "http://remote.example:8080/events",
        "https://secure.example",
        None,
    );
    let err = fetch_sync(&network, mixed).unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // Mixed content via top_frame_site on opaque initiator.
    let mut mixed_top = es_request("http://remote.example:8080/events", "null", None);
    mixed_top.trusted = Some(TrustedParams {
        top_frame_site: Some("https://secure.example".to_owned()),
        ..TrustedParams::default()
    });
    let err = fetch_sync(&network, mixed_top).unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // Mixed content enforced on redirect hop too (https initiator -> loopback -> insecure remote).
    let mixed_redirect = es_request(&srv.url("/to-insecure"), "https://secure.example", None);
    let err = fetch_sync(&network, mixed_redirect).unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // Cross-origin without ACAO returns Failed with is_cors_error = true.
    let cors_fail = es_request(&srv.url("/no-cors"), "https://other.example", None);
    let err = fetch_sync(&network, cors_fail).unwrap_err();
    assert_eq!(err.code, NetErrorCode::Failed);
    assert!(err.is_cors_error);
}

#[test]
fn missing_content_type_delivers_head_without_blocking_on_open_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (done_tx, done_rx) = bounded::<()>(1);
    let server_thread = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        // Send HTTP 200 with NO Content-Type and leave the chunked stream open.
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        let _ = stream.flush();
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });

    struct HeadWaiter {
        head_tx: crossbeam_channel::Sender<ResponseHead>,
    }
    impl UrlLoaderClient for HeadWaiter {
        fn on_receive_redirect(&mut self, _: RedirectInfo) {}
        fn on_receive_response(&mut self, head: ResponseHead, _body: ipc::data_pipe::Consumer) {
            let _ = self.head_tx.send(head);
        }
        fn on_complete(&mut self, _: CompletionStatus) {}
    }

    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let (head_tx, head_rx) = bounded(1);
    let url = format!("http://{addr}/no-ct");
    let origin = format!("http://{addr}");
    let handle = network.load(
        es_request(&url, &origin, None),
        AtRedirects::Follow,
        HeadWaiter { head_tx },
    );

    let head = head_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("EventSource response head delivered immediately without sniffing 512 bytes");
    assert_eq!(head.status, 200);
    assert_eq!(head.mime_type, "");

    handle.cancel();
    let _ = done_tx.send(());
    server_thread.join().unwrap();
}
