//! Multi-process end-to-end tests for WHATWG `BroadcastChannel` across
//! `Window`, `DedicatedWorker`, `SharedWorker`, opaque origins (`data:` +
//! `blob:` worker, `sandbox`), multiple tabs, and third-party storage
//! partitioning (including A->B->A cross-site ancestor isolation).

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use browser::{
    ChildProcess, ContentsEvent, HostMappingRules, NetworkContextParams, NewWindowParams, Profile,
    RenderProcessHosts, RendererFlags, RendererLauncher, StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use net::test_server::{Route, TestServer};
use protocol::TabId;
use protocol::viz::VizHostMsg;
use protocol::viz::VizMsg;
use shell::browser_view::{BrowserView, TabFactory};
use shell::headless;
use shell::omnibox::Clipboard;
use viz::BeginFrameSource;

const TIMEOUT: Duration = Duration::from_secs(30);

fn http_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("http test server")
}

fn multi_process() -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            ChildProcess::new(command)
        }),
        wasm_engine: false,
    }
}

fn isolated_route(content_type: &str, body: impl Into<Vec<u8>>) -> Route {
    Route::ok(content_type, body)
        .with_header("Cross-Origin-Opener-Policy", "same-origin")
        .with_header("Cross-Origin-Embedder-Policy", "require-corp")
        .with_header("Cross-Origin-Resource-Policy", "same-origin")
}

