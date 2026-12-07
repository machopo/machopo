//! Cross-origin isolation as a page sees it: a top-level document of
//! `Cross-Origin-Opener-Policy: same-origin` and a
//! `Cross-Origin-Embedder-Policy` compatible with it (on `127.0.0.1`, a
//! secure context) has the cross-origin isolated capability, and so do its
//! same-origin child frames and its dedicated workers (but one of a `data:`
//! URL), not its cross-origin child frames (`cross-origin-isolated`'s
//! default allowlist, `self`); its times are 5 µs fine, and each realm
//! with it, and none without, has `SharedArrayBuffer`. A window's agent
//! never blocks: `Atomics.wait` throws on the main thread.

use net::test_server::Route;

use crate::navigation::server;

/// What a realm tells of itself: its `crossOriginIsolated`, if it has
/// `SharedArrayBuffer` exactly when that is true, else `mismatch`.
const TOLD: &str = "(self.crossOriginIsolated === (typeof SharedArrayBuffer == 'function') \
                    ? self.crossOriginIsolated : 'mismatch')";

/// What a page tells of its realms, as its title (each realm's
/// `crossOriginIsolated` as `TOLD` has it): `self`'s, its `origin`, its `srcdoc` child's, its initial
/// `about:blank` child's (`blank`), its cross-origin child's (`child`), a
/// child of its origin in a window of its own (`same`: first of another
/// origin, whose window it doesn't take), its worker's and its `data:` URL
/// worker's, whether `performance.now()` gave a time finer than 100 µs, and
/// an idle callback's `timeRemaining()` (`idle`), and what `Atomics.wait`
/// on its main thread does.
fn page(child: &str) -> String {
    format!(
        r#"<!DOCTYPE html><iframe id=s srcdoc='<p>srcdoc</p>'></iframe><iframe id=b></iframe><iframe id=c src='{child}'></iframe><iframe id=n src='{child}'></iframe><script>
const told = {{}};
const tell = (what, value) => {{
  told[what] = value;
  if (Object.keys(told).length == 11) document.title = JSON.stringify(told, Object.keys(told).sort());
}};
const toldOf = (w) => w.crossOriginIsolated === (typeof w.SharedArrayBuffer == 'function') ? w.crossOriginIsolated : 'mismatch';
tell('self', toldOf(self));
tell('blank', toldOf(b.contentWindow));
tell('origin', self.origin == location.origin);
const times = [];
for (let i = 0; i < 2000; i++) times.push(performance.now());
tell('fine', times.some((time) => Math.round(time * 1000) % 100 != 0));
const checkIdle = (deadline) => {{
  const left = [];
  for (let i = 0; i < 2000; i++) left.push(deadline.timeRemaining());
  // On a busy runner the idle period may already be nearly over (returning 0,
  // a multiple of 100 µs regardless of resolution): wait for a period with
  // time remaining so the loop samples across ticks.
  if (left[0] < 1) {{
    requestIdleCallback(checkIdle);
    return;
  }}
  tell('idle', left.some((time) => Math.round(time * 1000) % 100 != 0));
}};
requestIdleCallback(checkIdle);
try {{
  Atomics.wait(new Int32Array(new WebAssembly.Memory({{initial: 1, maximum: 1, shared: true}}).buffer), 0, 0, 0);
  tell('wait', 'waited');
}} catch (e) {{
  tell('wait', e.name);
}}
const worker = (url, what) => {{
  const w = new Worker(url);
  w.onmessage = (e) => tell(what, e.data);
  w.onerror = () => tell(what, 'error');
}};
worker('/worker.js', 'worker');
worker(`data:text/javascript,postMessage{TOLD}`, 'data');
onmessage = (e) => tell(e.data[0], e.data[1]);
n.onload = () => {{
  if (!n.dataset.went) {{
    n.dataset.went = '1';
    n.src = '/same';
  }}
}};
onload = () => tell('srcdoc', toldOf(s.contentWindow));
</script>"#
    )
}

