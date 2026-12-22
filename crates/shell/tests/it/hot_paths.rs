//! The hot paths' numbers, counted in the trace: how many messages cross
//! between the browser and a renderer, how many threads take each, how
//! many times the renderer waits for the browser, and how many bytes are
//! copied, for one load, frame or input event. Each test does one thing
//! between two marks of the page's and counts what the traces of every
//! process have between them (one clock: a renderer's marks and the
//! browser's slices are on the same time line).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use futures_util::SinkExt as _;
use net::test_server::Route;
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use crate::automation_pipe::{Browser, script, server};
use crate::trace::{BEGIN, INSTANT, Trace, canonical_thread, child_files, trace_file};

/// What one run counted between two marks: each slice of the counted
/// kinds (`Send`, `Receive`, `SyncCall`, `ipc::Copy…`, and the rings a
/// channel makes and lets go for its data pipes), by name, and on which
/// thread.
#[derive(Debug, Default)]
struct Counted {
    /// Each name and thread, with how many slices.
    slices: BTreeMap<(String, String), usize>,
}

/// What a path's copies are counted in: `bytes`, called `name`.
#[derive(Clone, Copy)]
struct Unit(u64, &'static str);

const KIB: Unit = Unit(1024, "KiB");
const MIB: Unit = Unit(1024 * 1024, "MiB");
/// A tile's pixels: 256 by 256, 4 bytes each.
const TILES: Unit = Unit(256 * 256 * 4, "tiles");

impl Counted {
    /// The path's slices, each as `count name [thread]`, in order, but
    /// the frame pipeline's messages unless `frames` (what a change on
    /// the page shows costs a frame, which the frame's own test counts).
    /// A copy is `n unit name [thread]`: how many `unit`s the thread
    /// copied that way, to the nearest, of the copies of 1 KiB or more. A
    /// ring made or let go is `n name of k KiB [thread]`.
    /// Every message's own bytes are copied into its frame (a few dozen
    /// bytes, left out), a message around a body is longer or shorter as
    /// its headers are, and a streamed body comes in as many pieces as
    /// the network read it in.
    fn lines(&self, frames: bool, unit: Unit) -> Vec<String> {
        let Unit(size, unit) = unit;
        let mut messages = BTreeMap::<String, usize>::new();
        let mut copied = BTreeMap::<String, u64>::new();
        for ((name, thread), &count) in &self.slices {
            let frame = name.contains("CompositorFrameSinkMsg::")
                || name.contains("CompositorFrameSinkClientMsg::")
                || name.contains("CompositorMsg::BeginFrame")
                || name.contains("CompositorMsg::SharedImagePixelsReturned");
            if frame && !frames {
                continue;
            }
            let ring = name
                .strip_prefix("ipc::")
                .filter(|ring| ring.starts_with("NewRing ") || ring.starts_with("DropRing "))
                .and_then(|ring| ring.split_once(' '));
            if let Some((ring, bytes)) = ring {
                let kib = bytes.parse::<u64>().unwrap() / 1024;
                *messages
                    .entry(format!("ipc::{ring} of {kib} KiB [{thread}]"))
                    .or_default() += count;
                continue;
            }
            let Some((copy, bytes)) = name
                .strip_prefix("ipc::Copy")
                .and_then(|copy| copy.rsplit_once(' '))
            else {
                *messages.entry(format!("{name} [{thread}]")).or_default() += count;
                continue;
            };
            let bytes: u64 = bytes.parse().unwrap();
            if bytes >= 1024 {
                *copied
                    .entry(format!("ipc::Copy{copy} [{thread}]"))
                    .or_default() += bytes * count as u64;
            }
        }
        let messages = messages
            .into_iter()
            .map(|(line, count)| (line.clone(), format!("{count} {line}")));
        let copied = copied.into_iter().filter_map(|(line, bytes)| {
            let units = (bytes + size / 2) / size;
            (units > 0).then(|| (line.clone(), format!("{units} {unit} {line}")))
        });
        let mut lines: Vec<(String, String)> = messages.chain(copied).collect();
        lines.sort();
        lines.into_iter().map(|(_, line)| line).collect()
    }
}

/// Where a page's mark is on the trace's time line. A mark's time is
/// the page's (`performance.now()`, coarsened to 100 µs with jitter, as
/// the spec has it), not exact: a test either leaves a few quiet
/// milliseconds between a mark and what it counts, or has the mark
/// stand for the start of the slice named `snap` it was made in, on the
/// same thread (the main frame whose `requestAnimationFrame` made it).
#[derive(Clone, Copy)]
enum Edge<'a> {
    Mark(&'a str),
    Snapped { mark: &'a str, snap: &'a str },
}

/// What the traces machopo wrote beside `file` (the browser's, and each
/// child process's: the renderers', the GPU process's) have between `from`
/// and `to`: each counted slice
/// that begins there. The automation's own messages (`WebDriver…`,
/// `DevTools…`), which drive the test, are no path's and aren't counted.
fn between(file: &Path, from: Edge<'_>, to: Edge<'_>) -> Counted {
    between_with_gpu_drain(file, from, to, None)
}

/// [`between`], optionally extending the end edge to `gpu_drained` for the
/// asynchronous `CrGpuMain` pixel upload (`ipc::CopyFromSharedBuffer`) and
/// return (`SharedImagePixelsReturned`) of frames committed
/// inside `[from, to)`. Asserts that no new `CreateSharedImage` occurs in
/// `[to, gpu_drained)` so the extended window captures only the in-flight tail
/// of the measured frames.
fn between_with_gpu_drain(
    file: &Path,
    from: Edge<'_>,
    to: Edge<'_>,
    gpu_drained: Option<Edge<'_>>,
) -> Counted {
    let mut traces = vec![Trace::read(
        &std::fs::read(file).expect("the browser's trace"),
    )];
    for child in child_files(file) {
        traces.push(Trace::read(&std::fs::read(child).unwrap()));
    }
    let time = |edge: Edge<'_>| {
        let name = match edge {
            Edge::Mark(name) | Edge::Snapped { mark: name, .. } => name,
        };
        let (trace, mark) = traces
            .iter()
            .flat_map(|trace| trace.events.iter().map(move |event| (trace, event)))
            .filter(|(_, event)| event.kind == INSTANT && event.name == name)
            .max_by_key(|(_, event)| event.time)
            .unwrap_or_else(|| panic!("no mark {name}"));
        let Edge::Snapped { snap, .. } = edge else {
            return mark.time;
        };
        // The last such slice on the mark's thread to begin before it:
        // `trace_entry` computes `ago = clamped(now) - clamped(start)` using
        // two independently 100 µs-clamped `TimeClamper` reads, so a mark's
        // trace timestamp can land up to ~200 µs before the `BeginMainFrame`
        // that made it, while consecutive frames are a whole vsync apart.
        trace
            .events
            .iter()
            .filter(|event| event.kind == BEGIN && event.name == snap && event.track == mark.track)
            .map(|event| event.time)
            .filter(|&time| time <= mark.time + 250_000)
            .max()
            .unwrap_or_else(|| panic!("no {snap} before the mark {name}"))
    };
    let (from, to) = (time(from), time(to));
    let drained = gpu_drained.map(time).unwrap_or(to);
    assert!(from <= to && to <= drained);
    let mut counted = Counted::default();
    for trace in &traces {
        for event in &trace.events {
            if gpu_drained.is_some()
                && event.kind == BEGIN
                && event
                    .name
                    .contains("CompositorFrameSinkMsg::CreateSharedImage")
                && event.time >= to
                && event.time < drained
            {
                panic!(
                    "unexpected CreateSharedImage during GPU drain window: {}",
                    event.name
                );
            }
            let counts = [
                "Send ",
                "Receive ",
                "SyncCall",
                "ipc::Copy",
                "ipc::NewRing",
                "ipc::DropRing",
            ]
            .iter()
            .any(|kind| event.name.starts_with(kind));
            let automation = event.name.contains("WebDriver") || event.name.contains("DevTools");
            // By the renderer's channel to a GPU process the return is a
            // `CompositorFrameSinkClientMsg`, by the browser a
            // `CompositorMsg`.
            let gpu_return = event.name.starts_with("ipc::CopyFromSharedBuffer ")
                || event.name.contains("Msg::SharedImagePixelsReturned");
            let end = if gpu_return { drained } else { to };
            if event.kind != BEGIN
                || !counts
                || automation
                || event.time < from
                || event.time >= end
            {
                continue;
            }
            let thread = event
                .track
                .and_then(|track| trace.tracks.get(&track))
                .and_then(|track| track.thread.as_deref())
                .map(canonical_thread)
                .unwrap_or("main")
                .to_owned();
            *counted
                .slices
                .entry((event.name.clone(), thread))
                .or_default() += 1;
        }
    }
    counted
}

