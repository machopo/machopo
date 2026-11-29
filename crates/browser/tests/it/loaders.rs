//! Each document's subresources go through the loader the browser gave it
//! as it committed, whose origin their initiator is: a cross-origin child
//! frame's, a child frame's first `about:blank` (its parent's), a
//! dedicated worker's (its creator's). One the browser wouldn't take ends
//! the renderer, and the page tells nothing.

use browser::Profile;
use net::test_server::Route;
use protocol::renderer::{RendererHostMsg, WindowOpenDisposition};

use crate::dom_storage::{partition, titles_until};
use crate::navigation::{server, tab_in};

/// A page whose cross-origin child frame loads an image, whose first
/// `about:blank` child frame `fetch()`es, and whose worker `fetch()`es:
/// each answers, and the page's title tells.
#[test]
fn each_documents_loads_go_through_its_loader() {
    let other = server(&[
        (
            "/child",
            Route::ok(
                "text/html",
                r#"<img src="/pixel.png" onload="parent.postMessage('image', '*')" onerror="parent.postMessage('image failed', '*')">"#,
            ),
        ),
        ("/pixel.png", Route::ok("image/png", PIXEL.to_vec())),
    ]);
    let page = format!(
        r#"<!DOCTYPE html><iframe id=blank></iframe><script>
const told = [];
const tell = (what) => {{
  told.push(what);
  if (told.length == 3) document.title = JSON.stringify(told.sort());
}};
onmessage = (e) => tell(e.data);
blank.contentWindow.fetch('/data').then((r) => r.text()).then(tell, () => tell('blank failed'));
new Worker('/worker.js').onmessage = (e) => tell(e.data);
const child = document.createElement('iframe');
child.src = '{}';
document.body.append(child);
</script>"#,
        other.url("/child")
    );
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/data", Route::ok("text/plain", "blank")),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "fetch('/data').then((r) => r.text()).then((t) => postMessage('worker ' + t), () => postMessage('worker failed'))",
            ),
        ),
    ]);
    let (mut web_contents, host_rx) = tab_in(partition(&Profile::in_memory()));
    web_contents.navigate(server.url("/"));
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |title| title.starts_with('[')),
        r#"["blank","image","worker blank"]"#
    );
    web_contents.shutdown();
}

