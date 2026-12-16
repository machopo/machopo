//! Cross-process sandboxed renderer end-to-end tests for WHATWG `WebSocket`
//! and `CloseEvent` across `Window`, `DedicatedWorker`, and `SharedWorker`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use net::test_server::{Route, TestServer};
use shell::headless;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request as ServerRequest, Response as ServerResponse,
};

struct WsTestServer {
    addr: SocketAddr,
    origins: Arc<Mutex<Vec<String>>>,
    cookies: Arc<Mutex<Vec<String>>>,
    disconnected_rx: mpsc::Receiver<()>,
    _shutdown: tokio::sync::oneshot::Sender<()>,
}

impl WsTestServer {
    fn start(set_cookie: Option<&'static str>) -> Self {
        let origins = Arc::new(Mutex::new(Vec::new()));
        let cookies = Arc::new(Mutex::new(Vec::new()));
        let origins_bg = Arc::clone(&origins);
        let cookies_bg = Arc::clone(&cookies);
        let (addr_tx, addr_rx) = mpsc::channel();
        let (disc_tx, disc_rx) = mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
                let _ = addr_tx.send(listener.local_addr().expect("ws addr"));
                loop {
                    let accepted = tokio::select! {
                        res = listener.accept() => res,
                        _ = &mut shutdown_rx => break,
                    };
                    let Ok((tcp, _)) = accepted else {
                        break;
                    };
                    let origins = Arc::clone(&origins_bg);
                    let cookies = Arc::clone(&cookies_bg);
                    let disc_tx = disc_tx.clone();
                    tokio::spawn(async move {
                        struct HdrCallback {
                            origins: Arc<Mutex<Vec<String>>>,
                            cookies: Arc<Mutex<Vec<String>>>,
                            set_cookie: Option<&'static str>,
                        }
                        impl Callback for HdrCallback {
                            fn on_request(
                                self,
                                request: &ServerRequest,
                                mut response: ServerResponse,
                            ) -> Result<ServerResponse, ErrorResponse> {
                                let origin = request
                                    .headers()
                                    .get("origin")
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_owned();
                                self.origins.lock().expect("origins").push(origin);
                                let cookie = request
                                    .headers()
                                    .get("cookie")
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_owned();
                                self.cookies.lock().expect("cookies").push(cookie);
                                if let Some(proto_hdr) = request
                                    .headers()
                                    .get("sec-websocket-protocol")
                                    .and_then(|v| v.to_str().ok())
                                    && proto_hdr.split(',').any(|p| p.trim() == "v2")
                                {
                                    response
                                        .headers_mut()
                                        .insert("sec-websocket-protocol", "v2".parse().unwrap());
                                }
                                if let Some(sc) = self.set_cookie {
                                    response
                                        .headers_mut()
                                        .insert("set-cookie", sc.parse().unwrap());
                                }
                                Ok(response)
                            }
                        }
                        let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                            tcp,
                            HdrCallback {
                                origins,
                                cookies,
                                set_cookie,
                            },
                        )
                        .await
                        else {
                            return;
                        };
                        while let Some(item) = ws.next().await {
                            match item {
                                Ok(Message::Text(text)) if text.as_str() == "send-65m" => {
                                    let mut payload = vec![0x5Au8; 65 * 1024 * 1024];
                                    payload[0] = 0x11;
                                    payload[32 * 1024 * 1024] = 0x77;
                                    *payload.last_mut().unwrap() = 0xEE;
                                    if ws.send(Message::Binary(payload.into())).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(Message::Text(text)) => {
                                    if ws.send(Message::Text(text)).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(Message::Binary(bytes)) => {
                                    if ws.send(Message::Binary(bytes)).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(Message::Close(_)) => {
                                    let _ = ws.flush().await;
                                    break;
                                }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                        let _ = disc_tx.send(());
                    });
                }
            });
        });

        Self {
            addr: addr_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("ws addr"),
            origins,
            cookies,
            disconnected_rx: disc_rx,
            _shutdown: shutdown_tx,
        }
    }
}

fn http_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("http test server")
}

fn run_page(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("testharness report")
}