/// Which fonts machopo has: the built-in test fonts (every other test's,
/// which the renderer has itself), or the system's, which it asks the
/// browser for.
#[derive(Clone, Copy, PartialEq)]
enum Fonts {
    Test,
    System,
}

/// Runs machopo with `args`, traced, on a page of `routes` at `path`,
/// and has `run` drive it once the page has loaded: what is counted
/// between the page's marks `before` and `after`.
fn count_with(
    name: &str,
    args: &[&str],
    routes: &[(&str, Route)],
    path: &str,
    edges: (Edge<'_>, Edge<'_>),
    run: impl FnOnce(&mut Browser, &str),
) -> Counted {
    count_in(Fonts::Test, name, args, routes, path, edges, run)
}

/// [`count_with`], with `fonts`.
fn count_in(
    fonts: Fonts,
    name: &str,
    args: &[&str],
    routes: &[(&str, Route)],
    path: &str,
    edges: (Edge<'_>, Edge<'_>),
    run: impl FnOnce(&mut Browser, &str),
) -> Counted {
    let server = server(routes);
    let file = trace_file(name);
    let mut browser = Browser::start_headless_or_not(
        true,
        fonts == Fonts::Test,
        &[],
        args,
        &[("MACHOPO_TRACE", file.as_os_str())],
        Stdio::null(),
    );
    let session = browser.attach();
    browser.navigate(&session, &server.url(path));
    // The page's first frames are drawn: none of them is counted.
    browser.drawn(&session);
    run(&mut browser, &session);
    assert!(browser.end().success());
    between(&file, edges.0, edges.1)
}

/// [`count_with`], running `body` (a promise, waited for) in the page.
fn count(
    name: &str,
    args: &[&str],
    routes: &[(&str, Route)],
    path: &str,
    edges: (Edge<'_>, Edge<'_>),
    body: &str,
) -> Counted {
    count_with(name, args, routes, path, edges, |browser, session| {
        script(browser, session, body, json!([])).expect("the page's part ran");
    })
}

/// The renderer as a process of its own (`machopo`'s default), and as
/// threads of the browser's (Viz too, then). With the renderer a process,
/// Viz is a GPU process of its own, as in every test that starts machopo,
/// or with [`VIZ_THREADS`] threads of the browser's.
const PROCESS: &[&str] = &["--process-per-tab"];
const THREADS: &[&str] = &["--single-process"];
const VIZ_THREADS: &[&str] = &["--process-per-tab", "--in-process-gpu"];

/// A page's part (`body`, which may `await`) between the marks `before`
/// and `after`, with a few quiet milliseconds between each mark and it.
fn between_marks(body: &str) -> String {
    between_marks_after("", body)
}

/// [`between_marks`], after `setup` (which may `await`, and declare what
/// `body` uses).
fn between_marks_after(setup: &str, body: &str) -> String {
    format!(
        "return new Promise(async resolve => {{
            {setup};
            performance.mark('before');
            setTimeout(async () => {{
                {body};
                setTimeout(() => {{
                    performance.mark('after');
                    resolve(true);
                }}, 5);
            }}, 5);
        }});"
    )
}

/// The page's marks `before` and `after`.
const MARKS: (Edge<'_>, Edge<'_>) = (Edge::Mark("before"), Edge::Mark("after"));

/// A classic script of 1 KiB the page adds: a request; its response's
/// head, its body in a data pipe (one piece) and its end, from the network
/// service's thread. The request stops at the browser's IO thread; the
/// renderer's IO thread collects the body and hands the main thread one
/// answer with the whole body (a script's isn't streamed); within one
/// process, the network service's thread does as it writes the pipe.
/// Across processes the body is copied twice: into the pipe's ring of
/// shared memory, and out of it; within one, not at all. The first pipe
/// of the renderer's makes the ring (as short as the body allows: its
/// length is known); the next has it again, let go as the first was read.
#[test]
fn a_small_script() {
    let script = || Route::ok("text/javascript", format!("//{}", "a".repeat(1022)));
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/one-kib.js", script()),
        ("/the-first.js", script()),
    ];
    let body = between_marks(&added_script("/one-kib.js"));
    let counted = count("small-script", PROCESS, &routes, "/", MARKS, &body);
    let lines = [
        "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
        "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
        "1 Receive RendererMsg::ResourceResponse [CrRendererMain]",
        "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
        "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
        "1 Send RendererMsg::ResourceComplete [NetworkService]",
        "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        "1 KiB ipc::CopyFromRing [Chrome_ChildIOThread]",
        "1 KiB ipc::CopyToRing [Chrome_IOThread]",
    ];
    assert_eq!(
        counted.lines(false, KIB),
        [&lines[..], &["1 ipc::NewRing of 64 KiB [NetworkService]"]].concat()
    );
    let again = between_marks_after(&added_script("/the-first.js"), &added_script("/one-kib.js"));
    let counted = count("small-script-again", PROCESS, &routes, "/", MARKS, &again);
    assert_eq!(counted.lines(false, KIB), lines);
    let counted = count("small-script", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceResponse [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// A classic script at `url` added to the page, and loaded.
fn added_script(url: &str) -> String {
    format!(
        "await new Promise(loaded => {{
            const script = document.createElement('script');
            script.src = '{url}';
            script.onload = loaded;
            document.head.append(script);
        }})"
    )
}

