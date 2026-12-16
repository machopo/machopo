//! End-to-end tests for browser-managed remote `Blob` streaming across all six
//! DOM consumers (`Blob`, `FileReader`, `createImageBitmap`, `URL.createObjectURL`,
//! Fetch `Request`/`Response`/`fetch`/`XMLHttpRequest`, and multipart `FormData`
//! / `<form>` submission), covering in-memory and file-backed fixtures in both
//! `Window` and dedicated worker scopes (in-process and out-of-process).

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use browser::{RendererLauncher, RendererProcess};
use net::test_server::{Route, TestServer};
use shell::headless;

/// Valid 2x3 solid-red RGBA PNG.
const PNG_2X3: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 3, 8, 6, 0,
    0, 0, 185, 234, 222, 129, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31,
    132, 25, 48, 24, 0, 161, 121, 11, 245, 77, 196, 154, 7, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

/// Reads through the end of an HTTP/1.x request head (`\r\n\r\n`) so closing
/// the barrier socket on Windows does not emit TCP RST over unread bytes.
fn drain_http_head(stream: &mut std::net::TcpStream) {
    let mut received = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !received.windows(4).any(|w| w == b"\r\n\r\n") && received.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => received.extend_from_slice(&chunk[..n]),
        }
    }
}

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn create(contents: &[u8]) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        #[expect(
            clippy::disallowed_methods,
            reason = "unique temp file suffix in integration test"
        )]
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "machopo-blob-registry-it-{}-{id}.bin",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("write temp blob fixture");
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) fn multi_process() -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            RendererProcess::new(command)
        }),
        wasm_engine: false,
    }
}