#[test]
fn window_dedicated_worker_and_shared_worker_ordering_blobs_bitmaps_and_sab() {
    let dw_js = r#"
        const bc = new BroadcastChannel('bus');
        bc.onmessage = async (e) => {
            if (e.data && e.data.kind === 'rich') {
                const buf = new Uint8Array(await e.data.blob.arrayBuffer());
                const oc = new OffscreenCanvas(2, 2);
                const ctx = oc.getContext('2d');
                ctx.drawImage(e.data.bmp, 0, 0);
                const px = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
                bc.postMessage({
                    kind: 'dw-rich-ok',
                    originOk: e.origin === location.origin,
                    size: buf.length,
                    first: buf[0],
                    last: buf[buf.length - 1],
                    bmpSize: e.data.bmp.width + 'x' + e.data.bmp.height,
                    px,
                });
            } else if (e.data && e.data.kind === 'sab') {
                const view = new Int32Array(e.data.sab);
                const read0 = view[0];
                view[1] = 456;
                bc.postMessage({ kind: 'dw-sab-ok', read0 });
            }
        };
        bc.onmessageerror = () => bc.postMessage({ kind: 'dw-unexpected-err' });
        bc.postMessage({ kind: 'dw-up' });
    "#;

    let sw_js = r#"
        const bc = new BroadcastChannel('bus');
        bc.onmessage = async (e) => {
            if (e.data && e.data.kind === 'rich') {
                const buf = new Uint8Array(await e.data.blob.arrayBuffer());
                const oc = new OffscreenCanvas(2, 2);
                const ctx = oc.getContext('2d');
                ctx.drawImage(e.data.bmp, 0, 0);
                const px = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
                bc.postMessage({
                    kind: 'sw-rich-ok',
                    originOk: e.origin === location.origin,
                    size: buf.length,
                    first: buf[0],
                    last: buf[buf.length - 1],
                    bmpSize: e.data.bmp.width + 'x' + e.data.bmp.height,
                    px,
                });
            } else if (e.data && e.data.kind === 'sab') {
                bc.postMessage({ kind: 'sw-unexpected-sab-msg' });
            }
        };
        bc.onmessageerror = (e) => {
            bc.postMessage({
                kind: 'sw-sab-err',
                nullData: e.data === null,
                originOk: e.origin === location.origin,
            });
        };
        bc.postMessage({ kind: 'sw-up' });
        onconnect = (ev) => {
            ev.ports[0].start();
        };
    "#;

    let page = r#"<!DOCTYPE html>
<canvas id="c" width="2" height="2"></canvas>
<script>
(async () => {
    const out = [];
    out.push('coi=' + self.crossOriginIsolated);

    // 1. Creation-order delivery and self-exclusion inside one window.
    const order = [];
    const o1 = new BroadcastChannel('order');
    const o2 = new BroadcastChannel('order');
    const o3 = new BroadcastChannel('order');
    await new Promise((resolve) => {
        o1.onmessage = (e) => { order.push('o1:' + e.data + ':' + (e.origin === location.origin)); };
        o2.onmessage = () => { order.push('o2-self!'); };
        o3.onmessage = (e) => { order.push('o3:' + e.data); resolve(); };
        o2.postMessage('seq');
    });
    o1.close(); o2.close(); o3.close();
    out.push('order=' + order.join(','));

    // 2. Window <-> DedicatedWorker (same process & agent cluster) +
    //    SharedWorker (separate process & agent cluster).
    const bc = new BroadcastChannel('bus');
    const peer = new BroadcastChannel('bus');
    let peerSawSab = false;
    peer.onmessage = (e) => {
        if (e.data && e.data.kind === 'sab') {
            peerSawSab = new Int32Array(e.data.sab)[0] === 123;
        }
    };

    const got = {};
    let waiters = [];
    const waitFor = (kind) => {
        if (got[kind]) return Promise.resolve(got[kind]);
        return new Promise((resolve) => waiters.push({ kind, resolve }));
    };
    bc.onmessage = (e) => {
        const d = e.data;
        if (!d || !d.kind) return;
        got[d.kind] = d;
        const left = [];
        for (const w of waiters) {
            if (w.kind === d.kind) w.resolve(d);
            else left.push(w);
        }
        waiters = left;
    };

    const dw = new Worker('/dw.js');
    const sw = new SharedWorker('/sw.js');
    sw.port.start();

    // Waiting for `dw-up` and `sw-up` over `BroadcastChannel` guarantees
    // both workers have registered on the browser broker before we broadcast.
    await Promise.all([waitFor('dw-up'), waitFor('sw-up')]);

    // 3. Large Blob (> 64 KiB, exercising Host blob grants) + cloned ImageBitmap.
    const raw = new Uint8Array(70000);
    raw.fill(0x5a);
    raw[0] = 0x11;
    raw[raw.length - 1] = 0xee;
    const blob = new Blob([raw], { type: 'application/octet-stream' });
    const canvas = document.getElementById('c');
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = 'rgba(10, 20, 30, 1)';
    ctx.fillRect(0, 0, 2, 2);
    const bmp = await createImageBitmap(canvas);

    bc.postMessage({ kind: 'rich', blob, bmp });
    const [dwRich, swRich] = await Promise.all([waitFor('dw-rich-ok'), waitFor('sw-rich-ok')]);
    out.push(
        'dwRich=' + [dwRich.originOk, dwRich.size, dwRich.first, dwRich.last, dwRich.bmpSize, dwRich.px].join(':')
    );
    out.push(
        'swRich=' + [swRich.originOk, swRich.size, swRich.first, swRich.last, swRich.bmpSize, swRich.px].join(':')
    );

    // 4. SharedArrayBuffer: succeeds for same-window peer & DedicatedWorker,
    //    fires `messageerror` for cross-process SharedWorker.
    const sab = new SharedArrayBuffer(8);
    const view = new Int32Array(sab);
    view[0] = 123;
    bc.postMessage({ kind: 'sab', sab });
    const [dwSab, swErr] = await Promise.all([waitFor('dw-sab-ok'), waitFor('sw-sab-err')]);
    out.push('sab=' + [peerSawSab, dwSab.read0, view[1], swErr.nullData, swErr.originOk].join(':'));

    bc.close(); peer.close(); dw.terminate();
    testRunner.reportHarnessResults(out.join(' | '));
})();
</script>"#;

    let server = http_server(&[
        ("/", isolated_route("text/html; charset=utf-8", page)),
        ("/dw.js", isolated_route("application/javascript", dw_js)),
        ("/sw.js", isolated_route("application/javascript", sw_js)),
    ]);

    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        TIMEOUT,
        NetworkContextParams::default(),
        Some(multi_process()),
        |_| {},
    )
    .expect("testharness report");

    assert_eq!(
        result,
        "coi=true | order=o1:seq:true,o3:seq | dwRich=true:70000:17:238:2x2:10,20,30,255 | swRich=true:70000:17:238:2x2:10,20,30,255 | sab=true:123:456:true:true"
    );
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[test]
fn opaque_data_iframe_and_blob_worker_inherit_same_opaque_origin_and_isolate_siblings() {
    // `data:` iframe A spawns a `blob:` DedicatedWorker; both must share the
    // exact same opaque `StorageKey` (receiving `e.origin === 'null'`) while
    // remaining isolated from the top-level document, sibling `data:` iframe B,
    // and sandboxed iframe C.
    let iframe_a_html = r#"<!DOCTYPE html><script>
        const bc = new BroadcastChannel('opaque-ch');
        const workerSrc = `
            const wbc = new BroadcastChannel('opaque-ch');
            wbc.onmessage = (e) => {
                if (e.data === 'ping-worker') {
                    wbc.postMessage('pong-worker:' + e.origin);
                } else {
                    wbc.postMessage('LEAK-WORKER:' + e.data);
                }
            };
            wbc.postMessage('worker-ready');
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], { type: 'application/javascript' }));
        const w = new Worker(url);
        bc.onmessage = (e) => {
            if (e.data === 'worker-ready') {
                if (e.origin !== 'null') {
                    parent.postMessage('A-BAD-ORIGIN:' + e.origin, '*');
                    return;
                }
                bc.postMessage('ping-worker');
            } else if (e.data === 'pong-worker:null') {
                if (e.origin !== 'null') {
                    parent.postMessage('A-BAD-ORIGIN2:' + e.origin, '*');
                    return;
                }
                bc.close();
                w.terminate();
                parent.postMessage('A-OK', '*');
            } else {
                parent.postMessage('A-LEAK:' + e.data, '*');
            }
        };
    </script>"#;

    let iframe_b_html = r#"<!DOCTYPE html><script>
        const b1 = new BroadcastChannel('opaque-ch');
        const b2 = new BroadcastChannel('opaque-ch');
        let leaks = [];
        b1.onmessage = (e) => leaks.push(e.data);
        b2.onmessage = (e) => {
            if (e.data === 'b-sentinel') {
                parent.postMessage(leaks.length === 0 && e.origin === 'null' ? 'B-OK' : 'B-BAD:' + leaks.join(',') + ':' + e.origin, '*');
                b1.close(); b2.close();
            } else {
                leaks.push(e.data);
            }
        };
        window.addEventListener('message', (ev) => {
            if (ev.data === 'flush-b') b1.postMessage('b-sentinel');
        });
        parent.postMessage('B-READY', '*');
    </script>"#;

    let sandbox_c_html = r#"<!DOCTYPE html><script>
        const c1 = new BroadcastChannel('opaque-ch');
        const c2 = new BroadcastChannel('opaque-ch');
        let leaks = [];
        c1.onmessage = (e) => leaks.push(e.data);
        c2.onmessage = (e) => {
            if (e.data === 'c-sentinel') {
                parent.postMessage(leaks.length === 0 && e.origin === 'null' ? 'C-OK' : 'C-BAD:' + leaks.join(',') + ':' + e.origin, '*');
                c1.close(); c2.close();
            } else {
                leaks.push(e.data);
            }
        };
        window.addEventListener('message', (ev) => {
            if (ev.data === 'flush-c') c1.postMessage('c-sentinel');
        });
        parent.postMessage('C-READY', '*');
    </script>"#;

    let iframe_a_url = format!(
        "data:text/html;charset=utf-8,{}",
        percent_encode(iframe_a_html)
    );
    let iframe_b_url = format!(
        "data:text/html;charset=utf-8,{}",
        percent_encode(iframe_b_html)
    );

    let page = format!(
        r#"<!DOCTYPE html><body><script>
        const top1 = new BroadcastChannel('opaque-ch');
        const top2 = new BroadcastChannel('opaque-ch');
        const topLeaks = [];
        top1.onmessage = (e) => topLeaks.push(e.data);

        const state = {{ bReady: false, cReady: false, aDone: null, bDone: null, cDone: null }};
        const ifrB = document.createElement('iframe');
        const ifrC = document.createElement('iframe');

        function maybeFlush() {{
            if (state.bReady && state.cReady && state.aDone && !state.flushed) {{
                state.flushed = true;
                top1.postMessage('from-top');
                ifrB.contentWindow.postMessage('flush-b', '*');
                ifrC.contentWindow.postMessage('flush-c', '*');
            }}
        }}

        function maybeFinish() {{
            if (state.aDone && state.bDone && state.cDone && !state.finished) {{
                state.finished = true;
                top2.onmessage = (e) => {{
                    if (e.data === 'top-sentinel') {{
                        testRunner.reportHarnessResults([
                            state.aDone,
                            state.bDone,
                            state.cDone,
                            topLeaks.length === 0 ? 'TOP-OK' : 'TOP-LEAK:' + topLeaks.join(','),
                        ].join(' | '));
                    }} else if (e.data !== 'from-top') {{
                        topLeaks.push(e.data);
                    }}
                }};
                top1.postMessage('top-sentinel');
            }}
        }}

        window.onmessage = (e) => {{
            if (e.data === 'B-READY') {{ state.bReady = true; maybeFlush(); }}
            else if (e.data === 'C-READY') {{ state.cReady = true; maybeFlush(); }}
            else if (String(e.data).startsWith('A-')) {{ state.aDone = e.data; maybeFlush(); maybeFinish(); }}
            else if (String(e.data).startsWith('B-')) {{ state.bDone = e.data; maybeFinish(); }}
            else if (String(e.data).startsWith('C-')) {{ state.cDone = e.data; maybeFinish(); }}
        }};

        ifrB.src = {iframe_b_url:?};
        ifrC.sandbox = 'allow-scripts';
        ifrC.src = '/sandbox-c';
        document.body.appendChild(ifrB);
        document.body.appendChild(ifrC);

        const ifrA = document.createElement('iframe');
        ifrA.src = {iframe_a_url:?};
        document.body.appendChild(ifrA);
        </script></body>"#
    );

    let server = http_server(&[
        ("/", Route::ok("text/html; charset=utf-8", page)),
        (
            "/sandbox-c",
            Route::ok("text/html; charset=utf-8", sandbox_c_html),
        ),
    ]);

    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        TIMEOUT,
        NetworkContextParams::default(),
        Some(multi_process()),
        |_| {},
    )
    .expect("testharness report");

    assert_eq!(result, "A-OK | B-OK | C-OK | TOP-OK");
}

struct NoClipboard;

impl Clipboard for NoClipboard {
    fn read(&mut self) -> Option<String> {
        None
    }
    fn write(&mut self, _: &str) {}
}

struct TestTabs {
    launcher: RendererLauncher,
    flags: RendererFlags,
    viz: Sender<VizMsg>,
    host: Sender<(Option<TabId>, ContentsEvent)>,
    partition: StoragePartition,
}

impl TabFactory for TestTabs {
    fn create(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
    ) -> Result<WebContents, String> {
        let host = self.host.clone();
        let contents = WebContents::new(
            tab,
            hosts,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            self.partition.clone(),
            Box::new(move |tab, ev| {
                let _ = host.send((tab, ev));
            }),
        )
        .map_err(|e| format!("failed to start renderer: {e}"))?;
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
        ));
        Ok(contents)
    }

    fn create_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &NewWindowParams,
    ) -> Result<(WebContents, u64), String> {
        let host = self.host.clone();
        let (contents, initial_loader) = WebContents::new_window_in(
            hosts,
            tab,
            opener,
            params,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            Box::new(move |tab, ev| {
                let _ = host.send((tab, ev));
            }),
        )
        .ok_or_else(|| "opener renderer is gone".to_owned())?;
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
        ));
        Ok((contents, initial_loader))
    }

    fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
        let sink = contents.frame_sink_id();
        contents.shutdown(hosts);
        let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
    }
}

struct MultiTabHarness {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: crate::site_per_process::CheckedByViz,
    begin_frames: BeginFrameSource,
    clients: HashMap<protocol::viz::FrameSinkId, protocol::viz::FrameSinkClient>,
    /// Where what Viz tells the browser reaches the tabs\' events.
    viz_host: Sender<(Option<TabId>, ContentsEvent)>,
    frame_time: f64,
}

impl MultiTabHarness {
    fn start(host_rules: &str) -> Self {
        let (viz_tx, viz) = unbounded::<VizMsg>();
        let (host_tx, host) = unbounded();
        let viz_host = host_tx.clone();
        let viz = crate::site_per_process::CheckedByViz::new(viz, viz_host.clone());
        let partition = StoragePartition::new(
            &Profile::in_memory(),
            NetworkContextParams {
                user_agent: browser::user_agent(),
                host_resolver_rules: HostMappingRules::parse(host_rules).expect("host rules"),
                ..Default::default()
            },
        )
        .expect("storage starts");
        let flags = RendererFlags {
            test_fonts: true,
            web_tests: false,
            hide_scrollbars: false,
            wait_for_all_pipeline_stages_before_draw: true,
            automation: true,
            user_agent: browser::user_agent(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        };
        let mut hosts = RenderProcessHosts::new();
        let mut factory = TestTabs {
            launcher: multi_process(),
            flags,
            viz: viz_tx.clone(),
            host: host_tx,
            partition,
        };
        let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
        let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
        view.set_tab_factory(Box::new(factory));
        view.resize(Size::new(640, 480), 1.0);
        Self {
            view,
            host,
            viz,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            viz_host,
            frame_time: 0.0,
        }
    }

    fn drain_viz(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, observer) => {
                    let begin_frame = observer.clone();
                    self.begin_frames
                        .add_client(sink, begin_frames_to(begin_frame));
                    self.clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    self.begin_frames.remove_client(sink);
                    self.clients.remove(&sink);
                }
                VizMsg::FrameSink(sink, msg) => {
                    if let protocol::viz::CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = &msg
                        && self.clients.contains_key(&sink)
                    {
                        viz_tells_the_browser(
                            &self.viz_host,
                            [VizHostMsg::FrameTokenChanged(
                                sink,
                                frame.metadata.frame_token,
                                *local_surface_id,
                            )],
                        );
                    }
                    self.begin_frames.did_receive(sink, &msg);
                }
                _ => {}
            }
        }
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
    }

    fn until(&mut self, mut done: impl FnMut(&BrowserView) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(&self.view) {
            self.drain_viz();
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for BrowserView state (tabs={})",
                self.view.tab_count(),
            );
            match self
                .host
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok((tab, event)) => {
                    let _ = self.view.on_contents_event(tab, event);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("host channel closed before condition was met");
                }
            }
        }
    }

    fn title_of(&self, tab: TabId) -> String {
        self.view
            .contents(tab)
            .map(WebContents::title)
            .unwrap_or_default()
            .to_owned()
    }

    fn shutdown(mut self) {
        self.view.shutdown();
    }
}

#[test]
fn multi_tab_punycode_and_third_party_storage_partitioning() {
    let server = http_server(&[
        // Part 1: Two independent tabs on punycode host exchange large Blob + ImageBitmap.
        (
            "/xtab-recv",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>recv-init</title><canvas id="out" width="2" height="2"></canvas><script>
                const bc = new BroadcastChannel('xtab');
                bc.onmessage = async (e) => {
                    if (e.data === 'send-ready') {
                        bc.postMessage('recv-ready');
                        return;
                    }
                    if (e.data && e.data.kind === 'payload') {
                        const bytes = new Uint8Array(await e.data.blob.arrayBuffer());
                        const ctx = document.getElementById('out').getContext('2d');
                        ctx.drawImage(e.data.bmp, 0, 0);
                        const px = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
                        document.title = [
                            'XTAB-OK',
                            e.origin === location.origin,
                            e.origin.includes('xn--bcher-kva.test'),
                            bytes.length,
                            bytes[0],
                            bytes[bytes.length - 1],
                            px,
                        ].join('|');
                    }
                };
                bc.postMessage('recv-ready');
                </script>"#,
            ),
        ),
        (
            "/xtab-send",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>send-init</title><canvas id="src" width="2" height="2"></canvas><script>
                const bc = new BroadcastChannel('xtab');
                let sent = false;
                async function sendOnce() {
                    if (sent) return;
                    sent = true;
                    const raw = new Uint8Array(70000);
                    raw.fill(0x33);
                    raw[0] = 0x22;
                    raw[raw.length - 1] = 0x44;
                    const blob = new Blob([raw], { type: 'application/octet-stream' });
                    const c = document.getElementById('src');
                    const ctx = c.getContext('2d');
                    ctx.fillStyle = 'rgba(40, 50, 60, 1)';
                    ctx.fillRect(0, 0, 2, 2);
                    const bmp = await createImageBitmap(c);
                    bc.postMessage({ kind: 'payload', blob, bmp });
                    document.title = 'XTAB-SENT';
                }
                bc.onmessage = (e) => {
                    if (e.data === 'recv-ready') sendOnce();
                };
                bc.postMessage('send-ready');
                </script>"#,
            ),
        ),
        // Part 2: Third-party storage partitioning (1P vs 3P, cross-top-level-site, and A->B->A).
        // Every participant confirms its `Register` has reached the browser via a
        // same-context barrier before `tab-a` sends `FIRE`, eliminating any race
        // where an unregistered channel could look falsely isolated.
        (
            "/part-node",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><script>
                const tag = location.search.slice(1);
                const bc = new BroadcastChannel('part');
                const peer = new BroadcastChannel('part');
                const seen = [];
                bc.onmessage = (e) => {
                    if (!String(e.data).startsWith('barrier:')) seen.push(e.data);
                };
                const coord = window.opener || window.top;
                let fired = false;
                peer.onmessage = (e) => {
                    if (e.data === 'barrier:reg:' + tag) {
                        coord.postMessage({ type: 'ready', tag }, '*');
                    } else if (e.data === 'barrier:done:' + tag && fired) {
                        seen.sort();
                        coord.postMessage({ type: 'done', tag, seen }, '*');
                        peer.close();
                    }
                };
                window.addEventListener('message', (ev) => {
                    if (ev.data === 'FIRE') {
                        fired = true;
                        bc.postMessage('msg:' + tag);
                    } else if (ev.data === 'FINISH') {
                        bc.postMessage('barrier:done:' + tag);
                    }
                });
                bc.postMessage('barrier:reg:' + tag);
                </script>"#,
            ),
        ),
        (
            "/b-wrap-a",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><body><script>
                const f = document.createElement('iframe');
                f.src = 'http://a.test:' + location.port + '/part-node?aba';
                document.body.appendChild(f);
                </script></body>"#,
            ),
        ),
        (
            "/tab-c",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>tab-c</title><body><script>
                const f = document.createElement('iframe');
                f.src = 'http://b.test:' + location.port + '/part-node?c_b';
                document.body.appendChild(f);
                window.addEventListener('message', (ev) => {
                    if (ev.data === 'FIRE' || ev.data === 'FINISH') {
                        f.contentWindow.postMessage(ev.data, '*');
                    } else if (ev.data && (ev.data.type === 'ready' || ev.data.type === 'done')) {
                        window.opener.postMessage(ev.data, '*');
                    }
                });
                </script></body>"#,
            ),
        ),
        (
            "/tab-a",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>tab-a-init</title><body><script>
                const port = location.port;
                const aBc = new BroadcastChannel('part');
                const aPeer = new BroadcastChannel('part');
                const aSeen = [];
                aBc.onmessage = (e) => {
                    if (!String(e.data).startsWith('barrier:')) aSeen.push(e.data);
                };

                const fB1 = document.createElement('iframe');
                const fB2 = document.createElement('iframe');
                const fAba = document.createElement('iframe');
                fB1.src = 'http://b.test:' + port + '/part-node?b1';
                fB2.src = 'http://b.test:' + port + '/part-node?b2';
                fAba.src = 'http://b.test:' + port + '/b-wrap-a';
                document.body.appendChild(fB1);
                document.body.appendChild(fB2);
                document.body.appendChild(fAba);

                const winB = window.open('http://b.test:' + port + '/part-node?top_b');
                const winC = window.open('http://c.test:' + port + '/tab-c');

                const expected = ['top_a', 'b1', 'b2', 'aba', 'top_b', 'c_b'];
                const ready = new Set();
                const sources = {};
                const results = {};

                function sendAll(cmd) {
                    aBc.postMessage(cmd === 'FIRE' ? 'msg:top_a' : 'barrier:done:top_a');
                    for (const tag of ['b1', 'b2', 'aba', 'top_b', 'c_b']) {
                        sources[tag].postMessage(cmd, '*');
                    }
                }

                aPeer.onmessage = (e) => {
                    if (e.data === 'barrier:reg:top_a') {
                        ready.add('top_a');
                        maybeFire();
                    } else if (e.data === 'barrier:done:top_a') {
                        aSeen.sort();
                        results['top_a'] = aSeen.join(',');
                        maybeFinish();
                        aPeer.close();
                    }
                };

                function maybeFire() {
                    if (ready.size === expected.length) {
                        sendAll('FIRE');
                        // Follow up with FINISH after a short turn so every
                        // cross-process broadcast is already enqueued ahead of
                        // each context's local barrier.
                        setTimeout(() => sendAll('FINISH'), 100);
                    }
                }

                function maybeFinish() {
                    if (Object.keys(results).length === expected.length) {
                        document.title = 'PART-OK|' + expected.map((k) => k + '=' + results[k]).join('|');
                    }
                }

                window.addEventListener('message', (ev) => {
                    const d = ev.data;
                    if (!d || !d.type) return;
                    if (d.type === 'ready') {
                        ready.add(d.tag);
                        sources[d.tag] = d.tag === 'c_b' ? winC : ev.source;
                        maybeFire();
                    } else if (d.type === 'done') {
                        results[d.tag] = d.seen.join(',');
                        maybeFinish();
                    }
                });

                aBc.postMessage('barrier:reg:top_a');
                </script></body>"#,
            ),
        ),
    ]);

    let port = url::Url::parse(&server.url("/"))
        .unwrap()
        .port()
        .expect("server port");

    let mut harness = MultiTabHarness::start("MAP *.test 127.0.0.1");

    // Part 1: Multi-tab cross-process punycode origin + large Blob + ImageBitmap.
    let recv_tab = TabId(0);
    harness
        .view
        .navigate(&format!("http://xn--bcher-kva.test:{port}/xtab-recv"));
    let send_tab = harness
        .view
        .open_tab(&format!("http://xn--bcher-kva.test:{port}/xtab-send"), true)
        .expect("send tab");
    harness.until(|view| {
        let r = view.contents(recv_tab).map(WebContents::title);
        let s = view.contents(send_tab).map(WebContents::title);
        r.is_some_and(|t| t.starts_with("XTAB-OK")) && s == Some("XTAB-SENT")
    });
    assert_eq!(
        harness.title_of(recv_tab),
        "XTAB-OK|true|true|70000|34|68|40,50,60,255"
    );

    // Part 2: Third-party storage partitioning + A->B->A isolation.
    let tab_a = harness
        .view
        .open_tab(&format!("http://a.test:{port}/tab-a"), true)
        .expect("tab a");
    harness.until(|view| {
        view.contents(tab_a)
            .map(WebContents::title)
            .is_some_and(|t| t.starts_with("PART-OK|"))
    });

    // Only `b1` and `b2` share a 3-tuple StorageKey `(b.test, top=a.test, CrossSite)`:
    // - `top_a` `(a.test, top=a.test, SameSite)` is isolated from `aba` `(a.test, top=a.test, CrossSite)`;
    // - `top_b` `(b.test, top=b.test, SameSite)` is isolated from `b1`/`b2` and `c_b`;
    // - `c_b` `(b.test, top=c.test, CrossSite)` is isolated from `b1`/`b2` and `top_b`.
    assert_eq!(
        harness.title_of(tab_a),
        "PART-OK|top_a=|b1=msg:b2|b2=msg:b1|aba=|top_b=|c_b="
    );

    harness.shutdown();
}

/// Another tab's channels of a name, on its main thread and in its worker,
/// each have a broadcast once, its long contents too (they cross apart
/// from the message: in shared memory, or pulled from the sender), though
/// that tab's renderer is sent it once for them all.
#[test]
fn another_tabs_channels_each_have_a_broadcast_once_its_long_contents_too() {
    let server = http_server(&[
        (
            "/many-recv",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>recv-init</title><script>
                const results = {};
                function report(name, seen) {
                    results[name] = seen;
                    if (Object.keys(results).length === 4) {
                        document.title = 'MANY|' + Object.keys(results).sort()
                            .map((k) => k + '=' + results[k]).join('|');
                    }
                }
                for (const name of ['a', 'b', 'c']) {
                    const seen = [];
                    new BroadcastChannel('many').onmessage = (e) => {
                        if (e.data === 'end') {
                            report(name, seen.join(','));
                        } else {
                            const b = e.data;
                            seen.push(b.length + ':' + b[0] + ':' + b[b.length - 1]);
                        }
                    };
                }
                const control = new BroadcastChannel('many-control');
                let workerReady = false;
                const worker = new Worker('/many-worker.js');
                worker.onmessage = (e) => {
                    if (e.data === 'ready') {
                        workerReady = true;
                        control.postMessage('recv-ready');
                    } else {
                        report('w', e.data);
                    }
                };
                control.onmessage = (e) => {
                    if (e.data === 'send-ready' && workerReady) control.postMessage('recv-ready');
                };
                </script>"#,
            ),
        ),
        (
            "/many-worker.js",
            Route::ok(
                "application/javascript",
                r#"
                const seen = [];
                new BroadcastChannel('many').onmessage = (e) => {
                    if (e.data === 'end') {
                        postMessage(seen.join(','));
                    } else {
                        const b = e.data;
                        seen.push(b.length + ':' + b[0] + ':' + b[b.length - 1]);
                    }
                };
                // Its channel is registered once a message from after it
                // came back through the browser.
                const there = new BroadcastChannel('many-barrier');
                new BroadcastChannel('many-barrier').onmessage = () => postMessage('ready');
                there.postMessage('x');
                "#,
            ),
        ),
        (
            "/many-send",
            Route::ok(
                "text/html; charset=utf-8",
                r#"<!DOCTYPE html><title>send-init</title><script>
                const control = new BroadcastChannel('many-control');
                const bc = new BroadcastChannel('many');
                let sent = false;
                control.onmessage = (e) => {
                    if (e.data !== 'recv-ready' || sent) return;
                    sent = true;
                    const raw = new Uint8Array(1 << 20);
                    raw.fill(7);
                    raw[0] = 1;
                    raw[raw.length - 1] = 2;
                    bc.postMessage(raw);
                    bc.postMessage('end');
                    document.title = 'MANY-SENT';
                };
                control.postMessage('send-ready');
                </script>"#,
            ),
        ),
    ]);
    let port = url::Url::parse(&server.url("/"))
        .unwrap()
        .port()
        .expect("server port");

    let mut harness = MultiTabHarness::start("MAP *.test 127.0.0.1");
    let recv_tab = TabId(0);
    harness
        .view
        .navigate(&format!("http://many.test:{port}/many-recv"));
    let send_tab = harness
        .view
        .open_tab(&format!("http://many.test:{port}/many-send"), true)
        .expect("send tab");
    harness.until(|view| {
        let r = view.contents(recv_tab).map(WebContents::title);
        let s = view.contents(send_tab).map(WebContents::title);
        r.is_some_and(|t| t.starts_with("MANY|")) && s == Some("MANY-SENT")
    });
    let renderer = |tab| harness.view.contents(tab).map(WebContents::renderer_id);
    assert_ne!(renderer(recv_tab), renderer(send_tab));
    let once = "1048576:1:2";
    assert_eq!(
        harness.title_of(recv_tab),
        format!("MANY|a={once}|b={once}|c={once}|w={once}")
    );
    harness.shutdown();
}