/// A classic script of 1 MiB: as one of 1 KiB, its body in a data pipe,
/// in pieces (each copied twice), whatever its length, in a ring as long
/// as the pipe holds (shorter than the body). Counted in MiB, as a
/// streamed body is: its pieces are as the network read them, and one
/// under 1 KiB isn't counted.
#[test]
fn a_large_script() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        (
            "/one-mib.js",
            Route::ok(
                "text/javascript",
                format!("//{}", "a".repeat(1024 * 1024 - 2)),
            ),
        ),
    ];
    let body = between_marks(&added_script("/one-mib.js"));
    let counted = count("large-script", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponse [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 MiB ipc::CopyFromRing [Chrome_ChildIOThread]",
            "1 MiB ipc::CopyToRing [Chrome_IOThread]",
            "1 ipc::NewRing of 512 KiB [NetworkService]",
        ]
    );
    let counted = count("large-script", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceResponse [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// A body of 1 MiB the page fetches and reads: the head and the end
/// are messages, and the body is streamed in a data pipe, which the
/// browser's IO thread sends on in pieces. Across processes each piece
/// is copied twice: into the pipe's ring, and out of it, by the thread
/// that reads the stream (the renderer's IO thread is told only how many
/// came).
#[test]
fn a_streamed_body() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        (
            "/one-mib",
            Route::ok("application/octet-stream", vec![7u8; 1024 * 1024]),
        ),
    ];
    let body = between_marks("await (await fetch('/one-mib')).arrayBuffer()");
    let counted = count("streamed-body", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 MiB ipc::CopyFromRing [CrRendererMain]",
            "1 MiB ipc::CopyToRing [Chrome_IOThread]",
            "1 ipc::NewRing of 512 KiB [NetworkService]",
        ]
    );
    let counted = count("streamed-body", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// A `fetch()` upload of 1 MiB, whose body its request's message doesn't
/// carry (64 KiB is the most it does): the browser pulls it from the
/// renderer, through a ring of its own that the renderer's IO thread
/// writes, and asks for that by the channel's own control messages, not
/// messages of the browser's. The body is copied twice: into the ring,
/// and out of it into the request the network service sends. Within one
/// process the bytes are at hand, and nothing is copied.
#[test]
fn an_upload() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/up", Route::ok("text/plain", "ok")),
    ];
    let body = between_marks_after(
        "const big = new Uint8Array(1 << 20)",
        "await (await fetch('/up', { method: 'POST', body: big })).text()",
    );
    let counted = count("upload", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 MiB ipc::CopyFromRing [NetworkService]",
            "1 MiB ipc::CopyToRing [Chrome_ChildIOThread]",
            // The upload's, and the response's.
            "1 ipc::NewRing of 512 KiB [NetworkService]",
            "1 ipc::NewRing of 64 KiB [NetworkService]",
        ]
    );
    let counted = count("upload", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// A `blob:` URL of a blob of 1 MiB the page made, registered and read:
/// its message doesn't carry the blob, which the browser pulls into its
/// blob storage as the URL is registered, through a ring of its own that
/// the renderer's IO thread writes; the load reads the blob storage, as
/// any body comes. The blob is copied four times: into the ring and out
/// of it, twice. Within one process the bytes are at hand, and only the
/// pull's copy into the blob storage's is made, which isn't counted.
#[test]
fn a_blob_url_registered_and_read() {
    let routes = [("/", Route::ok("text/html", "<!DOCTYPE html>"))];
    let body = between_marks_after(
        "const blob = new Blob([new Uint8Array(1 << 20)])",
        "await (await fetch(URL.createObjectURL(blob))).arrayBuffer()",
    );
    let counted = count("blob-url", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererHostMsg::RegisterBlobUrl [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererHostMsg::RegisterBlobUrl [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            // Read from the blob storage: out of the ring on the main
            // thread; and pulled into it: out of the ring on the network
            // service's.
            "1 MiB ipc::CopyFromRing [CrRendererMain]",
            "1 MiB ipc::CopyFromRing [NetworkService]",
            "1 MiB ipc::CopyToRing [Chrome_ChildIOThread]",
            "1 MiB ipc::CopyToRing [Chrome_IOThread]",
            // The pull's, and the response's.
            "2 ipc::NewRing of 512 KiB [NetworkService]",
        ]
    );
    let counted = count("blob-url", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererHostMsg::RegisterBlobUrl [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [CrRendererMain]",
            "1 Receive RendererMsg::ResourceResponseHead [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [CrRendererMain]",
            "1 Send RendererHostMsg::RegisterBlobUrl [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// Starts a loopback WebSocket server that immediately sends a single 1 MiB
/// binary message upon accepting a connection and keeps it open until dropped.
fn one_mib_websocket_server() -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let (addr_tx, addr_rx) = mpsc::channel();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
            let _ = addr_tx.send(listener.local_addr().expect("ws addr"));
            let mut conns = Vec::new();
            loop {
                let accepted = tokio::select! {
                    res = listener.accept() => res,
                    _ = &mut shutdown_rx => break,
                };
                let Ok((tcp, _)) = accepted else {
                    break;
                };
                let _ = tcp.set_nodelay(true);
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
                    continue;
                };
                if ws
                    .send(Message::Binary(vec![0x5Au8; 1024 * 1024].into()))
                    .await
                    .is_ok()
                {
                    conns.push(ws);
                }
            }
            drop(conns);
        });
    });
    let addr = addr_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("ws addr");
    (addr, shutdown_tx)
}

/// Opening a WebSocket and receiving a 1 MiB binary message: one `Open` and
/// one `Opened` (carrying the 256 KiB inbound `ipc::data_pipe`) cross the
/// control channel, and zero control messages carry payload or receive quota.
/// Across processes the 1 MiB payload is copied twice: into the pipe's 256 KiB
/// ring on the browser IO thread and out of it on the renderer main thread;
/// within one process, not at all.
#[test]
fn a_websocket_message() {
    let (addr, _shutdown) = one_mib_websocket_server();
    let routes = [("/", Route::ok("text/html", "<!DOCTYPE html>"))];
    let body = between_marks(&format!(
        "await new Promise((done, fail) => {{
            const ws = new WebSocket('ws://{addr}/');
            window._ws = ws;
            ws.binaryType = 'arraybuffer';
            ws.onmessage = (e) => {{
                if (e.data.byteLength === 1048576) done();
                else fail(e.data.byteLength);
            }};
            ws.onerror = () => fail('error');
        }})"
    ));
    let counted = count("websocket-message", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::WebSocket [Chrome_IOThread]",
            "1 Receive RendererMsg::WebSocket [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::WebSocket [CrRendererMain]",
            "1 Send RendererHostMsg::WebSocket [CrRendererMain]",
            "1 Send RendererMsg::WebSocket [NetworkService]",
            "1 MiB ipc::CopyFromRing [CrRendererMain]",
            "1 MiB ipc::CopyToRing [Chrome_IOThread]",
            "1 ipc::NewRing of 256 KiB [NetworkService]",
        ]
    );
    let counted = count("websocket-message", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "1 Receive RendererHostMsg::WebSocket [Chrome_IOThread]",
            "1 Receive RendererMsg::WebSocket [CrRendererMain]",
            "1 Send RendererHostMsg::WebSocket [CrRendererMain]",
            "1 Send RendererMsg::WebSocket [NetworkService]",
        ]
    );
}