#[test]
fn window_websocket_echo_subprotocol_large_payload_and_cookies() {
    let ws = WsTestServer::start(Some("ws_cookie=ok; Path=/"));
    let ws_url = format!("ws://{}/chat", ws.addr);
    let page = format!(
        r#"<!DOCTYPE html><script>
        (async () => {{
          const out = [];
          const sock = new WebSocket({ws_url:?}, ['chat', 'v2']);
          await new Promise((resolve, reject) => {{
            sock.onopen = resolve;
            sock.onerror = () => reject(new Error('open failed'));
          }});
          out.push('proto:' + sock.protocol);
          out.push('ext:' + JSON.stringify(sock.extensions));
          out.push('cookie:' + document.cookie.includes('ws_cookie=ok'));

          const nextMsg = () => new Promise((resolve, reject) => {{
            sock.onmessage = (e) => resolve(e);
            sock.onerror = () => reject(new Error('msg failed'));
          }});

          const p1 = nextMsg();
          sock.send('héllo 世界');
          const m1 = await p1;
          out.push('text:' + m1.data);
          out.push('origin:' + (m1.origin === new URL({ws_url:?}).origin));

          const p2 = nextMsg();
          sock.send(new Blob([new Uint8Array([3, 1, 4, 1, 5])]));
          const m2 = await p2;
          const b2 = Array.from(new Uint8Array(await m2.data.arrayBuffer()));
          out.push('blob:' + (m2.data instanceof Blob) + ':' + b2.join(','));

          // Exceed the 256 KiB IPC chunk size on both outbound and inbound paths.
          sock.binaryType = 'arraybuffer';
          const big = new Uint8Array(320 * 1024);
          for (let i = 0; i < big.length; i++) big[i] = (i * 13) & 0xff;
          const p3 = nextMsg();
          sock.send(big);
          const m3 = await p3;
          const view = new Uint8Array(m3.data);
          let match = view.length === big.length;
          for (let i = 0; i < view.length && match; i++) {{
            if (view[i] !== big[i]) match = false;
          }}
          out.push('big:' + (m3.data instanceof ArrayBuffer) + ':' + view.length + ':' + match);

          const closed = new Promise((resolve) => {{ sock.onclose = resolve; }});
          sock.close(1000, 'bye');
          const ce = await closed;
          out.push('close:' + ce.wasClean + ':' + ce.code + ':' + ce.reason);

          // Open a second socket to verify the cookie stored from the first 101 is sent back.
          const sock2 = new WebSocket({ws_url:?});
          await new Promise((resolve) => {{ sock2.onopen = resolve; }});
          sock2.close(1000);
          await new Promise((resolve) => {{ sock2.onclose = resolve; }});

          testRunner.reportHarnessResults(out.join(' | '));
        }})().catch((e) => testRunner.reportHarnessResults('ERR: ' + e));
        </script>"#
    );
    let http = http_server(&[("/", Route::ok("text/html; charset=utf-8", page))]);
    let page_url = http.url("/");
    let report = run_page(&page_url);
    assert_eq!(
        report,
        "proto:v2 | ext:\"\" | cookie:true | text:héllo 世界 | origin:true | blob:true:3,1,4,1,5 | big:true:327680:true | close:true:1000:bye"
    );
    let expected_origin = url::Url::parse(&page_url)
        .unwrap()
        .origin()
        .ascii_serialization();
    assert_eq!(ws.origins.lock().unwrap().first(), Some(&expected_origin));
    assert!(
        ws.cookies
            .lock()
            .unwrap()
            .get(1)
            .is_some_and(|line| line.contains("ws_cookie=ok")),
        "expected ws_cookie=ok on second handshake: {:?}",
        ws.cookies.lock().unwrap()
    );
}

#[test]
fn dedicated_and_shared_workers_exchange_websocket_messages() {
    let ws = WsTestServer::start(None);
    let ws_url = format!("ws://{}/worker", ws.addr);
    let dedicated_js = format!(
        r#"
        const s = new WebSocket({ws_url:?});
        s.onopen = () => s.send('from-dedicated');
        s.onmessage = (e) => {{
          const text = e.data;
          s.onclose = (ce) => postMessage(text + ':' + ce.wasClean + ':' + ce.code);
          s.close(1000);
        }};
        "#
    );
    let shared_js = format!(
        r#"
        onconnect = (ev) => {{
          const port = ev.ports[0];
          const s = new WebSocket({ws_url:?});
          s.onopen = () => s.send('from-shared');
          s.onmessage = (e) => {{
            const text = e.data;
            s.onclose = (ce) => port.postMessage(text + ':' + ce.wasClean + ':' + ce.code);
            s.close(1000);
          }};
        }};
        "#
    );
    let page = r#"<!DOCTYPE html><script>
    Promise.all([
      new Promise((resolve) => {
        const w = new Worker('/dedicated.js');
        w.onmessage = (e) => resolve(e.data);
      }),
      new Promise((resolve) => {
        const sw = new SharedWorker('/shared.js');
        sw.port.onmessage = (e) => resolve(e.data);
      }),
    ]).then((parts) => testRunner.reportHarnessResults(parts.join(' | ')));
    </script>"#;
    let http = http_server(&[
        ("/", Route::ok("text/html", page)),
        (
            "/dedicated.js",
            Route::ok("application/javascript", dedicated_js),
        ),
        ("/shared.js", Route::ok("application/javascript", shared_js)),
    ]);
    assert_eq!(
        run_page(&http.url("/")),
        "from-dedicated:true:1000 | from-shared:true:1000"
    );
}

#[test]
fn navigation_aborts_open_websocket_connection() {
    let ws = WsTestServer::start(None);
    let ws_url = format!("ws://{}/hold", ws.addr);
    let start_page = format!(
        r#"<!DOCTYPE html><script>
        const s = new WebSocket({ws_url:?});
        s.onopen = () => {{ location.href = '/done'; }};
        </script>"#
    );
    let done_page = r#"<!DOCTYPE html><script>
    testRunner.reportHarnessResults('navigated');
    </script>"#;
    let http = http_server(&[
        ("/", Route::ok("text/html", start_page)),
        ("/done", Route::ok("text/html", done_page)),
    ]);
    assert_eq!(run_page(&http.url("/")), "navigated");
    ws.disconnected_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("server observes WebSocket disconnect after navigation");
}

#[test]
fn receives_single_inbound_message_larger_than_64_mib() {
    let ws = WsTestServer::start(None);
    let ws_url = format!("ws://{}/big", ws.addr);
    let page = format!(
        r#"<!DOCTYPE html><script>
        const s = new WebSocket({ws_url:?});
        s.binaryType = 'arraybuffer';
        s.onopen = () => s.send('send-65m');
        s.onmessage = (e) => {{
          const view = new Uint8Array(e.data);
          const summary = [
            view.byteLength,
            view[0],
            view[32 * 1024 * 1024],
            view[view.byteLength - 1],
          ].join(':');
          s.onclose = (ce) => testRunner.reportHarnessResults(summary + ':' + ce.wasClean + ':' + ce.code);
          s.close(1000);
        }};
        s.onerror = () => testRunner.reportHarnessResults('error');
        </script>"#
    );
    let http = http_server(&[("/", Route::ok("text/html", page))]);
    assert_eq!(run_page(&http.url("/")), "68157440:17:119:238:true:1000");
}
