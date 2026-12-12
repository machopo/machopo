//! Cross-process sandboxed renderer end-to-end tests for WHATWG `EventSource`
//! across `Window`, `DedicatedWorker`, and `SharedWorker`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use net::test_server::{Route, TestServer};
use shell::headless;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct RecordedReq {
    method: String,
    path: String,
    headers: Vec<(String, Vec<u8>)>,
}

impl RecordedReq {
    fn header_bytes(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_slice())
    }
}

struct SseServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedReq>>>,
    disconnected_rx: mpsc::Receiver<String>,
    _shutdown: tokio::sync::oneshot::Sender<()>,
}

impl SseServer {
    fn start(
        handler: impl Fn(
            RecordedReq,
            tokio::net::TcpStream,
            mpsc::Sender<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_bg = Arc::clone(&requests);
        let (addr_tx, addr_rx) = mpsc::channel();
        let (disc_tx, disc_rx) = mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let handler = Arc::new(handler);

        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind sse");
                let _ = addr_tx.send(listener.local_addr().expect("sse addr"));
                loop {
                    let accepted = tokio::select! {
                        res = listener.accept() => res,
                        _ = &mut shutdown_rx => break,
                    };
                    let Ok((mut tcp, _)) = accepted else {
                        break;
                    };
                    let requests = Arc::clone(&requests_bg);
                    let handler = Arc::clone(&handler);
                    let disc_tx = disc_tx.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 2048];
                        loop {
                            let Ok(n) = tcp.read(&mut tmp).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                            return;
                        };
                        let head = &buf[..end];
                        let mut lines = head.split(|&b| b == b'\n');
                        let first = lines.next().unwrap_or(&[]);
                        let first_str = String::from_utf8_lossy(first).trim().to_owned();
                        let mut parts = first_str.split_whitespace();
                        let method = parts.next().unwrap_or("").to_owned();
                        let path = parts.next().unwrap_or("/").to_owned();
                        let mut headers = Vec::new();
                        for raw_line in lines {
                            let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                            if let Some(colon) = line.iter().position(|&b| b == b':') {
                                let name =
                                    String::from_utf8_lossy(&line[..colon]).trim().to_owned();
                                let mut val = &line[colon + 1..];
                                while let Some(rest) = val.strip_prefix(b" ") {
                                    val = rest;
                                }
                                headers.push((name, val.to_vec()));
                            }
                        }
                        let req = RecordedReq {
                            method,
                            path,
                            headers,
                        };
                        requests.lock().expect("requests").push(req.clone());
                        handler(req, tcp, disc_tx).await;
                    });
                }
            });
        });

        Self {
            addr: addr_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("sse addr"),
            requests,
            disconnected_rx: disc_rx,
            _shutdown: shutdown_tx,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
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

async fn write_chunk(tcp: &mut tokio::net::TcpStream, data: &[u8]) -> bool {
    let header = format!("{:x}\r\n", data.len());
    tcp.write_all(header.as_bytes()).await.is_ok()
        && tcp.write_all(data).await.is_ok()
        && tcp.write_all(b"\r\n").await.is_ok()
        && tcp.flush().await.is_ok()
}

#[test]
fn window_eventsource_streams_reconnects_with_utf8_last_event_id_and_tracks_301() {
    let sse = SseServer::start(|req, mut tcp, disc_tx| {
        Box::pin(async move {
            let cors = "Access-Control-Allow-Origin: *\r\n";
            match req.path.as_str() {
                "/perm-entry" => {
                    let resp = format!(
                        "HTTP/1.1 301 Moved Permanently\r\n{cors}Location: /perm-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = tcp.write_all(resp.as_bytes()).await;
                }
                "/perm-stream" => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\n{cors}Content-Type: text/event-stream; charset=windows-1252\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    );
                    if tcp.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    if req.header_bytes("last-event-id").is_none() {
                        let _ = write_chunk(
                            &mut tcp,
                            "retry: 50\nid: \u{2026}\ndata: first\n\n".as_bytes(),
                        )
                        .await;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        let _ = write_chunk(&mut tcp, b"event: ping\ndata: pong\n\n").await;
                        let _ = tcp.write_all(b"0\r\n\r\n").await;
                    } else {
                        let _ = write_chunk(&mut tcp, b"data: resumed\n\n").await;
                        // Keep stream open until client calls `close()`.
                        let mut sink = [0u8; 64];
                        let _ = tcp.read(&mut sink).await;
                        let _ = disc_tx.send(req.path);
                    }
                }
                _ => {
                    let _ = tcp
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            }
        })
    });

    let entry_url = sse.url("/perm-entry");
    let sse_origin = url::Url::parse(&entry_url)
        .unwrap()
        .origin()
        .ascii_serialization();
    let page = format!(
        r#"<!DOCTYPE html><script>
        const out = [];
        const es = new EventSource({entry_url:?});
        let opens = 0;
        es.onopen = () => {{
          opens++;
          out.push('open' + opens + ':' + (es.url === {entry_url:?}) + ':' + es.readyState);
        }};
        es.onmessage = (e) => {{
          out.push('msg:' + e.data + ':' + e.lastEventId + ':' + (e.origin === {sse_origin:?}));
          if (e.data === 'resumed') {{
            es.close();
            out.push('closed:' + es.readyState);
            testRunner.reportHarnessResults(out.join(' | '));
          }}
        }};
        es.addEventListener('ping', (e) => {{
          out.push('ping:' + e.data + ':' + e.lastEventId);
        }});
        es.onerror = () => {{
          out.push('err:' + es.readyState);
        }};
        </script>"#
    );
    let http = http_server(&[("/", Route::ok("text/html; charset=utf-8", page))]);
    assert_eq!(
        run_page(&http.url("/")),
        "open1:true:1 | msg:first:…:true | ping:pong:… | err:0 | open2:true:1 | msg:resumed:…:true | closed:2"
    );
    let reqs = sse.requests.lock().unwrap().clone();
    assert!(
        reqs.iter().all(|r| r.method == "GET"),
        "no preflight: {reqs:?}"
    );
    assert_eq!(
        reqs.iter().filter(|r| r.path == "/perm-entry").count(),
        1,
        "reconnect must hit /perm-stream directly, not /perm-entry: {reqs:?}"
    );
    let reconnect = reqs
        .iter()
        .filter(|r| r.path == "/perm-stream")
        .nth(1)
        .expect("second /perm-stream hit");
    assert_eq!(
        reconnect.header_bytes("last-event-id"),
        Some("\u{2026}".as_bytes())
    );
    assert_eq!(
        reconnect.header_bytes("cache-control"),
        Some(&b"no-cache"[..])
    );
    assert_eq!(
        sse.disconnected_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("close disconnect"),
        "/perm-stream"
    );
}

#[test]
fn cross_origin_credentials_without_preflight_and_fatal_status_and_mime_errors() {
    let sse = SseServer::start(|req, mut tcp, _| {
        Box::pin(async move {
            let origin = req
                .header_bytes("origin")
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_else(|| "*".to_owned());
            let cors = format!(
                "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\n"
            );
            match req.path.as_str() {
                "/cred" => {
                    if req.header_bytes("last-event-id").is_none() {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\n{cors}Set-Cookie: sse_tok=abc; Path=/\r\nContent-Type: text/event-stream\r\nContent-Length: 31\r\nConnection: close\r\n\r\nretry: 30\nid: c1\ndata: step1\n\n"
                        );
                        let _ = tcp.write_all(resp.as_bytes()).await;
                    } else {
                        let cookie = req
                            .header_bytes("cookie")
                            .map(|b| String::from_utf8_lossy(b).into_owned())
                            .unwrap_or_default();
                        let body = format!("data: cookie={}\n\n", cookie.contains("sse_tok=abc"));
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\n{cors}Content-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = tcp.write_all(resp.as_bytes()).await;
                    }
                }
                "/status-500" => {
                    let resp = format!(
                        "HTTP/1.1 500 Internal Server Error\r\n{cors}Content-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = tcp.write_all(resp.as_bytes()).await;
                }
                "/bad-mime" => {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\n{cors}Content-Type: text/plain\r\nContent-Length: 10\r\nConnection: close\r\n\r\ndata: no\n\n"
                    );
                    let _ = tcp.write_all(resp.as_bytes()).await;
                }
                _ => {
                    let _ = tcp
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            }
        })
    });

    let cred_url = sse.url("/cred");
    let status_url = sse.url("/status-500");
    let mime_url = sse.url("/bad-mime");
    let page = format!(
        r#"<!DOCTYPE html><script>
        (async () => {{
          const out = [];
          await new Promise((resolve) => {{
            const es = new EventSource({cred_url:?}, {{ withCredentials: true }});
            es.onmessage = (e) => {{
              out.push(e.data);
              if (e.data.startsWith('cookie=')) {{
                es.close();
                resolve();
              }}
            }};
          }});
          for (const [label, u] of [['500', {status_url:?}], ['mime', {mime_url:?}]]) {{
            await new Promise((resolve) => {{
              const es = new EventSource(u);
              es.onerror = (e) => {{
                out.push(label + ':' + es.readyState + ':' + e.isTrusted);
                resolve();
              }};
            }});
          }}
          testRunner.reportHarnessResults(out.join(' | '));
        }})();
        </script>"#
    );
    let http = http_server(&[("/", Route::ok("text/html; charset=utf-8", page))]);
    assert_eq!(
        run_page(&http.url("/")),
        "step1 | cookie=true | 500:2:true | mime:2:true"
    );
    let reqs = sse.requests.lock().unwrap().clone();
    assert!(
        reqs.iter().all(|r| r.method != "OPTIONS"),
        "EventSource must not trigger CORS preflight: {reqs:?}"
    );
}

#[test]
fn dedicated_and_shared_workers_stream_eventsource() {
    let sse = SseServer::start(|req, mut tcp, _| {
        Box::pin(async move {
            let body = format!(
                "id: w1\ndata: hello-{}\n\n",
                req.path.trim_start_matches('/')
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tcp.write_all(resp.as_bytes()).await;
        })
    });
    let ded_url = sse.url("/dedicated");
    let sh_url = sse.url("/shared");
    let dedicated_js = format!(
        r#"
        const es = new EventSource({ded_url:?});
        es.onmessage = (e) => {{
          es.close();
          postMessage(e.data + ':' + e.lastEventId);
        }};
        "#
    );
    let shared_js = format!(
        r#"
        onconnect = (ev) => {{
          const port = ev.ports[0];
          const es = new EventSource({sh_url:?});
          es.onmessage = (e) => {{
            es.close();
            port.postMessage(e.data + ':' + e.lastEventId);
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
        "hello-dedicated:w1 | hello-shared:w1"
    );
}

#[test]
fn window_stop_and_navigation_abort_open_eventsource_streams() {
    let sse = SseServer::start(|req, mut tcp, disc_tx| {
        Box::pin(async move {
            let head = "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if tcp.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let _ = write_chunk(&mut tcp, b": keepalive\n").await;
            let mut sink = [0u8; 64];
            let _ = tcp.read(&mut sink).await;
            let _ = disc_tx.send(req.path);
        })
    });

    // 1. `window.stop()` aborts an active EventSource to CLOSED + error.
    let stop_url = sse.url("/stop-hold");
    let stop_page = format!(
        r#"<!DOCTYPE html><script>
        const es = new EventSource({stop_url:?});
        es.onerror = () => testRunner.reportHarnessResults('stopped:' + es.readyState);
        es.onopen = () => window.stop();
        </script>"#
    );
    let http1 = http_server(&[("/", Route::ok("text/html", stop_page))]);
    assert_eq!(run_page(&http1.url("/")), "stopped:2");
    assert_eq!(
        sse.disconnected_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stop disconnect"),
        "/stop-hold"
    );

    // 2. Navigation silently aborts an open EventSource and drops the connection.
    let nav_url = sse.url("/nav-hold");
    let nav_page = format!(
        r#"<!DOCTYPE html><script>
        const es = new EventSource({nav_url:?});
        es.onopen = () => {{ location.href = '/done'; }};
        </script>"#
    );
    let done_page = r#"<!DOCTYPE html><script>
    testRunner.reportHarnessResults('navigated');
    </script>"#;
    let http2 = http_server(&[
        ("/", Route::ok("text/html", nav_page)),
        ("/done", Route::ok("text/html", done_page)),
    ]);
    assert_eq!(run_page(&http2.url("/")), "navigated");
    assert_eq!(
        sse.disconnected_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("nav disconnect"),
        "/nav-hold"
    );
}