/// `document.cookie` read: the main thread waits for the browser's
/// answer, which the network service's thread gives, every time (nothing
/// is kept in the renderer). The browser's IO thread takes the question;
/// across processes the renderer's IO thread takes the answer and wakes
/// the main thread, which hasn't a task for it. Written, it is a message
/// the main thread doesn't wait for.
#[test]
fn a_cookie_read_and_written() {
    let routes = [("/", Route::ok("text/html", "<!DOCTYPE html>"))];
    let body = between_marks("document.cookie");
    let counted = count("cookie-read", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::GetCookies [Chrome_IOThread]",
            "1 Receive RendererMsg::Cookies [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::GetCookies [CrRendererMain]",
            "1 Send RendererMsg::Cookies [NetworkService]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
    let counted = count("cookie-read", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::GetCookies [Chrome_IOThread]",
            "1 Send RendererHostMsg::GetCookies [CrRendererMain]",
            "1 Send RendererMsg::Cookies [NetworkService]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
    let body = between_marks("document.cookie = 'a=1'");
    for args in [PROCESS, THREADS] {
        let counted = count("cookie-written", args, &routes, "/", MARKS, &body);
        assert_eq!(
            counted.lines(false, KIB),
            [
                "1 Receive RendererHostMsg::SetCookie [Chrome_IOThread]",
                "1 Send RendererHostMsg::SetCookie [CrRendererMain]",
            ],
            "{args:?}"
        );
    }
}

/// `navigator.cookieEnabled`: as a cookie read, every time.
#[test]
fn cookies_enabled() {
    let routes = [("/", Route::ok("text/html", "<!DOCTYPE html>"))];
    let body = between_marks("navigator.cookieEnabled");
    let counted = count("cookies-enabled", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::CookiesEnabled [Chrome_IOThread]",
            "1 Receive RendererMsg::CookiesEnabled [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::CookiesEnabled [CrRendererMain]",
            "1 Send RendererMsg::CookiesEnabled [NetworkService]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
    let counted = count("cookies-enabled", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::CookiesEnabled [Chrome_IOThread]",
            "1 Send RendererHostMsg::CookiesEnabled [CrRendererMain]",
            "1 Send RendererMsg::CookiesEnabled [NetworkService]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
}

/// `localStorage` used the first time: the main thread waits for its
/// area, which the browser's UI thread opens and its storage thread
/// answers; the second read is the renderer's own.
#[test]
fn a_storage_areas_first_use() {
    let routes = [("/", Route::ok("text/html", "<!DOCTYPE html>"))];
    let body = between_marks("localStorage.getItem('a'); localStorage.getItem('b')");
    let counted = count("storage-area", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::OpenStorageArea [Chrome_IOThread]",
            "1 Receive RendererHostMsg::OpenStorageArea [main]",
            "1 Receive RendererMsg::StorageAreaOpened [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::OpenStorageArea [CrRendererMain]",
            "1 Send RendererMsg::StorageAreaOpened [LocalStorage]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
    let counted = count("storage-area", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::OpenStorageArea [Chrome_IOThread]",
            "1 Receive RendererHostMsg::OpenStorageArea [main]",
            "1 Send RendererHostMsg::OpenStorageArea [CrRendererMain]",
            "1 Send RendererMsg::StorageAreaOpened [LocalStorage]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
}

/// A synchronous `XMLHttpRequest` of 1 KiB on the main thread: as a
/// script's load (its response's head with the body's pipe, then its
/// end, the body collected on the renderer's IO thread, copied twice
/// across processes), but the main thread waits for the answer, whole,
/// which it takes as it waits: one wait, no task.
#[test]
fn a_sync_xhr() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/one-kib", Route::ok("text/plain", "a".repeat(1024))),
    ];
    let body = between_marks(
        "const xhr = new XMLHttpRequest(); xhr.open('GET', '/one-kib', false); xhr.send()",
    );
    let counted = count("sync-xhr", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::FetchResourceSync [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::SyncResourceResponse [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::FetchResourceSync [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::SyncResourceResponse [NetworkService]",
            "1 SyncCall [CrRendererMain]",
            "1 KiB ipc::CopyFromRing [Chrome_ChildIOThread]",
            "1 KiB ipc::CopyToRing [Chrome_IOThread]",
            "1 ipc::NewRing of 64 KiB [NetworkService]",
        ]
    );
    let counted = count("sync-xhr", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::FetchResourceSync [Chrome_IOThread]",
            "1 Send RendererHostMsg::FetchResourceSync [CrRendererMain]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::SyncResourceResponse [NetworkService]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
}

/// `window.open()` of a page of the same site: the main thread waits
/// for the browser's UI thread to make the window. Only the wait is
/// counted: the new window's navigation goes on after it, and the
/// browser's part of it may come after the mark.
#[test]
fn a_window_opened() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/blank", Route::ok("text/html", "<!DOCTYPE html>")),
    ];
    let body = between_marks("window.open('/blank')");
    let waited = |counted: Counted| -> Vec<String> {
        counted
            .lines(false, KIB)
            .into_iter()
            .filter(|line| {
                ["CreateNewWindow", "NewWindowCreated", "SyncCall"]
                    .iter()
                    .any(|name| line.contains(name))
            })
            .collect()
    };
    let counted = count("window-open", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        waited(counted),
        [
            "1 Receive RendererHostMsg::CreateNewWindow [Chrome_IOThread]",
            "1 Receive RendererHostMsg::CreateNewWindow [main]",
            "1 Receive RendererMsg::NewWindowCreated [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::CreateNewWindow [CrRendererMain]",
            "1 Send RendererMsg::NewWindowCreated [main]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
    let counted = count("window-open", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        waited(counted),
        [
            "1 Receive RendererHostMsg::CreateNewWindow [Chrome_IOThread]",
            "1 Receive RendererHostMsg::CreateNewWindow [main]",
            "1 Send RendererHostMsg::CreateNewWindow [CrRendererMain]",
            "1 Send RendererMsg::NewWindowCreated [main]",
            "1 SyncCall [CrRendererMain]",
        ]
    );
}

/// The system's families used the first time (with the system's fonts,
/// not the test fonts): each family the page's text reaches, its files,
/// and the families its script falls back to are questions the main
/// thread waits for, which the browser's font thread answers. How many
/// depends on the machine's fonts, so the test counts what each is: every
/// question a wait, each answered. A family used again asks nothing, nor
/// does one reached another way first (Thai text's fallback, then its
/// name).
#[test]
fn a_font_familys_first_use() {
    // No text until the marks, so the page's first is the first use of
    // whichever families its standard font stands for on the machine. (A
    // generic family used after it may ask nothing: where there are few
    // fonts, every generic family stands for the same ones.)
    let routes = [(
        "/",
        Route::ok("text/html", "<!DOCTYPE html><p id=a></p><p id=b></p>"),
    )];
    let mut system = text::SystemFontManager::new(text::SystemFonts::find());
    let first =
        between_marks("const a = document.getElementById('a'); a.textContent = 'a'; a.offsetWidth");
    let again = between_marks_after(
        "const a = document.getElementById('a'); a.textContent = 'a'; a.offsetWidth",
        "const b = document.getElementById('b'); b.textContent = 'b'; b.offsetWidth",
    );
    // The first family Thai text falls back to, as the browser has it: the
    // renderer asks for it as the text's fallback, then knows it by name.
    let thai_family = system
        .fallback(*b"Thai")
        .first()
        .and_then(|&family| system.family(family))
        .map(|family| family.name);
    let thai_then_named = |name: &str| {
        between_marks_after(
            "const a = document.getElementById('a'); a.textContent = '\\u0e2a\\u0e27\\u0e31\\u0e2a\\u0e14\\u0e35'; \
             const b = document.getElementById('b'); b.textContent = 'b'; a.offsetWidth",
            &format!("b.style.fontFamily = {}; b.offsetWidth", json!(name)),
        )
    };
    for args in [PROCESS, THREADS] {
        // What is counted, and how wide the paragraph is (after the
        // marks).
        let run = |body: &str| {
            let mut width = None;
            let counted = count_in(
                Fonts::System,
                "font",
                args,
                &routes,
                "/",
                MARKS,
                |browser, session| {
                    script(browser, session, body, json!([])).expect("the page's part ran");
                    let read = "return document.getElementById('a').offsetWidth";
                    width = script(browser, session, read, json!([])).unwrap().as_f64();
                },
            );
            (counted, width.expect("a width"))
        };
        let (counted, width) = run(&first);
        if width == 0.0 {
            // A machine with no fonts has none to ask for.
            return;
        }
        let count = |name: &str, thread: &str| {
            counted
                .slices
                .get(&(name.to_owned(), thread.to_owned()))
                .copied()
                .unwrap_or(0)
        };
        let families = count("Send RendererHostMsg::GetFontFamily", "CrRendererMain");
        let files = count("Send RendererHostMsg::GetFontFiles", "CrRendererMain");
        assert!(families > 0 && files > 0, "{args:?} {counted:?}");
        let fallbacks = count("Send RendererHostMsg::GetFontFallback", "CrRendererMain");
        assert_eq!(
            count("SyncCall", "CrRendererMain"),
            families + files + fallbacks,
            "{args:?} {counted:?}"
        );
        for (asked, answered) in [
            ("GetFontFamily", "FontFamily"),
            ("GetFontFiles", "FontFiles"),
            ("GetFontFallback", "FontFallback"),
        ] {
            let asks = count(&format!("Send RendererHostMsg::{asked}"), "CrRendererMain");
            let ask = format!("Receive RendererHostMsg::{asked}");
            assert_eq!(count(&ask, "Chrome_IOThread"), asks, "{args:?}");
            let answer = format!("Send RendererMsg::{answered}");
            assert_eq!(count(&answer, "FontDataService"), asks, "{args:?}");
        }
        // Nothing else: the font messages (and the frame the page drew).
        for line in counted.lines(false, KIB) {
            assert!(
                line.contains("Font") || line.contains("SyncCall") || line.contains("ipc::Copy"),
                "{args:?} {line}"
            );
        }
        // Used again: no question (the page draws again, its tile's
        // pixels copied as ever).
        let asked = |counted: Counted| -> Vec<String> {
            counted
                .lines(false, KIB)
                .into_iter()
                .filter(|line| line.contains("Font") || line.contains("SyncCall"))
                .collect()
        };
        assert_eq!(asked(run(&again).0), [""; 0], "{args:?}");
        if let Some(thai) = &thai_family {
            assert_eq!(asked(run(&thai_then_named(thai)).0), [""; 0], "{args:?}");
        }
    }
}

/// A dedicated worker that imports a script of 1 KiB as it starts: the
/// browser fetches the worker's script, its head and body's pipe, then its
/// end, which the renderer's IO thread collects and the worker's thread
/// takes whole; the import is a load the worker's thread waits for, its
/// body collected by the renderer's IO thread as a page's script's, and
/// the answer taken as it waits (not a task). The two bodies' pipes have
/// one ring: the worker's script was read, and its pipe let go, before
/// it ran.
#[test]
fn a_workers_imported_script() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "importScripts('/one-kib.js'); postMessage(1);",
            ),
        ),
        (
            "/one-kib.js",
            Route::ok("text/javascript", format!("//{}", "a".repeat(1022))),
        ),
    ];
    let body =
        between_marks("await new Promise(done => { new Worker('/worker.js').onmessage = done; })");
    let counted = count("worker-import", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::DedicatedWorkerCreated [Chrome_IOThread]",
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::DedicatedWorkerScript [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::DedicatedWorkerScript [DedicatedWorker thread]",
            "2 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Send RendererHostMsg::DedicatedWorkerCreated [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [DedicatedWorker thread]",
            "1 Send RendererMsg::DedicatedWorkerScript [NetworkService]",
            "2 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 SyncCall [DedicatedWorker thread]",
            "1 KiB ipc::CopyFromRing [Chrome_ChildIOThread]",
            "1 KiB ipc::CopyToRing [Chrome_IOThread]",
            "1 ipc::NewRing of 64 KiB [NetworkService]",
        ]
    );
    let counted = count("worker-import", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::DedicatedWorkerCreated [Chrome_IOThread]",
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::DedicatedWorkerScript [DedicatedWorker thread]",
            "1 Send RendererHostMsg::DedicatedWorkerCreated [CrRendererMain]",
            "1 Send RendererHostMsg::FetchResource [DedicatedWorker thread]",
            "1 Send RendererMsg::DedicatedWorkerScript [NetworkService]",
            "2 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 SyncCall [DedicatedWorker thread]",
        ]
    );
}

/// A dedicated worker's `fetch()` of 1 KiB, read whole: the worker's
/// thread sends the request, and takes the head and the end as tasks;
/// the body streams in a data pipe (one piece), which the worker's
/// thread copies out of its ring. The worker's own script is loaded
/// before the marks, in a pipe whose ring the body has again.
#[test]
fn a_workers_fetch() {
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "onmessage = async () => {
                    await (await fetch('/one-kib')).arrayBuffer();
                    postMessage('fetched');
                };
                postMessage('ready');",
            ),
        ),
        (
            "/one-kib",
            Route::ok("application/octet-stream", vec![7u8; 1024]),
        ),
    ];
    let setup = "const worker = new Worker('/worker.js');
        await new Promise(ready => { worker.onmessage = ready; })";
    let body = "await new Promise(fetched => {
            worker.onmessage = fetched;
            worker.postMessage('fetch');
        })";
    let body = between_marks_after(setup, body);
    let counted = count("worker-fetch", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceComplete [DedicatedWorker thread]",
            "1 Receive RendererMsg::ResourceResponseHead [Chrome_ChildIOThread]",
            "1 Receive RendererMsg::ResourceResponseHead [DedicatedWorker thread]",
            "1 Send RendererHostMsg::FetchResource [DedicatedWorker thread]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
            "1 KiB ipc::CopyFromRing [DedicatedWorker thread]",
            "1 KiB ipc::CopyToRing [Chrome_IOThread]",
        ]
    );
    let counted = count("worker-fetch", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive RendererHostMsg::FetchResource [Chrome_IOThread]",
            "1 Receive RendererMsg::ResourceComplete [DedicatedWorker thread]",
            "1 Receive RendererMsg::ResourceResponseHead [DedicatedWorker thread]",
            "1 Send RendererHostMsg::FetchResource [DedicatedWorker thread]",
            "1 Send RendererMsg::ResourceComplete [NetworkService]",
            "1 Send RendererMsg::ResourceResponseHead [NetworkService]",
        ]
    );
}

