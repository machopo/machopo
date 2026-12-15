//! Each document's subresources go through the loader the browser gave it
//! as it committed, whose origin their initiator is: a cross-origin child
//! frame's, a child frame's first `about:blank` (its parent's), a
//! dedicated worker's (its creator's). One the browser wouldn't take ends
//! the renderer, and the page tells nothing.

use base::AtomicSequenceNumber;
use browser::Profile;
use crossbeam_channel::Receiver;
use net::test_server::Route;
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::renderer::{RendererHostMsg, WindowOpenDisposition};

use crate::dom_storage::{partition, titles_until};
use crate::navigation::{TIMEOUT, TestTab, next_message, server, tab_in};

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
        initiator: web_contents.frame_tree().root_local_token(),
        url: protocol::BoundedUrl::try_new(other.url("/opened")).unwrap(),
        disposition: WindowOpenDisposition::NewForegroundTab,
        new_window: true,
        has_user_activation: false,
        noreferrer: false,
        referrer_policy: Default::default(),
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

fn click(web_contents: &mut TestTab, x: f32, y: f32) {
    web_contents.forward_input_event(InputEvent::mouse_down(
        x,
        y,
        MouseButton::Left,
        Modifiers::NONE,
    ));
    web_contents.forward_input_event(InputEvent::mouse_up(
        x,
        y,
        MouseButton::Left,
        Modifiers::NONE,
    ));
}

/// Waits until the latest navigation has loaded and a frame that shows it
/// has gone to Viz, so a click can hit it: `DidFinishLoad` waits for no
/// frame, and a person's input aimed at the document before, still on the
/// screen, is dropped. The frame is a visual state's, which the compositor
/// drew before the renderer answers.
fn wait_until_loaded(web_contents: &mut TestTab, host_rx: &Receiver<browser::ContentsEvent>) {
    static STATES: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
    let latest = web_contents.latest_navigation_id();
    loop {
        let msg = next_message(web_contents, host_rx, TIMEOUT).expect("page finishes load");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if navigation_id == latest)
        {
            break;
        }
    }
    let id = STATES.get_next();
    web_contents.request_visual_state(id);
    loop {
        let msg = next_message(web_contents, host_rx, TIMEOUT).expect("page is drawn");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::VisualStateReady { request_id, .. } if request_id == id) {
            return;
        }
    }
}