fn run_consumers_suite(launcher: Option<RendererLauncher>) {
    // Prefix "XXXX" + slice "file-body-data" (14 bytes at offset 4) + suffix "YYYY".
    let temp = TempFile::create(b"XXXXfile-body-dataYYYY");
    let worker_script = r#"
        (async () => {
            try {
                const assert = (c, m) => { if (!c) throw new Error(m); };
                const wb = await self.testRunner.createTestRemoteBlob("bytes");
                const wf = await self.testRunner.createTestRemoteBlob("file");
                assert(wb.size === 19, "worker bytes size");
                assert(await wb.slice(6, 12).text() === "remote", "worker slice text");
                const comp = new Blob([wb.slice(0, 5), ":", wf.slice(0, 4), "!"]);
                assert(await comp.text() === "hello:file!", "worker composite text");

                const readerText = await new Promise((resolve, reject) => {
                    const r = new FileReader();
                    r.onerror = () => reject(r.error);
                    r.onload = () => resolve(r.result);
                    r.readAsText(wf);
                });
                assert(readerText === "file-body-data", "worker FileReader text");

                const url = URL.createObjectURL(wf);
                const ranged = await fetch(url, { headers: { Range: "bytes=5-8" } });
                assert(ranged.status === 206, "worker blob range status: " + ranged.status);
                assert(ranged.headers.get("content-range") === "bytes 5-8/14", "worker content-range");
                assert(await ranged.text() === "body", "worker blob range text");
                URL.revokeObjectURL(url);

                const up = await fetch("/upload-worker", { method: "POST", body: wf });
                assert(up.status === 200, "worker upload status");
                self.postMessage("worker-ok");
            } catch (e) {
                self.postMessage("WORKER_FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    "#;
    let page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        (async () => {
            try {
                let missingErr = null;
                try {
                    await testRunner.createTestRemoteBlob("missing");
                } catch (e) {
                    missingErr = e;
                }
                assert(missingErr instanceof TypeError, "missing fixture rejects with TypeError");

                const b = await testRunner.createTestRemoteBlob("bytes");
                const f = await testRunner.createTestRemoteBlob("file");
                const j = await testRunner.createTestRemoteBlob("json");
                const png = await testRunner.createTestRemoteBlob("png");

                assert(b.size === 19, "bytes size");
                assert(b.type === "text/plain;charset=utf-8", "bytes type");
                assert(f.size === 14, "file size");
                assert(await b.text() === "hello remote world!", "blob.text()");
                assert(await f.slice(0, 0).text() === "", "empty slice");
                assert(await b.slice(6, 12).text() === "remote", "slice.text()");

                const ab = await f.slice(5, 9).arrayBuffer();
                assert(new TextDecoder().decode(ab) === "body", "blob.arrayBuffer()");
                const u8 = await f.slice(10, 14).bytes();
                assert(u8 instanceof Uint8Array && new TextDecoder().decode(u8) === "data", "blob.bytes()");

                const composite = new Blob(["[", b.slice(0, 5), "+", f.slice(5, 9), "]"], { type: "text/plain" });
                assert(composite.size === 12, "composite size");
                assert(await composite.text() === "[hello+body]", "composite text");

                // FileReader events + cached ArrayBuffer + abort().
                const events = [];
                const abRes = await new Promise((resolve, reject) => {
                    const r = new FileReader();
                    r.onloadstart = () => events.push("loadstart");
                    r.onprogress = () => events.push("progress");
                    r.onerror = () => reject(r.error);
                    r.onload = () => {
                        events.push("load");
                        assert(r.error === null, "reader error null");
                        assert(r.result === r.result, "cached ArrayBuffer identity");
                    };
                    r.onloadend = () => {
                        events.push("loadend");
                        resolve(new TextDecoder().decode(r.result));
                    };
                    r.readAsArrayBuffer(f);
                });
                assert(abRes === "file-body-data", "FileReader readAsArrayBuffer");
                assert(events[0] === "loadstart", "loadstart first");
                assert(events.includes("progress"), "progress emitted");
                assert(events[events.length - 2] === "load" && events[events.length - 1] === "loadend", "load then loadend");

                const dataUrl = await new Promise((resolve, reject) => {
                    const r = new FileReader();
                    r.onerror = () => reject(r.error);
                    r.onload = () => resolve(r.result);
                    r.readAsDataURL(f.slice(0, 4, "text/plain"));
                });
                assert(dataUrl === "data:text/plain;base64,ZmlsZQ==", "FileReader data URL: " + dataUrl);

                const binStr = await new Promise((resolve, reject) => {
                    const r = new FileReader();
                    r.onerror = () => reject(r.error);
                    r.onload = () => resolve(r.result);
                    r.readAsBinaryString(f.slice(0, 4));
                });
                assert(binStr === "file", "FileReader binary string");

                const abortEvents = [];
                await new Promise(resolve => {
                    const r = new FileReader();
                    r.onloadstart = () => {
                        abortEvents.push("loadstart");
                        r.abort();
                    };
                    r.onload = () => abortEvents.push("load");
                    r.onabort = () => abortEvents.push("abort");
                    r.onloadend = () => {
                        abortEvents.push("loadend");
                        assert(r.readyState === FileReader.DONE, "aborted readyState DONE");
                        assert(r.result === null, "aborted result null");
                        assert(r.error === null, "aborted error null");
                        resolve();
                    };
                    r.readAsText(f);
                });
                assert(abortEvents.join(",") === "loadstart,abort,loadend", "abort events: " + abortEvents.join(","));

                // createImageBitmap from remote PNG blob.
                const bmp = await createImageBitmap(png);
                assert(bmp.width === 2 && bmp.height === 3, "bitmap dims: " + bmp.width + "x" + bmp.height);
                bmp.close();

                // URL.createObjectURL full + 206 Range + revoke.
                const blobUrl = URL.createObjectURL(f);
                const fullResp = await fetch(blobUrl);
                assert(fullResp.status === 200, "blob URL status");
                assert(await fullResp.text() === "file-body-data", "blob URL text");
                const rangeResp = await fetch(blobUrl, { headers: { Range: "bytes=5-8" } });
                assert(rangeResp.status === 206, "blob URL range status");
                assert(rangeResp.headers.get("content-range") === "bytes 5-8/14", "blob URL content-range");
                assert(await rangeResp.text() === "body", "blob URL range body");
                const slicedUrl = URL.createObjectURL(f.slice(5, 9));
                assert(await (await fetch(slicedUrl)).text() === "body", "sliced blob URL preserves base offset");
                URL.revokeObjectURL(slicedUrl);
                URL.revokeObjectURL(blobUrl);
                let revokedFailed = false;
                try { await fetch(blobUrl); } catch (_) { revokedFailed = true; }
                assert(revokedFailed, "revoked blob URL fails fetch");

                // Response / Request body mixin (including zero-IPC .blob()).
                const clonedBlob = await new Response(f).blob();
                assert(clonedBlob.size === 14 && await clonedBlob.text() === "file-body-data", "Response.blob()");
                assert(await new Response(f).text() === "file-body-data", "Response.text()");
                const rAb = await new Response(f.slice(0, 4)).arrayBuffer();
                assert(new TextDecoder().decode(rAb) === "file", "Response.arrayBuffer()");
                const rU8 = await new Response(f.slice(10, 14)).bytes();
                assert(new TextDecoder().decode(rU8) === "data", "Response.bytes()");
                const parsedJson = await new Response(j).json();
                assert(parsedJson.ok === true && parsedJson.n === 42, "Response.json()");
                assert(await new Request("/upload-raw", { method: "POST", body: f }).text() === "file-body-data", "Request.text()");

                const fd = new FormData();
                fd.append("label", "hello");
                fd.append("attachment", f, "note.txt");
                const parsedFd = await new Response(fd).formData();
                assert(parsedFd.get("label") === "hello", "Response.formData() string");
                assert(await parsedFd.get("attachment").text() === "file-body-data", "Response.formData() file");

                // fetch POST (raw + multipart FormData).
                assert((await fetch("/upload-raw", { method: "POST", body: f })).status === 200, "fetch raw post");
                assert((await fetch("/upload-fd", { method: "POST", body: fd })).status === 200, "fetch fd post");

                // Async XHR upload.
                const asyncStatus = await new Promise((resolve, reject) => {
                    const x = new XMLHttpRequest();
                    x.open("POST", "/upload-xhr-async", true);
                    x.onerror = () => reject(new Error("async xhr error"));
                    x.onload = () => resolve(x.status);
                    x.send(f);
                });
                assert(asyncStatus === 200, "async xhr post");

                // Sync XHR upload (streams browser-side with no ReadBlobSync deadlock).
                const sx = new XMLHttpRequest();
                sx.open("POST", "/upload-xhr-sync", false);
                sx.send(f);
                assert(sx.status === 200, "sync xhr post");

                // Dedicated worker route bypassing renderer main thread.
                const workerResult = await new Promise((resolve, reject) => {
                    const w = new Worker("/worker.js");
                    w.onmessage = e => resolve(e.data);
                    w.onerror = e => reject(new Error(e.message || "worker error"));
                });
                assert(workerResult === "worker-ok", workerResult);

                report("PASS");
            } catch (e) {
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    </script>"#;

    let mut routes = HashMap::new();
    routes.insert("/".to_owned(), Route::ok("text/html", page));
    routes.insert(
        "/worker.js".to_owned(),
        Route::ok("application/javascript", worker_script),
    );
    for path in [
        "/upload-raw",
        "/upload-fd",
        "/upload-xhr-async",
        "/upload-xhr-sync",
        "/upload-worker",
    ] {
        routes.insert(path.to_owned(), Route::ok("text/plain", "ok"));
    }
    let server = TestServer::start(routes).expect("test server starts");
    let file_path = temp.path.clone();
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        launcher,
        move |partition| {
            partition
                .register_test_blob_bytes(
                    "bytes",
                    b"hello remote world!".as_slice(),
                    "text/plain;charset=utf-8",
                )
                .expect("register bytes fixture");
            partition
                .register_test_blob_file(
                    "file",
                    file_path,
                    4,
                    14,
                    Some(22),
                    "application/octet-stream",
                )
                .expect("register file fixture");
            partition
                .register_test_blob_bytes(
                    "json",
                    br#"{"ok":true,"n":42}"#.as_slice(),
                    "application/json",
                )
                .expect("register json fixture");
            partition
                .register_test_blob_bytes("png", PNG_2X3, "image/png")
                .expect("register png fixture");
        },
    )
    .expect("testharness reports");
    assert_eq!(result, "PASS");

    let requests = server.requests();
    for path in [
        "/upload-raw",
        "/upload-xhr-async",
        "/upload-xhr-sync",
        "/upload-worker",
    ] {
        let req = requests
            .iter()
            .find(|r| r.target == path)
            .unwrap_or_else(|| panic!("missing POST to {path}"));
        assert_eq!(req.method, "POST");
        assert_eq!(req.body, b"file-body-data", "body mismatch for {path}");
        assert_eq!(req.header("content-length"), Some("14"));
    }
    let fd_req = requests
        .iter()
        .find(|r| r.target == "/upload-fd")
        .expect("missing multipart POST");
    let fd_body = String::from_utf8_lossy(&fd_req.body);
    assert!(fd_body.contains("name=\"label\"\r\n\r\nhello\r\n"));
    assert!(fd_body.contains("filename=\"note.txt\""));
    assert!(fd_body.contains("file-body-data"));
}

#[test]
fn in_process_remote_blob_consumers_window_and_worker() {
    run_consumers_suite(None);
}

#[test]
fn out_of_process_remote_blob_consumers_window_and_worker() {
    run_consumers_suite(Some(multi_process()));
}

#[test]
fn truncated_file_blob_fails_cleanly_across_all_consumers() {
    let temp = TempFile::create(b"0123456789abcdef");
    let truncate_path = temp.path.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind truncate barrier");
    let barrier_addr = listener.local_addr().expect("barrier addr");
    let barrier_thread = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            drain_http_head(&mut stream);
            std::fs::write(&truncate_path, b"tiny").expect("truncate fixture file");
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\nok",
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    let page = format!(
        r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => {{ if (!c) throw new Error(m || "assertion failed"); }};
        (async () => {{
            try {{
                const b = await testRunner.createTestRemoteBlob("mutating");
                assert(b.size === 16, "initial size");
                const url = URL.createObjectURL(b);

                const barrier = await fetch("http://127.0.0.1:{}/truncate");
                assert(await barrier.text() === "ok", "truncate barrier ok");

                let blobErr = null;
                try {{ await b.text(); }} catch (e) {{ blobErr = e; }}
                assert(blobErr && blobErr.name === "NotReadableError", "blob.text error: " + (blobErr && blobErr.name));

                const frEvents = [];
                await new Promise(resolve => {{
                    const r = new FileReader();
                    r.onloadstart = () => frEvents.push("loadstart");
                    r.onload = () => frEvents.push("load");
                    r.onerror = () => {{
                        frEvents.push("error");
                        assert(r.readyState === FileReader.DONE, "error readyState DONE");
                        assert(r.result === null, "error result null");
                        assert(r.error && r.error.name === "NotReadableError", "reader.error name");
                        assert(r.error === r.error, "reader.error cached identity");
                    }};
                    r.onloadend = () => {{
                        frEvents.push("loadend");
                        resolve();
                    }};
                    r.readAsText(b);
                }});
                assert(frEvents.join(",") === "loadstart,error,loadend", "fr events: " + frEvents.join(","));

                let bmpErr = null;
                try {{ await createImageBitmap(b); }} catch (e) {{ bmpErr = e; }}
                assert(bmpErr && bmpErr.name === "InvalidStateError", "bitmap error: " + (bmpErr && bmpErr.name));

                let urlFailed = false;
                try {{
                    const resp = await fetch(url);
                    await resp.arrayBuffer();
                }} catch (_) {{ urlFailed = true; }}
                assert(urlFailed, "truncated blob URL must fail");

                const xhrFailed = await new Promise(resolve => {{
                    const x = new XMLHttpRequest();
                    x.open("GET", url, true);
                    x.onerror = () => resolve(true);
                    x.onload = () => resolve(false);
                    x.send();
                }});
                assert(xhrFailed, "truncated streaming XHR blob URL must fail");

                let uploadFailed = false;
                try {{ await fetch("/upload", {{ method: "POST", body: b }}); }} catch (_) {{ uploadFailed = true; }}
                assert(uploadFailed, "truncated blob upload must fail");

                report("PASS");
            }} catch (e) {{
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }}
        }})();
    </script>"#,
        barrier_addr.port()
    );

    let mut routes = HashMap::new();
    routes.insert("/".to_owned(), Route::ok("text/html", page));
    routes.insert("/upload".to_owned(), Route::ok("text/plain", "ok"));
    let server = TestServer::start(routes).expect("test server starts");
    let file_path = temp.path.clone();
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        None,
        move |partition| {
            partition
                .register_test_blob_file("mutating", file_path, 0, 16, Some(16), "text/plain")
                .expect("register mutating fixture");
        },
    )
    .expect("testharness reports");
    let _ = barrier_thread.join();
    assert_eq!(result, "PASS");
}

#[test]
fn form_multipart_post_streams_remote_file_blob() {
    let temp = TempFile::create(b"pre-form-remote-payload-post");
    let page = r#"<!DOCTYPE html>
        <form id="f" method="post" action="/form-done" enctype="multipart/form-data">
            <input name="kind" value="remote">
        </form>
        <script>
        (async () => {
            try {
                const blob = await testRunner.createTestRemoteBlob("doc");
                const form = document.getElementById("f");
                form.addEventListener("formdata", e => {
                    e.formData.append("file", blob, "doc.txt");
                });
                form.submit();
            } catch (e) {
                testRunner.reportHarnessResults("FAIL: " + e);
            }
        })();
        </script>"#;
    let done_page =
        r#"<!DOCTYPE html><script>testRunner.reportHarnessResults("SUBMITTED");</script>"#;

    let mut routes = HashMap::new();
    routes.insert("/".to_owned(), Route::ok("text/html", page));
    routes.insert("/form-done".to_owned(), Route::ok("text/html", done_page));
    let server = TestServer::start(routes).expect("test server starts");
    let file_path = temp.path.clone();
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        move |partition| {
            partition
                .register_test_blob_file("doc", file_path, 4, 19, Some(28), "text/plain")
                .expect("register doc fixture");
        },
    )
    .expect("testharness reports");
    assert_eq!(result, "SUBMITTED");

    let req = server
        .requests()
        .into_iter()
        .find(|r| r.target == "/form-done")
        .expect("missing form POST");
    assert_eq!(req.method, "POST");
    let body = String::from_utf8_lossy(&req.body);
    assert!(body.contains("name=\"kind\"\r\n\r\nremote\r\n"));
    assert!(body.contains("filename=\"doc.txt\""));
    assert!(body.contains("form-remote-payload"));
}

#[test]
fn cross_process_structured_clone_window_port_shared_worker_and_history() {
    // Prefix "PRE-" + payload "cross-proc-remote" (17 bytes at offset 4) + suffix "-POST".
    let temp = TempFile::create(b"PRE-cross-proc-remote-POST");
    let main_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        const bigText = "B".repeat(70 * 1024);
        (async () => {
            try {
                const small = new Blob(["small-ok"], { type: "text/plain" });
                const file = new File(["file-ok"], "report.txt", {
                    type: "text/plain",
                    lastModified: 1700000123456,
                });
                const big = new Blob([bigText], { type: "application/octet-stream" });
                const remote = await testRunner.createTestRemoteBlob("file");
                const remoteSlice = remote.slice(6, 17, "text/plain");
                assert(await remoteSlice.text() === "proc-remote", "initial remote slice");

                // 1. Cross-site iframe window.postMessage + transferred MessagePort round-trip.
                const iframe = document.createElement("iframe");
                const childOrigin = location.origin.replace("127.0.0.1", "localhost");
                const portReply = await new Promise((resolve, reject) => {
                    const ch = new MessageChannel();
                    ch.port1.onmessage = e => resolve(e.data);
                    ch.port1.onmessageerror = () => reject(new Error("port1 messageerror"));
                    window.addEventListener("message", e => {
                        if (e.data === "child-ready") {
                            iframe.contentWindow.postMessage(
                                { pair: [small, small], file, big, remoteSlice, port: ch.port2 },
                                childOrigin,
                                [ch.port2],
                            );
                        }
                    });
                    iframe.src = childOrigin + "/child";
                    document.body.appendChild(iframe);
                });
                assert(portReply.ok === true, "child error: " + portReply.err);
                assert(portReply.echo instanceof File, "port echo is File");
                assert(portReply.echo.name === "reply.txt", "port echo name");
                assert(portReply.echo.lastModified === 4242, "port echo lastModified");
                assert(await portReply.echo.text() === "from-child", "port echo text");
                assert(await portReply.composed.text() === "proc-remote:pong", "port composed remote text");

                // 2. Cross-process SharedWorker port round-trip (including transferred MessagePort).
                const sw = new SharedWorker("/shared.js");
                const swReply = await new Promise((resolve, reject) => {
                    const ch = new MessageChannel();
                    ch.port1.onmessage = e => resolve(e.data);
                    ch.port1.onmessageerror = () => reject(new Error("sw port1 messageerror"));
                    sw.port.postMessage(
                        { small, file, big, remoteSlice, reply: ch.port2 },
                        [ch.port2],
                    );
                });
                assert(swReply.ok === true, "shared worker error: " + swReply.err);
                assert(swReply.workerFile instanceof File, "sw file is File");
                assert(swReply.workerFile.name === "sw.txt", "sw file name");
                assert(await swReply.workerFile.text() === "proc-remote:sw", "sw file text");
                assert((await swReply.big.text()).length === bigText.length, "sw big length");

                // 3. Cross-process history.pushState + cross-site navigate + history.back() restore.
                history.pushState({ pair: [small, small], file, big, remoteSlice }, "", "/restored");
                location.href = childOrigin + "/bounce";
            } catch (e) {
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    </script>"#;
    let child_page = r#"<!DOCTYPE html><script>
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        window.addEventListener("message", async e => {
            const { pair, file, big, remoteSlice, port } = e.data;
            try {
                assert(pair[0] === pair[1], "pair identity preserved across processes");
                assert(pair[0] instanceof Blob && !(pair[0] instanceof File), "blob prototype");
                assert(await pair[0].text() === "small-ok", "small text");
                assert(file instanceof File, "file prototype");
                assert(file.name === "report.txt", "file name");
                assert(file.type === "text/plain", "file type");
                assert(file.lastModified === 1700000123456, "file lastModified");
                assert(await file.text() === "file-ok", "file text");
                const bigStr = await big.text();
                assert(bigStr.length === 70 * 1024 && bigStr[0] === "B" && bigStr.endsWith("B"), "big promoted blob");
                assert(await remoteSlice.text() === "proc-remote", "remote slice text");
                const echo = new File(["from-child"], "reply.txt", { type: "text/plain", lastModified: 4242 });
                const composed = new Blob([remoteSlice, ":pong"], { type: "text/plain" });
                port.postMessage({ ok: true, echo, composed });
            } catch (err) {
                port.postMessage({ ok: false, err: String(err && err.stack ? err.stack : err) });
            }
        });
        parent.postMessage("child-ready", "*");
    </script>"#;
    let shared_worker = r#"
        self.onconnect = event => {
            const conn = event.ports[0];
            conn.onmessage = async e => {
                const { small, file, big, remoteSlice, reply } = e.data;
                try {
                    if (await small.text() !== "small-ok") throw new Error("sw small mismatch");
                    if (!(file instanceof File) || file.name !== "report.txt") throw new Error("sw file meta mismatch");
                    if (await file.text() !== "file-ok") throw new Error("sw file text mismatch");
                    if ((await big.text()).length !== 70 * 1024) throw new Error("sw big len mismatch");
                    const rt = await remoteSlice.text();
                    if (rt !== "proc-remote") throw new Error("sw remote mismatch: " + rt);
                    const workerFile = new File([rt + ":sw"], "sw.txt", { type: "text/plain", lastModified: 99 });
                    reply.postMessage({ ok: true, workerFile, big });
                } catch (err) {
                    reply.postMessage({ ok: false, err: String(err && err.stack ? err.stack : err) });
                }
            };
        };
    "#;
    let bounce_page = r#"<!DOCTYPE html><script>history.back();</script>"#;
    let restored_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        (async () => {
            try {
                const st = history.state;
                assert(st !== null, "history.state restored after cross-site back()");
                assert(st.pair[0] === st.pair[1], "history pair identity preserved");
                assert(await st.pair[0].text() === "small-ok", "history small text");
                assert(st.file instanceof File, "history file prototype");
                assert(st.file.name === "report.txt", "history file name");
                assert(st.file.lastModified === 1700000123456, "history file lastModified");
                assert(await st.file.text() === "file-ok", "history file text");
                const bigStr = await st.big.text();
                assert(bigStr.length === 70 * 1024 && bigStr[0] === "B" && bigStr.endsWith("B"), "history big promoted text");
                assert(await st.remoteSlice.text() === "proc-remote", "history remote slice text");
                report("PASS");
            } catch (e) {
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    </script>"#;

    let mut routes = HashMap::new();
    routes.insert("/".to_owned(), Route::ok("text/html", main_page));
    routes.insert("/child".to_owned(), Route::ok("text/html", child_page));
    routes.insert(
        "/shared.js".to_owned(),
        Route::ok("application/javascript", shared_worker),
    );
    routes.insert("/bounce".to_owned(), Route::ok("text/html", bounce_page));
    routes.insert(
        "/restored".to_owned(),
        Route::ok("text/html", restored_page),
    );
    let server = TestServer::start(routes).expect("test server starts");
    let file_path = temp.path.clone();
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        move |partition| {
            partition
                .register_test_blob_file("file", file_path, 4, 17, Some(26), "text/plain")
                .expect("register remote file fixture");
        },
    )
    .expect("testharness reports");
    assert_eq!(result, "PASS");
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        #[expect(
            clippy::disallowed_methods,
            reason = "unique temp profile suffix in integration test"
        )]
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "machopo-blob-idb-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp profile dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths() {
    let profile_dir = TempDir::create("persist");
    let fixture = TempFile::create(b"XXXXremote-idb-fixtureYYYY");

    let worker_script = r#"
        const req = r => new Promise((res, rej) => {
            r.onsuccess = () => res(r.result);
            r.onerror = () => rej(r.error);
        });
        const txDone = tx => new Promise((res, rej) => {
            tx.oncomplete = () => res();
            tx.onerror = () => rej(tx.error);
            tx.onabort = () => rej(tx.error || new Error("tx aborted"));
        });
        (async () => {
            try {
                const open = indexedDB.open("worker-idb-blobs", 1);
                open.onupgradeneeded = () => open.result.createObjectStore("w");
                const db = await req(open);
                const tx = db.transaction("w", "readwrite");
                const f = new File(["worker-payload"], "w.txt", { type: "text/plain", lastModified: 777 });
                tx.objectStore("w").put(f, "k");
                const got = await req(tx.objectStore("w").get("k"));
                await txDone(tx);
                if (!(got instanceof File) || got.name !== "w.txt" || got.lastModified !== 777) {
                    throw new Error("worker file metadata mismatch");
                }
                if (await got.text() !== "worker-payload") {
                    throw new Error("worker file text mismatch");
                }
                db.close();
                self.postMessage("worker-ok");
            } catch (e) {
                self.postMessage("WORKER_FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    "#;

    let write_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        const req = r => new Promise((res, rej) => {
            r.onsuccess = () => res(r.result);
            r.onerror = () => rej(r.error);
        });
        const txDone = tx => new Promise((res, rej) => {
            tx.oncomplete = () => res();
            tx.onerror = () => rej(tx.error);
            tx.onabort = () => rej(tx.error || new Error("tx aborted"));
        });
        const readAsText = blob => new Promise((res, rej) => {
            const fr = new FileReader();
            fr.onload = () => res(fr.result);
            fr.onerror = () => rej(fr.error);
            fr.readAsText(blob);
        });
        (async () => {
            try {
                const remote = await testRunner.createTestRemoteBlob("file");
                const open1 = indexedDB.open("persist-db", 1);
                open1.onupgradeneeded = () => {
                    const db = open1.result;
                    db.createObjectStore("items");
                    const kp = db.createObjectStore("kp");
                    kp.createIndex("by_size", "size");
                    kp.createIndex("by_type", "type");
                    kp.createIndex("by_name", "name");
                    kp.createIndex("by_lm", "lastModified");
                    kp.createIndex("by_extra", "extra");
                };
                const db = await req(open1);

                const small = new Blob(["hello-idb"], { type: "text/plain" });
                const file = new File(["file-body"], "doc.txt", {
                    type: "text/markdown",
                    lastModified: 1700000555666,
                });
                const empty = new Blob([], { type: "application/x-empty" });
                const bigText = "M".repeat(100 * 1024);
                const big = new Blob([bigText], { type: "text/plain" });

                const tx1 = db.transaction("items", "readwrite");
                const store1 = tx1.objectStore("items");
                store1.put(small, "small");
                store1.put(file, "file");
                store1.put(empty, "empty");
                store1.put([small, small], "pair");
                store1.put(big, "big");
                store1.put(remote, "remote");
                store1.put({ label: "initial" }, "cursor-key");
                // Self-copy a multi-chunk (>64 KiB) uncommitted IDB blob in the same tx.
                const fetchedBig = await req(store1.get("big"));
                store1.put(fetchedBig, "big-copy");
                await txDone(tx1);

                // Delete original "big" and update "cursor-key" via cursor.update().
                const tx2 = db.transaction("items", "readwrite");
                const store2 = tx2.objectStore("items");
                store2.delete("big");
                const cursor = await req(store2.openCursor(IDBKeyRange.only("cursor-key")));
                assert(cursor !== null, "cursor found");
                cursor.update(new File(["cursor-file"], "cur.txt", { type: "text/plain", lastModified: 321 }));
                await txDone(tx2);

                // Key paths on Blob.{size,type} and File.{name,lastModified} with expando stripping.
                const kpBlob = new Blob(["12345"], { type: "text/csv" });
                kpBlob.extra = "stripped";
                const kpFile = new File(["abcdef"], "alpha.txt", { type: "text/plain", lastModified: 987654 });
                kpFile.extra = "stripped";
                const tx3 = db.transaction("kp", "readwrite");
                const kpStore = tx3.objectStore("kp");
                kpStore.put(kpBlob, "b");
                kpStore.put(kpFile, "f");
                assert(await req(kpStore.index("by_size").getKey(5)) === "b", "Blob.size index");
                assert(await req(kpStore.index("by_type").getKey("text/csv")) === "b", "Blob.type index");
                assert(await req(kpStore.index("by_name").getKey("alpha.txt")) === "f", "File.name index");
                assert(await req(kpStore.index("by_lm").getKey(987654)) === "f", "File.lastModified index");
                assert(await req(kpStore.index("by_extra").count()) === 0, "expando stripped before keypath eval");
                assert(await req(kpStore.index("by_name").count()) === 1, "Blob has no name keypath");
                assert(await req(kpStore.index("by_lm").count()) === 1, "Blob has no lastModified keypath");
                await txDone(tx3);

                // Write a remote blob and call db.close() synchronously without awaiting commit first.
                const txClose = db.transaction("items", "readwrite");
                txClose.objectStore("items").put(remote, "after-close");
                const closeCommitted = txDone(txClose);
                db.close();
                await closeCommitted;

                // Upgrade to v2 to exercise async metadata-only index backfill over stored blobs.
                const open2 = indexedDB.open("persist-db", 2);
                open2.onupgradeneeded = () => {
                    const s = open2.transaction.objectStore("items");
                    s.createIndex("backfill_name", "name");
                };
                const db2 = await req(open2);
                const txCheck = db2.transaction("items", "readonly");
                assert(await req(txCheck.objectStore("items").index("backfill_name").getKey("doc.txt")) === "file", "v2 backfill File.name");
                assert(await req(txCheck.objectStore("items").index("backfill_name").getKey("cur.txt")) === "cursor-key", "v2 backfill cursor File.name");
                await txDone(txCheck);
                db2.close();

                // Held blob remains readable across delete, clear, deleteObjectStore, and deleteDatabase.
                const ephOpen = indexedDB.open("ephemeral-db", 1);
                ephOpen.onupgradeneeded = () => ephOpen.result.createObjectStore("s");
                const eph = await req(ephOpen);
                const etx1 = eph.transaction("s", "readwrite");
                etx1.objectStore("s").put(new File(["survives-delete"], "gone.txt", { type: "text/plain" }), 1);
                etx1.objectStore("s").put(new Blob(["survives-clear"], { type: "text/plain" }), 2);
                await txDone(etx1);

                const etx2 = eph.transaction("s", "readonly");
                const held1 = await req(etx2.objectStore("s").get(1));
                const held2 = await req(etx2.objectStore("s").get(2));
                await txDone(etx2);

                const etx3 = eph.transaction("s", "readwrite");
                etx3.objectStore("s").delete(1);
                etx3.objectStore("s").clear();
                await txDone(etx3);
                eph.close();

                const ephDropStore = indexedDB.open("ephemeral-db", 2);
                ephDropStore.onupgradeneeded = () => ephDropStore.result.deleteObjectStore("s");
                (await req(ephDropStore)).close();
                await req(indexedDB.deleteDatabase("ephemeral-db"));

                assert(await readAsText(held1) === "survives-delete", "held1 FileReader after deleteDatabase");
                assert(await held2.text() === "survives-clear", "held2 text after deleteDatabase");
                const up = await fetch("/upload-idb", { method: "POST", body: held1 });
                assert(up.status === 200, "upload held1 status");

                // Dedicated worker round-trip.
                const workerResult = await new Promise((resolve, reject) => {
                    const w = new Worker("/worker.js");
                    w.onmessage = e => resolve(e.data);
                    w.onerror = e => reject(new Error(e.message || "worker error"));
                });
                assert(workerResult === "worker-ok", workerResult);

                report("PASS");
            } catch (e) {
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    </script>"#;

    let read_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        const assert = (c, m) => { if (!c) throw new Error(m || "assertion failed"); };
        const req = r => new Promise((res, rej) => {
            r.onsuccess = () => res(r.result);
            r.onerror = () => rej(r.error);
        });
        const readAsText = blob => new Promise((res, rej) => {
            const fr = new FileReader();
            fr.onload = () => res(fr.result);
            fr.onerror = () => rej(fr.error);
            fr.readAsText(blob);
        });
        (async () => {
            try {
                const db = await req(indexedDB.open("persist-db", 2));
                const tx = db.transaction("items", "readonly");
                const s = tx.objectStore("items");
                const small = await req(s.get("small"));
                const file = await req(s.get("file"));
                const empty = await req(s.get("empty"));
                const pair = await req(s.get("pair"));
                const missingBig = await req(s.get("big"));
                const bigCopy = await req(s.get("big-copy"));
                const remote = await req(s.get("remote"));
                const cursorFile = await req(s.get("cursor-key"));
                const afterClose = await req(s.get("after-close"));
                const backfillKey = await req(s.index("backfill_name").getKey("doc.txt"));

                assert(small instanceof Blob && !(small instanceof File), "small prototype");
                assert(small.type === "text/plain" && await small.text() === "hello-idb", "small text");
                assert(file instanceof File && file.name === "doc.txt", "file name");
                assert(file.type === "text/markdown" && file.lastModified === 1700000555666, "file meta");
                assert(await readAsText(file) === "file-body", "file FileReader");
                assert(empty instanceof Blob && empty.size === 0 && empty.type === "application/x-empty", "empty meta");
                assert(await empty.text() === "", "empty text");
                assert(pair[0] === pair[1] && await pair[0].text() === "hello-idb", "pair identity across reopen");
                assert(missingBig === undefined, "deleted big stays gone");
                const bigStr = await bigCopy.text();
                assert(bigStr.length === 100 * 1024 && bigStr[0] === "M" && bigStr.endsWith("M"), "bigCopy persisted");
                const url = URL.createObjectURL(remote);
                const fetched = await fetch(url);
                assert(fetched.status === 200 && await fetched.text() === "remote-idb-fixture", "remote blob URL fetch");
                URL.revokeObjectURL(url);
                assert(cursorFile instanceof File && cursorFile.name === "cur.txt" && await cursorFile.text() === "cursor-file", "cursor updated file");
                assert(await afterClose.text() === "remote-idb-fixture", "after-close remote write committed");
                assert(backfillKey === "file", "backfill index persisted");
                db.close();
                report("PASS");
            } catch (e) {
                report("FAIL: " + (e && e.stack ? e.stack : e));
            }
        })();
    </script>"#;

    let mut routes = HashMap::new();
    routes.insert("/write".to_owned(), Route::ok("text/html", write_page));
    routes.insert("/read".to_owned(), Route::ok("text/html", read_page));
    routes.insert(
        "/worker.js".to_owned(),
        Route::ok("application/javascript", worker_script),
    );
    routes.insert("/upload-idb".to_owned(), Route::ok("text/plain", "ok"));
    let server = TestServer::start(routes).expect("test server starts");

    let file_path = fixture.path.clone();
    let profile1 = browser::Profile::open(&profile_dir.path).expect("open profile 1");
    let res1 = headless::run_testharness_in_profile(
        &profile1,
        &server.url("/write"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        move |partition| {
            partition
                .register_test_blob_file("file", file_path, 4, 18, Some(26), "text/plain")
                .expect("register remote file fixture");
        },
    )
    .expect("write session reports");
    assert_eq!(res1, "PASS");
    drop(profile1);

    let profile2 = browser::Profile::open(&profile_dir.path).expect("open profile 2");
    let res2 = headless::run_testharness_in_profile(
        &profile2,
        &server.url("/read"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        |_| {},
    )
    .expect("read session reports");
    assert_eq!(res2, "PASS");

    let requests = server.requests();
    let upload = requests
        .iter()
        .find(|r| r.target == "/upload-idb")
        .expect("missing POST to /upload-idb");
    assert_eq!(upload.body, b"survives-delete");
}

#[test]
fn blob_stream_and_text_stream_multi_process() {
    let mut payload = vec![b'a'; 140_000];
    payload[0..3].copy_from_slice(&[0xef, 0xbb, 0xbf]);
    // Straddle the 64 KiB pipe chunk boundary with a 4-byte UTF-8 sequence.
    payload[65_534..65_538].copy_from_slice("\u{1f600}".as_bytes());
    payload[65_538..65_540].copy_from_slice(b"bc");
    let large_file = TempFile::create(&payload);
    let mutating_file = TempFile::create(b"0123456789abcdef");
    let mutating_path_for_thread = mutating_file.path.clone();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind truncate barrier");
    let barrier_addr = listener.local_addr().expect("barrier addr");
    let barrier_thread = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            drain_http_head(&mut stream);
            std::fs::write(&mutating_path_for_thread, b"short").expect("truncate file");
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\nok",
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    let shared_check = r#"
        async function verifyRemote(large, assert) {
            assert(large.size === 140000, "large size");
            const def = large.stream().getReader();
            let total = 0;
            let chunks = 0;
            while (true) {
                const { done, value } = await def.read();
                if (done) break;
                assert(value instanceof Uint8Array, "chunk is Uint8Array");
                chunks++;
                total += value.byteLength;
            }
            assert(total === 140000 && chunks >= 3, "default total/chunks: " + total + "/" + chunks);

            const byob = large.stream().getReader({ mode: "byob" });
            let byobTotal = 0;
            let buf = new ArrayBuffer(50000);
            while (true) {
                const { done, value } = await byob.read(new Uint8Array(buf));
                if (done) break;
                byobTotal += value.byteLength;
                buf = value.buffer;
            }
            assert(byobTotal === 140000, "byob total: " + byobTotal);

            const tr = large.textStream().getReader();
            let text = "";
            while (true) {
                const { done, value } = await tr.read();
                if (done) break;
                assert(typeof value === "string" && value.length > 0, "non-empty string chunk");
                text += value;
            }
            assert(text.length === 139995, "decoded UTF-16 length: " + text.length);
            assert(text.slice(65531, 65535) === "\u{1f600}bc", "boundary emoji mismatch");

            const cancelReader = large.stream().getReader();
            const first = await cancelReader.read();
            assert(!first.done && first.value.byteLength > 0, "first chunk before cancel");
            await cancelReader.cancel("done");
        }
    "#;

    let worker_script = format!(
        r#"{shared_check}
        (async () => {{
            try {{
                const assert = (c, m) => {{ if (!c) throw new Error("worker: " + m); }};
                const large = await self.testRunner.createTestRemoteBlob("large");
                await verifyRemote(large, assert);
                self.postMessage("worker-ok");
            }} catch (e) {{
                self.postMessage("ERR:" + e);
            }}
        }})();"#
    );

    let page = format!(
        r#"<!DOCTYPE html><script>
        {shared_check}
        const assert = (c, m) => {{ if (!c) throw new Error("window: " + m); }};
        (async () => {{
            try {{
                const large = await testRunner.createTestRemoteBlob("large");
                await verifyRemote(large, assert);

                const workerMsg = await new Promise((resolve, reject) => {{
                    const w = new Worker("/worker.js");
                    w.onmessage = e => resolve(e.data);
                    w.onerror = e => reject(new Error(e.message || "worker error"));
                }});
                assert(workerMsg === "worker-ok", workerMsg);

                const mut = await testRunner.createTestRemoteBlob("mutating");
                const barrier = await fetch("http://127.0.0.1:{}/truncate");
                assert(await barrier.text() === "ok", "truncate barrier");

                let streamErr = null;
                try {{ await mut.stream().getReader().read(); }} catch (e) {{ streamErr = e; }}
                assert(streamErr && streamErr.name === "NotReadableError", "streamErr: " + streamErr);

                let textErr = null;
                try {{ await mut.textStream().getReader().read(); }} catch (e) {{ textErr = e; }}
                assert(textErr && textErr.name === "NotReadableError", "textErr: " + textErr);

                testRunner.reportHarnessResults("PASS");
            }} catch (e) {{
                testRunner.reportHarnessResults("FAIL:" + e);
            }}
        }})();
        </script>"#,
        barrier_addr.port()
    );

    let mut routes = HashMap::new();
    routes.insert("/".to_owned(), Route::ok("text/html", page));
    routes.insert(
        "/worker.js".to_owned(),
        Route::ok("application/javascript", worker_script),
    );
    let server = TestServer::start(routes).expect("test server starts");
    let large_path = large_file.path.clone();
    let mut_path = mutating_file.path.clone();
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        move |partition| {
            partition
                .register_test_blob_file(
                    "large",
                    large_path,
                    0,
                    140_000,
                    Some(140_000),
                    "text/plain; charset=iso-8859-1",
                )
                .expect("register large file fixture");
            partition
                .register_test_blob_file("mutating", mut_path, 0, 16, Some(16), "text/plain")
                .expect("register mutating file fixture");
        },
    )
    .expect("testharness reports");
    let _ = barrier_thread.join();
    assert_eq!(result, "PASS");
}

/// Cross-origin redirects on `history.back()`, subsequent reload, and
/// `history.forward()` to a `pushState` sibling must never expose the prior
/// site's `history.state`, `scrollRestoration`, or `Blob` capabilities to the
/// new site's renderer process.
#[test]
fn cross_origin_redirect_does_not_leak_history_state_or_blobs() {
    let bounce_page = r#"<!DOCTYPE html><script>
        if (history.length !== 3) {
            testRunner.reportHarnessResults("FAIL:bounce expected history.length=3, got " + history.length);
        } else {
            history.go(-2);
        }
    </script>"#;
    let landed_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        try {
            if (history.state !== null) {
                report("FAIL:landed state leaked: " + JSON.stringify(history.state));
            } else if (history.scrollRestoration !== "auto") {
                report("FAIL:landed scrollRestoration leaked: " + history.scrollRestoration);
            } else if (!sessionStorage.getItem("step")) {
                sessionStorage.setItem("step", "reloaded");
                location.reload();
            } else if (sessionStorage.getItem("step") === "reloaded") {
                sessionStorage.setItem("step", "forwarded");
                history.forward();
            } else {
                report("FAIL:unexpected landed step " + sessionStorage.getItem("step"));
            }
        } catch (e) {
            report("FAIL:landed exception " + e);
        }
    </script>"#;
    let sibling_landed_page = r#"<!DOCTYPE html><script>
        const report = t => testRunner.reportHarnessResults(String(t));
        if (history.state !== null) {
            report("FAIL:sibling state leaked: " + JSON.stringify(history.state));
        } else if (history.scrollRestoration !== "auto") {
            report("FAIL:sibling scrollRestoration leaked: " + history.scrollRestoration);
        } else {
            report("PASS");
        }
    </script>"#;

    let mut routes_b = HashMap::new();
    routes_b.insert(
        "/bounce".to_owned(),
        Route::ok("text/html", bounce_page).with_header("Cache-Control", "no-store"),
    );
    routes_b.insert(
        "/landed".to_owned(),
        Route::ok("text/html", landed_page).with_header("Cache-Control", "no-store"),
    );
    routes_b.insert(
        "/sibling-landed".to_owned(),
        Route::ok("text/html", sibling_landed_page).with_header("Cache-Control", "no-store"),
    );
    let server_b = TestServer::start(routes_b).expect("server_b starts");
    let site_b_bounce = server_b.url("/bounce").replace("127.0.0.1", "localhost");
    let site_b_landed = server_b.url("/landed").replace("127.0.0.1", "localhost");
    let site_b_sibling = server_b
        .url("/sibling-landed")
        .replace("127.0.0.1", "localhost");

    let start_page = format!(
        r#"<!DOCTYPE html><script>
        addEventListener("load", () => setTimeout(async () => {{
            try {{
                const small = new Blob(["secret-inline"], {{ type: "text/plain" }});
                const remote = await testRunner.createTestRemoteBlob("secret");
                history.scrollRestoration = "manual";
                history.replaceState({{ tag: "start", small, remote }}, "", "/start");
                history.pushState({{ tag: "sibling", small, remote }}, "", "/sibling");
                location.href = {site_b_bounce:?};
            }} catch (e) {{
                testRunner.reportHarnessResults("FAIL:start " + e);
            }}
        }}, 0));
    </script>"#
    );

    let mut routes_a = HashMap::new();
    routes_a.insert(
        "/start".to_owned(),
        Route::ok("text/html", start_page)
            .with_header("Cache-Control", "no-store")
            .then(Route::redirect(302, &site_b_landed).with_header("Cache-Control", "no-store")),
    );
    routes_a.insert(
        "/sibling".to_owned(),
        Route::redirect(302, &site_b_sibling).with_header("Cache-Control", "no-store"),
    );
    let server_a = TestServer::start(routes_a).expect("server_a starts");

    let result = headless::run_testharness_with_partition(
        &server_a.url("/start"),
        Duration::from_secs(30),
        Default::default(),
        Some(multi_process()),
        |partition| {
            partition
                .register_test_blob_bytes("secret", b"top-secret-remote".as_slice(), "text/plain")
                .expect("register secret blob");
        },
    )
    .expect("testharness reports");
    assert_eq!(result, "PASS");
}