/// A message of 1 MiB the page posts a frame of another site's, which
/// answers with how long it was: each goes from one renderer's main
/// thread through the browser's IO and UI threads to the other's (as
/// Chromium's `RouteMessageEvent` does). The large one crosses in shared
/// memory: written into a region of the sender's channel, copied by the
/// browser into one of the receiver's, and copied out by the receiver;
/// within one process only the last.
#[test]
fn a_large_message_to_another_sites_frame() {
    let child = "<!DOCTYPE html><script>
        addEventListener('message', event => parent.postMessage(event.data.byteLength, '*'));
        addEventListener('load', () => parent.postMessage('ready', '*'));
    </script>";
    let routes = [
        ("/", Route::ok("text/html", "<!DOCTYPE html>")),
        ("/child", Route::ok("text/html", child)),
    ];
    // The frame on the server's other name: another site, so another
    // renderer. Once it has loaded and been laid out, one message goes
    // first: the first large one of a renderer's is pulled from it, as it
    // hasn't a region yet (it asks for one then).
    let setup = "const frame = document.createElement('iframe');
        const url = new URL('/child', location.href);
        url.hostname = 'localhost';
        frame.src = url;
        await new Promise(ready => {
            addEventListener('message', ready, { once: true });
            document.body.append(frame);
        });
        const post = () => new Promise(answered => {
            addEventListener('message', answered, { once: true });
            frame.contentWindow.postMessage(new ArrayBuffer(1024 * 1024), '*');
        });
        await post();
        await new Promise(drawn => requestAnimationFrame(() => requestAnimationFrame(drawn)))";
    let body = "await post()";
    let body = between_marks_after(setup, body);
    let counted = count("large-message", PROCESS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "2 Receive RendererHostMsg::RouteMessageEvent [Chrome_IOThread]",
            "2 Receive RendererHostMsg::RouteMessageEvent [main]",
            "2 Receive RendererMsg::PostMessageEvent [Chrome_ChildIOThread]",
            "2 Receive RendererMsg::PostMessageEvent [CrRendererMain]",
            "2 Send RendererHostMsg::RouteMessageEvent [CrRendererMain]",
            "2 Send RendererMsg::PostMessageEvent [main]",
            "1 MiB ipc::CopyFromSharedBuffer [CrRendererMain]",
            "1 MiB ipc::CopyToRegion [CrRendererMain]",
            "1 MiB ipc::CopyToRegion [main]",
        ]
    );
    let counted = count("large-message", THREADS, &routes, "/", MARKS, &body);
    assert_eq!(
        counted.lines(false, MIB),
        [
            "2 Receive RendererHostMsg::RouteMessageEvent [Chrome_IOThread]",
            "2 Receive RendererHostMsg::RouteMessageEvent [main]",
            "2 Receive RendererMsg::PostMessageEvent [CrRendererMain]",
            "2 Send RendererHostMsg::RouteMessageEvent [CrRendererMain]",
            "2 Send RendererMsg::PostMessageEvent [main]",
            "1 MiB ipc::CopyFromSharedBuffer [CrRendererMain]",
        ]
    );
}