#[test]
fn isolated_documents_and_workers_have_the_capability() {
    let child_route = Route::ok(
        "text/html",
        format!("<script>parent.postMessage(['child', {TOLD}], '*')</script>"),
    )
    .with_header("Cross-Origin-Resource-Policy", "cross-origin")
    .with_header("Cross-Origin-Embedder-Policy", "require-corp");
    let children = server(&[("/child", child_route)]);
    let child = children.url("/child").replace("127.0.0.1", "localhost");
    let worker = Route::ok("text/javascript", format!("postMessage{TOLD}"))
        .with_header("Cross-Origin-Embedder-Policy", "require-corp");
    let server = server(&[
        (
            "/isolated",
            Route::ok("text/html", page(&child))
                .with_header("Cross-Origin-Opener-Policy", "same-origin")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        ("/plain", Route::ok("text/html", page(&child))),
        (
            "/same",
            Route::ok(
                "text/html",
                format!("<script>parent.postMessage(['same', {TOLD}], '*')</script>"),
            )
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        ("/worker.js", worker),
    ]);
    for (path, expected) in [
        (
            "/isolated",
            r#"{"blank":true,"child":false,"data":false,"fine":true,"idle":true,"origin":true,"same":true,"self":true,"srcdoc":true,"wait":"TypeError","worker":true}"#,
        ),
        (
            "/plain",
            r#"{"blank":false,"child":false,"data":false,"fine":false,"idle":false,"origin":true,"same":false,"self":false,"srcdoc":false,"wait":"TypeError","worker":false}"#,
        ),
    ] {
        let (mut web_contents, host_rx) = crate::navigation::tab_in(crate::dom_storage::partition(
            &browser::Profile::in_memory(),
        ));
        web_contents.navigate(server.url(path));
        assert_eq!(
            crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
                .starts_with('{')),
            expected,
            "{path}"
        );
        web_contents.shutdown();
    }
}

/// A popup of a cross-origin isolated page, of its origin, is of its
/// isolated group: its initial `about:blank`'s loader, in its opener's
/// renderer, is of the same isolation as the renderer's lock (a popup of
/// another would be refused one, and not made).
#[test]
fn an_isolated_pages_popup_is_of_its_group() {
    use crate::cross_origin_opener_policy::Tabs;
    let server = server(&[(
        "/",
        Route::ok("text/html", "<p>opener</p>")
            .with_header("Cross-Origin-Opener-Policy", "same-origin")
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
    )]);
    let mut tabs = Tabs::new();
    let mut opener = tabs.tab(0);
    tabs.load(0, &mut [&mut opener], &server.url("/"));
    let frame = opener.frame_tree().root_local_token();
    let popup = tabs.popup(&mut opener, frame, 1, "popup");
    let tree = popup.frame_tree();
    assert_eq!(
        tree.opener_policy(tree.root()),
        net::cross_origin_opener_policy::CrossOriginOpenerPolicy::SameOriginPlusCoep
    );
    assert_eq!(popup.browsing_instance(), opener.browsing_instance());
}

/// A cross-origin isolated page's `SharedArrayBuffer` is shared with what
/// is of its agent cluster: its dedicated workers (another thread: the
/// worker's store is the page's), one of a `data:` URL too (of an opaque
/// origin, in its owner's agent cluster), a child frame of its origin and a
/// `MessageChannel` of its own see the same memory; a child frame of
/// another origin, of another agent cluster, gets a `messageerror` instead.
#[test]
fn an_isolated_pages_memory_is_shared_within_its_agent_cluster() {
    let writes = "onmessage = (e) => { \
                  Atomics.store(new Int32Array(e.data[1]), e.data[2], 7); \
                  postMessage(e.data[0]); }";
    let child_writes = "<script>onmessage = (e) => { \
                        Atomics.store(new Int32Array(e.data[1]), e.data[2], 7); \
                        parent.postMessage(e.data[0], '*'); }; \
                        onmessageerror = () => parent.postMessage('messageerror', '*');\
                        parent.postMessage('ready', '*');</script>";
    let children = server(&[(
        "/child",
        Route::ok("text/html", child_writes)
            .with_header("Cross-Origin-Resource-Policy", "cross-origin")
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
    )]);
    let other = children.url("/child").replace("127.0.0.1", "localhost");
    let page = format!(
        r#"<!DOCTYPE html><iframe id=same src='/same'></iframe><iframe id=other src='{other}'></iframe><script>
const memory = new Int32Array(new SharedArrayBuffer(20));
const WRITES = {writes:?};
const told = {{}};
const tell = (what, value) => {{
  told[what] = value;
  if (Object.keys(told).length == 5) document.title = JSON.stringify(told, Object.keys(told).sort());
}};
const worker = new Worker('/worker.js');
worker.onmessage = (e) => tell(e.data, Atomics.load(memory, 0));
worker.postMessage(['worker', memory.buffer, 0]);
const data = new Worker(`data:text/javascript,${{encodeURIComponent(WRITES)}}`);
data.onmessage = (e) => tell(e.data, Atomics.load(memory, 4));
data.postMessage(['data', memory.buffer, 4]);
const channel = new MessageChannel();
channel.port2.onmessage = (e) => {{
  new Int32Array(e.data)[1] = 7;
  tell('channel', memory[1]);
}};
channel.port1.postMessage(memory.buffer);
let ready = 0;
onmessage = (e) => {{
  if (e.data == 'ready') {{
    if (++ready == 2) {{
      same.contentWindow.postMessage(['same', memory.buffer, 2], '*');
      other.contentWindow.postMessage(['other', memory.buffer, 3], '*');
    }}
  }} else if (e.data == 'same') {{
    tell('same', Atomics.load(memory, 2));
  }} else {{
    tell(e.data == 'messageerror' ? 'other' : e.data, e.data);
  }}
}};
</script>"#
    );
    let server = server(&[
        (
            "/",
            Route::ok("text/html", page)
                .with_header("Cross-Origin-Opener-Policy", "same-origin")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/same",
            Route::ok("text/html", child_writes)
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/worker.js",
            Route::ok("text/javascript", writes)
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
    ]);
    let (mut web_contents, host_rx) =
        crate::navigation::tab_in(crate::dom_storage::partition(&browser::Profile::in_memory()));
    web_contents.navigate(server.url("/"));
    assert_eq!(
        crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
            .starts_with('{')),
        r#"{"channel":7,"data":7,"other":"messageerror","same":7,"worker":7}"#
    );
    web_contents.shutdown();
}

/// W3C Secure Contexts end-to-end across OOPIFs and local schemes:
/// - `http://a.localhost` (trustworthy top-level): `true` (with `WakeLock` and
///   `crypto.randomUUID`).
/// - Sandboxed `http://a.localhost` child (`sandbox="allow-scripts"`): still
///   `true` (URL, not sandboxed opaque origin, governs trustworthiness).
/// - `about:srcdoc`, initial `about:blank`, `data:`, and `blob:` children under
///   `a.localhost`: `true`; a `data:` child creating a `blob:null/...`
///   dedicated worker: `true` (opaque blob origin inherits owner security).
/// - `http://insecure.test` child (OOPIF): `false` (no `WakeLock`, no
///   `randomUUID`).
/// - `http://b.localhost` grandchild inside `http://insecure.test` (OOPIF back
///   to a trustworthy origin): `false` (insecure ancestor poisons the chain).
/// - `data:` and `about:srcdoc` grandchildren inside `http://insecure.test`:
///   `false`.
/// - `http://a.localhost` top-level `window` dedicated worker: `true`;
///   `http://insecure.test` dedicated worker: `false`.
#[test]
fn secure_context_propagates_across_ancestor_chain_sandbox_local_schemes_and_workers() {
    let report = "const ok = (w) => w.isSecureContext === ('WakeLock' in w) \
                  && w.isSecureContext === ('wakeLock' in w.navigator) \
                  && w.isSecureContext === ('randomUUID' in w.crypto) \
                  ? w.isSecureContext : 'mismatch';";
    let srv = server(&[
        (
            "/sandboxed",
            Route::ok(
                "text/html",
                format!(
                    "<script>{report} parent.postMessage(['sandboxed', ok(self)], '*');</script>"
                ),
            ),
        ),
        (
            "/grandchild",
            Route::ok(
                "text/html",
                format!(
                    "<script>{report} top.postMessage(['grandchild_local', ok(self)], '*');</script>"
                ),
            ),
        ),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "postMessage(self.isSecureContext === ('randomUUID' in crypto) ? self.isSecureContext : 'mismatch');",
            ),
        ),
        (
            "/insecure_worker.js",
            Route::ok(
                "text/javascript",
                "postMessage(self.isSecureContext === ('randomUUID' in crypto) ? self.isSecureContext : 'mismatch');",
            ),
        ),
    ]);
    let grandchild_url = srv.url_for_host("b.localhost", "/grandchild");
    let insecure_srv = server(&[
        (
            "/mid",
            Route::ok(
                "text/html",
                format!(
                    r#"<!DOCTYPE html>
<iframe src="{grandchild_url}"></iframe>
<iframe srcdoc="<script>{report} top.postMessage(['mid_srcdoc', ok(self)], '*');</script>"></iframe>
<iframe src="data:text/html,<script>top.postMessage(['mid_data', self.isSecureContext], '*');</script>"></iframe>
<script>
{report}
top.postMessage(['mid', ok(self)], '*');
const w = new Worker('/insecure_worker.js');
w.onmessage = (e) => top.postMessage(['mid_worker', e.data], '*');
</script>"#
                ),
            ),
        ),
        (
            "/insecure_worker.js",
            Route::ok(
                "text/javascript",
                "postMessage(self.isSecureContext === ('randomUUID' in crypto) ? self.isSecureContext : 'mismatch');",
            ),
        ),
    ]);
    let mid_url = insecure_srv.url_for_host("insecure.test", "/mid");
    let sandboxed_url = srv.url_for_host("a.localhost", "/sandboxed");
    let top_srv = server(&[
        (
            "/top",
            Route::ok(
                "text/html",
                format!(
                    r#"<!DOCTYPE html>
<iframe id="blank"></iframe>
<iframe id="srcdoc" srcdoc="<script>{report} top.postMessage(['srcdoc', ok(self)], '*');</script>"></iframe>
<iframe sandbox="allow-scripts" src="{sandboxed_url}"></iframe>
<iframe src="{mid_url}"></iframe>
<iframe id="data" src="data:text/html,<script>
  const b = URL.createObjectURL(new Blob(['postMessage(self.isSecureContext && typeof crypto.randomUUID === &quot;function&quot;)'], {{type:'text/javascript'}}));
  const w = new Worker(b);
  w.onmessage = (e) => top.postMessage(['data_blob_worker', self.isSecureContext && e.data], '*');
</script>"></iframe>
<script>
{report}
const told = {{}};
const tell = (k, v) => {{
  told[k] = v;
  if (Object.keys(told).length === 12) {{
    document.title = JSON.stringify(told, Object.keys(told).sort());
  }}
}};
tell('self', ok(self));
tell('blank', ok(blank.contentWindow));
const bf = document.createElement('iframe');
bf.src = URL.createObjectURL(new Blob(['<script>top.postMessage(["blob", self.isSecureContext], "*")<\/script>'], {{type: 'text/html'}}));
document.body.appendChild(bf);
const w = new Worker('/worker.js');
w.onmessage = (e) => tell('worker', e.data);
onmessage = (e) => tell(e.data[0], e.data[1]);
</script>"#
                ),
            ),
        ),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "postMessage(self.isSecureContext === ('randomUUID' in crypto) ? self.isSecureContext : 'mismatch');",
            ),
        ),
    ]);
    let partition = browser::StoragePartition::new(
        &browser::Profile::in_memory(),
        browser::NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: browser::HostMappingRules::parse(
                "MAP *.localhost 127.0.0.1, MAP *.test 127.0.0.1",
            )
            .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts");
    let (mut web_contents, host_rx) = crate::navigation::tab_in(partition);
    web_contents.navigate(top_srv.url_for_host("a.localhost", "/top"));
    assert_eq!(
        crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
            .starts_with('{')),
        r#"{"blank":true,"blob":true,"data_blob_worker":true,"grandchild_local":false,"mid":false,"mid_data":false,"mid_srcdoc":false,"mid_worker":false,"sandboxed":true,"self":true,"srcdoc":true,"worker":true}"#
    );
    web_contents.shutdown();
}