/// A browser navigation, its child iframe, image, stylesheet, script, worker,
/// `fetch()`, browser reload, renderer-initiated navigation, and opened-tab
/// navigation each carry the Fetch Metadata headers of their role
/// (`Sec-Fetch-Site`, `-Mode`, `-Dest`, `-User`).
#[test]
fn fetch_metadata_headers_on_navigations_and_subresources() {
    let other = server(&[
        (
            "/child",
            Route::ok(
                "text/html",
                r#"<img src="/pixel.png" onload="parent.postMessage('child-img', '*')">"#,
            ),
        ),
        ("/opened", Route::ok("text/html", "<title>opened</title>")),
        ("/pixel.png", Route::ok("image/png", PIXEL.to_vec())),
    ]);
    let page = format!(
        r#"<!DOCTYPE html>
<head>
<link rel="stylesheet" href="/style.css">
<script>
const done = [];
const mark = (what) => {{
  done.push(what);
  if (done.length === 6) document.title = JSON.stringify(done.sort());
}};
onmessage = (e) => mark(e.data);
window.onload = () => {{
  if (getComputedStyle(document.body).color === 'rgb(1, 2, 3)') mark('style');
}};
</script>
<script src="/sub.js"></script>
</head>
<body>
<script>
fetch('/data').then(() => mark('fetch'));
new Worker('/worker.js').onmessage = () => mark('worker');
const img = new Image();
img.onload = () => mark('img');
img.src = '/pixel.png';
const child = document.createElement('iframe');
child.src = '{}';
document.body.append(child);
</script>
</body>"#,
        other.url("/child")
    );
    let main = server(&[
        ("/", Route::ok("text/html", page)),
        (
            "/style.css",
            Route::ok("text/css", "body { color: rgb(1, 2, 3); }"),
        ),
        ("/sub.js", Route::ok("text/javascript", "mark('script');")),
        ("/data", Route::ok("text/plain", "ok")),
        ("/pixel.png", Route::ok("image/png", PIXEL.to_vec())),
        (
            "/worker.js",
            Route::ok("text/javascript", "postMessage('ok')"),
        ),
        (
            "/start-nav",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>location.href = '/next';</script>",
            ),
        ),
        ("/next", Route::ok("text/html", "<title>next</title>")),
    ]);

    let partition = partition(&Profile::in_memory());
    let (mut web_contents, host_rx) = tab_in(partition.clone());
    web_contents.navigate(main.url("/"));
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |title| title.starts_with('[')),
        r#"["child-img","fetch","img","script","style","worker"]"#
    );

    let sec = |srv: &net::test_server::TestServer, path: &str| {
        let req = srv
            .requests()
            .into_iter()
            .rfind(|r| r.target == path)
            .unwrap_or_else(|| panic!("no request for {path}"));
        (
            req.header("sec-fetch-site").map(str::to_owned),
            req.header("sec-fetch-mode").map(str::to_owned),
            req.header("sec-fetch-dest").map(str::to_owned),
            req.header("sec-fetch-user").map(str::to_owned),
        )
    };
    assert_eq!(
        sec(&main, "/"),
        (
            Some("none".to_owned()),
            Some("navigate".to_owned()),
            Some("document".to_owned()),
            Some("?1".to_owned()),
        )
    );
    assert_eq!(
        sec(&other, "/child"),
        (
            Some("same-site".to_owned()),
            Some("navigate".to_owned()),
            Some("iframe".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&other, "/pixel.png"),
        (
            Some("same-origin".to_owned()),
            Some("no-cors".to_owned()),
            Some("image".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&main, "/pixel.png"),
        (
            Some("same-origin".to_owned()),
            Some("no-cors".to_owned()),
            Some("image".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&main, "/style.css"),
        (
            Some("same-origin".to_owned()),
            Some("no-cors".to_owned()),
            Some("style".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&main, "/sub.js"),
        (
            Some("same-origin".to_owned()),
            Some("no-cors".to_owned()),
            Some("script".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&main, "/worker.js"),
        (
            Some("same-origin".to_owned()),
            Some("same-origin".to_owned()),
            Some("worker".to_owned()),
            None,
        )
    );
    assert_eq!(
        sec(&main, "/data"),
        (
            Some("same-origin".to_owned()),
            Some("cors".to_owned()),
            Some("empty".to_owned()),
            None,
        )
    );

    // Browser-initiated reload also sends `Sec-Fetch-Site: none` and `Sec-Fetch-User: ?1`.
    let before = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/")
        .count();
    web_contents.reload();
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |title| title.starts_with('[')),
        r#"["child-img","fetch","img","script","style","worker"]"#
    );
    let after = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/")
        .count();
    assert_eq!(after, before + 1);
    assert_eq!(
        sec(&main, "/"),
        (
            Some("none".to_owned()),
            Some("navigate".to_owned()),
            Some("document".to_owned()),
            Some("?1".to_owned()),
        )
    );

    // A new tab opened by a page uses the opener's origin (not browser `none`)
    // and does not get browser-initiated `Sec-Fetch-User` without activation.
    web_contents.on_renderer_message(&RendererHostMsg::OpenUrl {
        initiator: web_contents.devtools_frame_token(),
        url: other.url("/opened"),
        disposition: WindowOpenDisposition::NewForegroundTab,
        new_window: true,
    });
    let [opened] = <[_; 1]>::try_from(web_contents.take_opened()).expect("one new tab");
    let (mut opened_tab, opened_rx) = tab_in(partition);
    opened_tab.navigate_opened(&opened);
    assert_eq!(
        titles_until(&mut opened_tab, &opened_rx, |title| title == "opened"),
        "opened"
    );
    assert_eq!(
        sec(&other, "/opened"),
        (
            Some("same-site".to_owned()),
            Some("navigate".to_owned()),
            Some("document".to_owned()),
            None,
        )
    );
    opened_tab.shutdown();

    // Renderer-initiated navigation without user activation omits `Sec-Fetch-User`.
    web_contents.navigate(main.url("/start-nav"));
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |title| title == "next"),
        "next"
    );
    assert_eq!(
        sec(&main, "/next"),
        (
            Some("same-origin".to_owned()),
            Some("navigate".to_owned()),
            Some("document".to_owned()),
            None,
        )
    );
    web_contents.shutdown();
}

/// A 1x1 PNG.
pub(crate) const PIXEL: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