/// Drives ten animated frames with `--wait-for-all-pipeline-stages-before-draw`
/// (eliminating the 8 ms commit-deadline race on busy machines) and causal
/// boundaries for `CrGpuMain`'s asynchronous pixel upload and return:
///
/// 1. Three warmup frames populate the shared-memory tile pool, then stop;
///    `browser.drawn()` drains `CrGpuMain` and one quiet `rAF` flushes the
///    FIFO `CompositorMsg` channel strictly before `before` (`n == 0`).
/// 2. Ten continuous mutated frames (`n = 0..10`) run between `before` and
///    `after` (`n == 10`) while `rAF` stays active, so `BeginFrame`,
///    `CreateSharedImage`, `DestroySharedImage`, and `SubmitCompositorFrame`
///    each occur strictly ten times in `[from, to)` with zero
///    `DidNotProduceFrame` or `SetNeedsBeginFrame`.
/// 3. `n == 10` stops mutating and stops `rAF`; `Machopo.captureWindow`
///    (`now: true`) drains frame 9's `CreateSharedImage` (`CopyFromSharedBuffer`
///    and `Send SharedImagePixelsReturned`) on `CrGpuMain`, and two trailing
///    quiet `rAF`s (`drained`) guarantee frame 9's `SharedImagePixelsReturned`
///    has been received on both `Chrome_ChildIOThread` and `Compositor`.
fn count_frames(
    name: &str,
    mode: &[&str],
    routes: &[(&str, Route)],
    setup: &str,
    step: &str,
    frames: usize,
) -> Counted {
    let server = server(routes);
    let file = trace_file(name);
    let mut args = mode.to_vec();
    args.push("--wait-for-all-pipeline-stages-before-draw");
    let mut browser = Browser::start_headless_or_not(
        true,
        true,
        &[],
        &args,
        &[("MACHOPO_TRACE", file.as_os_str())],
        Stdio::null(),
    );
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    browser.drawn(&session);

    let warmup = format!(
        "return new Promise(resolve => {{
            {setup}
            let n = 0;
            function frame() {{
                if (n == 3) {{ resolve(true); return; }}
                {step}
                n++;
                requestAnimationFrame(frame);
            }}
            requestAnimationFrame(frame);
        }});"
    );
    script(&mut browser, &session, &warmup, json!([])).expect("warmup frames ran");
    // Drain warmup's `CreateSharedImage` upload and `Send SharedImagePixelsReturned`
    // on `CrGpuMain` before starting the measured sequence.
    browser.drawn(&session);

    let end_n = 5 + frames;
    let measured = format!(
        "return new Promise(resolve => {{
            {setup}
            // One quiet frame absorbs any BeginFrame issued before `drawn()`
            // finished so `n == 5`'s BeginFrame is strictly behind warmup's
            // `SharedImagePixelsReturned` on the FIFO compositor channel.
            requestAnimationFrame(() => {{
                let n = 5;
                function frame() {{
                    if (n == 5) performance.mark('before');
                    if (n == {end_n}) {{ performance.mark('after'); resolve(true); return; }}
                    {step}
                    n++;
                    requestAnimationFrame(frame);
                }}
                requestAnimationFrame(frame);
            }});
        }});"
    );
    script(&mut browser, &session, &measured, json!([])).expect("measured frames ran");

    // The last measured frame's `CreateSharedImage` was already processed by
    // `VizCompositorThread` before the `after` BeginFrame was sent; a
    // `now: true` readback orders behind it on `CrGpuMain`'s FIFO queue
    // without triggering renderer work.
    browser
        .call(None, "Machopo.captureWindow", json!({ "now": true }))
        .expect("GPU drain capture succeeded");

    // Two quiet frames guarantee the second `BeginFrame` was issued strictly
    // after `captureWindow` returned (and thus behind the last measured
    // frame's `SharedImagePixelsReturned` on the FIFO compositor channel).
    let drain = "return new Promise(resolve => {
        requestAnimationFrame(() => {
            requestAnimationFrame(() => {
                performance.mark('drained');
                resolve(true);
            });
        });
    });";
    script(&mut browser, &session, drain, json!([])).expect("compositor drain ran");

    assert!(browser.end().success());
    let main_frame = "ProxyMain::BeginMainFrame";
    between_with_gpu_drain(
        &file,
        Edge::Snapped {
            mark: "before",
            snap: main_frame,
        },
        Edge::Snapped {
            mark: "after",
            snap: main_frame,
        },
        Some(Edge::Snapped {
            mark: "drained",
            snap: main_frame,
        }),
    )
}

