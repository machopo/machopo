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

fn multi_process() -> RendererLauncher {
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
            let mut buf = [0_u8; 512];
            let _ = stream.read(&mut buf);
            std::fs::write(&truncate_path, b"tiny").expect("truncate fixture file");
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\nok",
            );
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
                try {{ await fetch(url); }} catch (_) {{ urlFailed = true; }}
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
