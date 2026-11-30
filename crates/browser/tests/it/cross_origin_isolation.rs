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
requestIdleCallback((deadline) => {{
  const left = [];
  for (let i = 0; i < 2000; i++) left.push(deadline.timeRemaining());
  tell('idle', left.some((time) => Math.round(time * 1000) % 100 != 0));
}});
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