/// Ten frames' messages and copies, with the renderer a process of its
/// own and Viz a GPU process of its own: they go between the two by the
/// channel between them, each through the IO thread of the one it comes
/// to, and past the browser.
const TEN_FRAMES_IN_A_GPU_PROCESS: [&str; 16] = [
    "10 Receive CompositorFrameSinkClientMsg::OnBeginFrame [Chrome_ChildIOThread]",
    "10 Receive CompositorFrameSinkClientMsg::OnBeginFrame [Compositor]",
    "10 Receive CompositorFrameSinkClientMsg::SharedImagePixelsReturned [Chrome_ChildIOThread]",
    "10 Receive CompositorFrameSinkClientMsg::SharedImagePixelsReturned [Compositor]",
    "10 Receive CompositorFrameSinkMsg::CreateSharedImage [Chrome_ChildIOThread]",
    "10 Receive CompositorFrameSinkMsg::CreateSharedImage [VizCompositorThread]",
    "10 Receive CompositorFrameSinkMsg::DestroySharedImage [Chrome_ChildIOThread]",
    "10 Receive CompositorFrameSinkMsg::DestroySharedImage [VizCompositorThread]",
    "10 Receive CompositorFrameSinkMsg::SubmitCompositorFrame [Chrome_ChildIOThread]",
    "10 Receive CompositorFrameSinkMsg::SubmitCompositorFrame [VizCompositorThread]",
    "10 Send CompositorFrameSinkClientMsg::OnBeginFrame [VizCompositorThread]",
    "10 Send CompositorFrameSinkClientMsg::SharedImagePixelsReturned [CrGpuMain]",
    "10 Send CompositorFrameSinkMsg::CreateSharedImage [Compositor]",
    "10 Send CompositorFrameSinkMsg::DestroySharedImage [Compositor]",
    "10 Send CompositorFrameSinkMsg::SubmitCompositorFrame [Compositor]",
    "10 tiles ipc::CopyFromSharedBuffer [CrGpuMain]",
];

/// Ten frames of an animation the page drives by `requestAnimationFrame`
/// (a box moved each frame, so one tile drawn again): from the main frame
/// of one to that of the tenth after. Each frame is five messages: Viz's
/// `BeginFrame`; the compositor's new tile, the old one let go, and the
/// frame; and Viz handing the tile's memory back. The tile's pixels are
/// copied once, out of the memory the compositor drew them in, onto the
/// GPU. With Viz threads of the browser's, the messages go through the
/// browser's IO thread; with the renderer threads of it too, through no IO
/// thread, and the copy isn't one between processes.
#[test]
fn ten_frames() {
    let page = "<!DOCTYPE html><div id=box \
        style='width: 100px; height: 100px; background: red'></div>";
    let routes = [("/", Route::ok("text/html", page))];
    let setup = "const box = document.getElementById('box');";
    let step = "box.style.marginLeft = n + 'px';";
    let counted = count_frames("ten-frames", PROCESS, &routes, setup, step, 10);
    assert_eq!(counted.lines(true, TILES), TEN_FRAMES_IN_A_GPU_PROCESS);
    let counted = count_frames("ten-frames", VIZ_THREADS, &routes, setup, step, 10);
    assert_eq!(
        counted.lines(true, TILES),
        [
            "10 Receive CompositorFrameSinkMsg::CreateSharedImage [Chrome_IOThread]",
            "10 Receive CompositorFrameSinkMsg::CreateSharedImage [VizCompositorThread]",
            "10 Receive CompositorFrameSinkMsg::DestroySharedImage [Chrome_IOThread]",
            "10 Receive CompositorFrameSinkMsg::DestroySharedImage [VizCompositorThread]",
            "10 Receive CompositorFrameSinkMsg::SubmitCompositorFrame [Chrome_IOThread]",
            "10 Receive CompositorFrameSinkMsg::SubmitCompositorFrame [VizCompositorThread]",
            "10 Receive CompositorMsg::BeginFrame [Chrome_ChildIOThread]",
            "10 Receive CompositorMsg::BeginFrame [Compositor]",
            "10 Receive CompositorMsg::SharedImagePixelsReturned [Chrome_ChildIOThread]",
            "10 Receive CompositorMsg::SharedImagePixelsReturned [Compositor]",
            "10 Send CompositorFrameSinkMsg::CreateSharedImage [Compositor]",
            "10 Send CompositorFrameSinkMsg::DestroySharedImage [Compositor]",
            "10 Send CompositorFrameSinkMsg::SubmitCompositorFrame [Compositor]",
            "10 Send CompositorMsg::BeginFrame [VizCompositorThread]",
            "10 Send CompositorMsg::SharedImagePixelsReturned [CrGpuMain]",
            "10 tiles ipc::CopyFromSharedBuffer [CrGpuMain]",
        ]
    );
    let counted = count_frames("ten-frames", THREADS, &routes, setup, step, 10);
    assert_eq!(
        counted.lines(true, TILES),
        [
            "10 Receive CompositorFrameSinkMsg::CreateSharedImage [VizCompositorThread]",
            "10 Receive CompositorFrameSinkMsg::DestroySharedImage [VizCompositorThread]",
            "10 Receive CompositorFrameSinkMsg::SubmitCompositorFrame [VizCompositorThread]",
            "10 Receive CompositorMsg::BeginFrame [Compositor]",
            "10 Receive CompositorMsg::SharedImagePixelsReturned [Compositor]",
            "10 Send CompositorFrameSinkMsg::CreateSharedImage [Compositor]",
            "10 Send CompositorFrameSinkMsg::DestroySharedImage [Compositor]",
            "10 Send CompositorFrameSinkMsg::SubmitCompositorFrame [Compositor]",
            "10 Send CompositorMsg::BeginFrame [VizCompositorThread]",
            "10 Send CompositorMsg::SharedImagePixelsReturned [CrGpuMain]",
        ]
    );
}