/// Page-initiated navigations (links, `iframe.src`, cross-frame `location`,
/// `target=_blank`, `location.reload()`, `history.back()`) send
/// `Sec-Fetch-User: ?1` when and only when the initiating window has transient
/// user activation (read without consuming).
#[test]
fn page_navigations_propagate_user_activation_for_sec_fetch_user() {
    let other = server(&[
        ("/x-initial", Route::ok("text/html", "<title>x0</title>")),
        (
            "/x-navigated",
            Route::ok(
                "text/html",
                "<script>parent.postMessage('x-nav-done', '*');</script>",
            ),
        ),
    ]);
    let home = format!(
        r#"<!DOCTYPE html>
<style>
  html, body {{ margin: 0; padding: 0; }}
  a, button {{ display: block; width: 200px; height: 30px; margin: 0; padding: 0; border: 0; }}
  iframe {{ width: 10px; height: 10px; border: 0; }}
</style>
<a id="link" href="/clicked">go</a>
<button id="iframe-btn">iframe</button>
<a id="blank" href="/blank" target="_blank">blank</a>
<button id="xframe-btn">xframe</button>
<button id="reload-btn">reload</button>
<iframe id="unactivated" src="/iframe-unactivated"></iframe>
<iframe id="cross" src="{}"></iframe>
<script>
onmessage = (e) => {{ document.title = e.data; }};
document.getElementById('iframe-btn').onclick = () => {{
  const f = document.createElement('iframe');
  f.onload = () => {{
    document.title = 'iframe-activated:' + navigator.userActivation.isActive;
  }};
  f.src = '/iframe-activated';
  document.body.append(f);
}};
document.getElementById('xframe-btn').onclick = () => {{
  document.getElementById('cross').contentWindow.location = '{}';
}};
document.getElementById('reload-btn').onclick = () => {{
  location.reload();
}};
</script>"#,
        other.url("/x-initial"),
        other.url("/x-navigated"),
    );
    let main = server(&[
        (
            "/",
            Route::ok("text/html", home).with_header("Cache-Control", "no-store"),
        ),
        ("/iframe-unactivated", Route::ok("text/html", "u")),
        ("/iframe-activated", Route::ok("text/html", "a")),
        ("/blank", Route::ok("text/html", "<title>blank-ok</title>")),
        (
            "/clicked",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<style>html, body { margin: 0; } button { display: block; width: 200px; height: 30px; border: 0; }</style>
<button id="back" onclick="history.back()">back</button>
<title>clicked</title>"#,
            )
            .with_header("Cache-Control", "no-store"),
        ),
        (
            "/auto-back",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>history.back();</script>",
            ),
        ),
        (
            "/auto-reload",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>if (!location.hash) { location.hash = '#1'; location.reload(); } else { document.title = 'reloaded'; }</script>",
            ),
        ),
    ]);

    let sec_user = |srv: &net::test_server::TestServer, path: &str| {
        srv.requests()
            .into_iter()
            .rfind(|r| r.target == path)
            .unwrap_or_else(|| panic!("no request for {path}"))
            .header("sec-fetch-user")
            .map(str::to_owned)
    };
    let sec_site = |srv: &net::test_server::TestServer, path: &str| {
        srv.requests()
            .into_iter()
            .rfind(|r| r.target == path)
            .unwrap_or_else(|| panic!("no request for {path}"))
            .header("sec-fetch-site")
            .map(str::to_owned)
    };

    let part = partition(&Profile::in_memory());
    let (mut web_contents, host_rx) = tab_in(part.clone());
    web_contents.resize(gfx::Size::new(300, 300), 1.0);
    web_contents.navigate(main.url("/"));
    wait_until_loaded(&mut web_contents, &host_rx);

    // 1. Parser-inserted iframe (no activation) omits `Sec-Fetch-User`.
    assert_eq!(sec_user(&main, "/iframe-unactivated"), None);

    // 2. Click triggers `iframe.src`: sends `?1` and does NOT consume transient activation.
    click(&mut web_contents, 10.0, 45.0);
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t
            .starts_with("iframe-activated:")),
        "iframe-activated:true"
    );
    assert_eq!(sec_user(&main, "/iframe-activated").as_deref(), Some("?1"));

    // 3. Click on `<a target=_blank>` propagates activation through `CreateNewWindow` -> `navigate_opened`.
    web_contents.set_opens_windows(true);
    click(&mut web_contents, 10.0, 75.0);
    let new_windows = loop {
        let msg =
            next_message(&mut web_contents, &host_rx, TIMEOUT).expect("CreateNewWindow arrives");
        web_contents.on_renderer_message(&msg);
        let new_windows = web_contents.take_new_windows();
        if !new_windows.is_empty() {
            break new_windows;
        }
    };
    let [params] = <[_; 1]>::try_from(new_windows).expect("one new window");
    assert!(
        params.noopener,
        "_blank without rel=opener implies noopener"
    );
    web_contents.window_ignored(&params).unwrap();
    let opened = params.open_url_params();
    let (mut opened_tab, opened_rx) = tab_in(part);
    opened_tab.navigate_opened(&opened);
    assert_eq!(
        titles_until(&mut opened_tab, &opened_rx, |t| t == "blank-ok"),
        "blank-ok"
    );
    assert_eq!(sec_user(&main, "/blank").as_deref(), Some("?1"));
    assert_eq!(sec_site(&main, "/blank").as_deref(), Some("same-origin"));
    opened_tab.shutdown();

    // 4. Cross-frame navigation by an activated parent reads the INITIATOR's
    // activation (not the cross-origin target iframe's, which is not activated).
    click(&mut web_contents, 10.0, 105.0);
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t == "x-nav-done"),
        "x-nav-done"
    );
    assert_eq!(sec_user(&other, "/x-navigated").as_deref(), Some("?1"));

    // 5. Activated `location.reload()` sends `Sec-Fetch-Site: same-origin` and `Sec-Fetch-User: ?1`.
    let reloads_before = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/")
        .count();
    click(&mut web_contents, 10.0, 135.0);
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("reload finishes");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidFinishLoad { .. })
            && main
                .requests()
                .into_iter()
                .filter(|r| r.target == "/")
                .count()
                > reloads_before
        {
            break;
        }
    }
    assert_eq!(sec_site(&main, "/").as_deref(), Some("same-origin"));
    assert_eq!(sec_user(&main, "/").as_deref(), Some("?1"));

    // 6. Unactivated `location.reload()` omits `Sec-Fetch-User`.
    let mut saw_unactivated_reload = false;
    web_contents.navigate(main.url("/auto-reload"));
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t == "reloaded"),
        "reloaded"
    );
    let auto_reloads: Vec<_> = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/auto-reload")
        .collect();
    if auto_reloads.len() >= 2 {
        assert_eq!(
            auto_reloads[1].header("sec-fetch-site"),
            Some("same-origin")
        );
        assert_eq!(auto_reloads[1].header("sec-fetch-user"), None);
        saw_unactivated_reload = true;
    }
    assert!(
        saw_unactivated_reload,
        "expected two requests to /auto-reload"
    );

    // 7. Click `<a href="/clicked">` sends `Sec-Fetch-User: ?1`, then test
    // activated `history.back()`, browser `go_forward()`, and unactivated `history.back()`.
    web_contents.navigate(main.url("/"));
    wait_until_loaded(&mut web_contents, &host_rx);
    click(&mut web_contents, 10.0, 15.0);
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t == "clicked"),
        "clicked"
    );
    wait_until_loaded(&mut web_contents, &host_rx);
    assert_eq!(sec_site(&main, "/clicked").as_deref(), Some("same-origin"));
    assert_eq!(sec_user(&main, "/clicked").as_deref(), Some("?1"));

    // Click `#back` to trigger user-activated `history.back()`.
    let home_count = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/")
        .count();
    click(&mut web_contents, 10.0, 15.0);
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("back finishes");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidFinishLoad { .. })
            && main
                .requests()
                .into_iter()
                .filter(|r| r.target == "/")
                .count()
                > home_count
        {
            break;
        }
    }
    assert_eq!(sec_user(&main, "/").as_deref(), Some("?1"));

    // Browser `go_forward()` sends `Sec-Fetch-User: ?1`.
    let clicked_count = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/clicked")
        .count();
    assert!(web_contents.go_forward());
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t == "clicked"),
        "clicked"
    );
    assert!(
        main.requests()
            .into_iter()
            .filter(|r| r.target == "/clicked")
            .count()
            > clicked_count
    );
    assert_eq!(sec_user(&main, "/clicked").as_deref(), Some("?1"));

    // Unactivated `history.back()` omits `Sec-Fetch-User`.
    let clicked_count = main
        .requests()
        .into_iter()
        .filter(|r| r.target == "/clicked")
        .count();
    web_contents.navigate(main.url("/auto-back"));
    assert_eq!(
        titles_until(&mut web_contents, &host_rx, |t| t == "clicked"),
        "clicked"
    );
    assert!(
        main.requests()
            .into_iter()
            .filter(|r| r.target == "/clicked")
            .count()
            > clicked_count
    );
    assert_eq!(sec_user(&main, "/clicked"), None);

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