/// `--wait-for-all-pipeline-stages-before-draw` waits for a slow main frame
/// (past the 8 ms commit deadline) instead of answering Viz with
/// `DidNotProduceFrame`.
#[test]
fn wait_for_all_pipeline_stages_before_draw_waits_past_commit_deadline() {
    let page = "<!DOCTYPE html><div id=box \
        style='width: 100px; height: 100px; background: red'></div>";
    let routes = [("/", Route::ok("text/html", page))];
    let setup = "const box = document.getElementById('box');";
    let step = "const end = performance.now() + 20;
                while (performance.now() < end) {}
                box.style.marginLeft = n + 'px';";
    let counted = count_frames("slow-frames", PROCESS, &routes, setup, step, 2);
    let lines = counted.lines(true, TILES);
    assert!(
        !lines.iter().any(|line| line.contains("DidNotProduceFrame")),
        "expected no DidNotProduceFrame with --wait-for-all-pipeline-stages-before-draw, got {lines:?}"
    );
    assert!(
        lines.contains(
            &"2 Send CompositorFrameSinkMsg::SubmitCompositorFrame [Compositor]".to_owned()
        ),
        "expected both slow frames to commit on their own BeginFrame, got {lines:?}"
    );
}

/// Ten frames of a canvas drawn every frame: the same five messages a
/// frame as a box moved, and the one tile under the canvas copied once
/// onto the GPU. The canvas is painted into the page's layer, so only the
/// tile it covers is rastered again; none of its bitmap goes to Viz.
#[test]
fn a_canvas_drawn_ten_frames() {
    let page = "<!DOCTYPE html><body style='margin: 0'>\
        <canvas id=c width=100 height=100 style='display: block'></canvas>";
    let routes = [("/", Route::ok("text/html", page))];
    // Two colors, so the tile isn't one color (which goes to Viz as its
    // color, not its pixels).
    let setup = "const ctx = document.getElementById('c').getContext('2d');";
    let step = "ctx.fillStyle = `rgb(${n * 10}, 0, 0)`;
                ctx.fillRect(0, 0, 100, 50);
                ctx.fillStyle = 'blue';
                ctx.fillRect(0, 50, 100, 50);";
    let counted = count_frames("canvas-frames", PROCESS, &routes, setup, step, 10);
    assert_eq!(counted.lines(true, TILES), TEN_FRAMES_IN_A_GPU_PROCESS);
}

/// A mouse press the browser's UI thread sends the page, which listens
/// for it: the event to the compositor, which hands it to the main thread
/// and answers; the main thread tells the browser of the user's
/// activation, twice. Each answer goes through the browser's IO thread to
/// its UI thread.
#[test]
fn a_mouse_press() {
    let page = "<!DOCTYPE html><script>addEventListener('mousedown', () => {});</script>";
    let routes = [("/", Route::ok("text/html", page))];
    let press = |browser: &mut Browser, session: &str| {
        let mark = |browser: &mut Browser, name: &str| {
            let body = format!("performance.mark('{name}')");
            script(browser, session, &body, json!([])).unwrap();
        };
        mark(browser, "before");
        let press = json!({
            "type": "mousePressed", "x": 10, "y": 10, "button": "left", "clickCount": 1,
        });
        browser
            .call(Some(session), "Input.dispatchMouseEvent", press)
            .unwrap();
        mark(browser, "after");
    };
    let counted = count_with("mouse-press", PROCESS, &routes, "/", MARKS, press);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive CompositorMsg::HandleInputEvent [Chrome_ChildIOThread]",
            "1 Receive CompositorMsg::HandleInputEvent [Compositor]",
            "1 Receive RendererHostMsg::DidReceiveUserActivation [Chrome_IOThread]",
            "1 Receive RendererHostMsg::DidReceiveUserActivation [main]",
            "1 Receive RendererHostMsg::InputEventAck [Chrome_IOThread]",
            "1 Receive RendererHostMsg::InputEventAck [main]",
            "1 Receive RendererHostMsg::UpdateUserActivationState [Chrome_IOThread]",
            "1 Receive RendererHostMsg::UpdateUserActivationState [main]",
            "1 Send CompositorMsg::HandleInputEvent [main]",
            "1 Send RendererHostMsg::DidReceiveUserActivation [CrRendererMain]",
            "1 Send RendererHostMsg::InputEventAck [Compositor]",
            "1 Send RendererHostMsg::UpdateUserActivationState [CrRendererMain]",
        ]
    );
    let counted = count_with("mouse-press", THREADS, &routes, "/", MARKS, press);
    assert_eq!(
        counted.lines(false, KIB),
        [
            "1 Receive CompositorMsg::HandleInputEvent [Compositor]",
            "1 Receive RendererHostMsg::DidReceiveUserActivation [Chrome_IOThread]",
            "1 Receive RendererHostMsg::DidReceiveUserActivation [main]",
            "1 Receive RendererHostMsg::InputEventAck [Chrome_IOThread]",
            "1 Receive RendererHostMsg::InputEventAck [main]",
            "1 Receive RendererHostMsg::UpdateUserActivationState [Chrome_IOThread]",
            "1 Receive RendererHostMsg::UpdateUserActivationState [main]",
            "1 Send CompositorMsg::HandleInputEvent [main]",
            "1 Send RendererHostMsg::DidReceiveUserActivation [CrRendererMain]",
            "1 Send RendererHostMsg::InputEventAck [Compositor]",
            "1 Send RendererHostMsg::UpdateUserActivationState [CrRendererMain]",
        ]
    );
}

#[test]
fn canonical_thread_normalizes_platform_names() {
    assert_eq!(canonical_thread("Chrome_ChildIOT"), "Chrome_ChildIOThread");
    assert_eq!(
        canonical_thread("Chrome_ChildIOThread"),
        "Chrome_ChildIOThread"
    );
    assert_eq!(
        canonical_thread("DedicatedWorker"),
        "DedicatedWorker thread"
    );
    assert_eq!(
        canonical_thread("DedicatedWorker thread"),
        "DedicatedWorker thread"
    );
    assert_eq!(canonical_thread("VizCompositorTh"), "VizCompositorThread");
    assert_eq!(
        canonical_thread("VizCompositorThread"),
        "VizCompositorThread"
    );
    assert_eq!(canonical_thread("machopo"), "main");
    assert_eq!(canonical_thread("main"), "main");
    assert_eq!(canonical_thread(""), "main");
    assert_eq!(canonical_thread("CrRendererMain"), "CrRendererMain");
}
