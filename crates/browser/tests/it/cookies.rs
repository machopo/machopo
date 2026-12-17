//! Cookies through the browser: a page's response sets them, its
//! subresources and later navigations send them, by the trusted params the
//! browser gives each request (a navigation's by its frame, a document's
//! loads by its loader). A cross-site child frame's are a third party's:
//! neither kept nor sent.

use browser::{NetworkContextParams, Profile, StoragePartition};
use net::test_server::{Route, TestServer};
use protocol::renderer::{RendererHostMsg, WindowOpenDisposition};

use crate::dom_storage::titles_until;
use crate::navigation::{server, tab_in};

fn partition() -> StoragePartition {
    partition_of(&Profile::in_memory())
}

fn partition_of(profile: &Profile) -> StoragePartition {
    partition_with_crypto(
        profile,
        profile.dir().map(|_| browser::mock_cookie_crypto()),
    )
}

fn partition_with_crypto(
    profile: &Profile,
    cookie_crypto: Option<std::sync::Arc<dyn browser::CookieCryptoDelegate>>,
) -> StoragePartition {
    StoragePartition::new(
        profile,
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: net::HostMappingRules::parse("MAP *.localhost 127.0.0.1").unwrap(),
            cookie_crypto,
            ..Default::default()
        },
    )
    .unwrap()
}

/// The `Cookie` header `server` last had with a request for `target`.
fn sent(server: &TestServer, target: &str) -> Option<String> {
    server
        .requests()
        .into_iter()
        .rfind(|request| request.target == target)
        .and_then(|request| request.header("cookie").map(str::to_owned))
}

/// A page sets a cookie with its response; its image sends it. Its child
/// frame of another site sets one too, which a page of that site doesn't
/// get later: a third party's cookies are neither sent nor kept.
#[test]
fn a_pages_cookies_and_a_third_partys() {
    let server = server(&[
        (
            "/page",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><img src="/image"><script>
let loads = 0;
const loaded = () => { if (++loads == 3) document.title = 'loaded'; };
document.querySelector('img').onerror = loaded;
const frame = document.createElement('iframe');
frame.onload = loaded;
frame.src = `http://b.localhost:${location.port}/frame`;
document.body.append(frame);
onload = loaded;
</script>"#,
            )
            .with_header("Set-Cookie", "first=1"),
        ),
        ("/image", Route::ok("text/plain", "not an image")),
        (
            "/frame",
            Route::ok("text/html", "frame")
                .with_header("Set-Cookie", "third=1; SameSite=None; Secure"),
        ),
        (
            "/check",
            Route::ok("text/html", "<script>document.title = 'checked'</script>"),
        ),
    ]);
    let (mut web_contents, host_rx) = tab_in(partition());
    web_contents.navigate(server.url_for_host("a.localhost", "/page"));
    titles_until(&mut web_contents, &host_rx, |title| title == "loaded");
    assert_eq!(sent(&server, "/image").as_deref(), Some("first=1"));
    web_contents.navigate(server.url_for_host("b.localhost", "/check"));
    titles_until(&mut web_contents, &host_rx, |title| title == "checked");
    assert_eq!(sent(&server, "/check").as_deref(), None);
    web_contents.shutdown();
}

/// A profile's folder keeps its persistent cookies: the storage of the
/// profile opened again, once the one before has gone, sends them.
#[test]
fn a_profiles_cookies_outlast_its_storage() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("browser-cookies")
        .join("outlast");
    let _ = std::fs::remove_dir_all(&dir);
    let server = server(&[
        (
            "/set",
            Route::ok("text/html", "<script>document.title = 'set'</script>")
                .with_header("Set-Cookie", "kept=1; Max-Age=3600"),
        ),
        (
            "/check",
            Route::ok("text/html", "<script>document.title = 'checked'</script>"),
        ),
    ]);
    {
        let profile = Profile::open(&dir).unwrap();
        let (mut web_contents, host_rx) = tab_in(partition_of(&profile));
        web_contents.navigate(server.url_for_host("a.localhost", "/set"));
        titles_until(&mut web_contents, &host_rx, |title| title == "set");
        web_contents.shutdown();
    }
    let profile = Profile::open(&dir).unwrap();
    let (mut web_contents, host_rx) = tab_in(partition_of(&profile));
    web_contents.navigate(server.url_for_host("a.localhost", "/check"));
    titles_until(&mut web_contents, &host_rx, |title| title == "checked");
    assert_eq!(sent(&server, "/check").as_deref(), Some("kept=1"));
    web_contents.shutdown();
}

/// On-disk cookies are stored encrypted (no plaintext value in the `Cookies`
/// file), an unavailable keystore leaves the existing database untouched
/// byte-for-byte, and a mismatched master key moves the unreadable file aside
/// as `Cookies.undecryptable`.
#[test]
fn a_profiles_cookies_are_encrypted_on_disk_and_fail_closed() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("browser-cookies")
        .join("encrypted-on-disk");
    let _ = std::fs::remove_dir_all(&dir);
    let secret = "browser-cookie-secret-9f8e7d6c5b4a3210";
    let set_cookie = format!("sid={secret}; Max-Age=3600");
    let server = server(&[
        (
            "/set",
            Route::ok("text/html", "<script>document.title = 'set'</script>")
                .with_header("Set-Cookie", &set_cookie),
        ),
        (
            "/check",
            Route::ok("text/html", "<script>document.title = 'checked'</script>"),
        ),
    ]);

    // 1. Persist encrypted with the default mock key.
    {
        let profile = Profile::open(&dir).unwrap();
        let (mut web_contents, host_rx) = tab_in(partition_of(&profile));
        web_contents.navigate(server.url_for_host("a.localhost", "/set"));
        titles_until(&mut web_contents, &host_rx, |title| title == "set");
        web_contents.shutdown();
    }
    let db_path = dir.join("Cookies");
    let disk_bytes = std::fs::read(&db_path).expect("Cookies file written");
    assert!(
        !disk_bytes
            .windows(secret.len())
            .any(|w| w == secret.as_bytes()),
        "cookie value must not appear in plaintext on disk"
    );

    // 2. Unavailable keystore leaves `Cookies` untouched and keeps session in memory.
    {
        let profile = Profile::open(&dir).unwrap();
        let (mut web_contents, host_rx) = tab_in(partition_with_crypto(
            &profile,
            Some(browser::failing_cookie_crypto()),
        ));
        web_contents.navigate(server.url_for_host("a.localhost", "/check"));
        titles_until(&mut web_contents, &host_rx, |title| title == "checked");
        assert_eq!(sent(&server, "/check"), None);
        web_contents.shutdown();
    }
    assert_eq!(
        std::fs::read(&db_path).expect("Cookies still exists"),
        disk_bytes,
        "unavailable keystore must leave existing Cookies untouched"
    );
    assert!(!dir.join("Cookies.undecryptable").exists());

    // 3. Reopening with the original mock key still decrypts the preserved DB.
    {
        let profile = Profile::open(&dir).unwrap();
        let (mut web_contents, host_rx) = tab_in(partition_of(&profile));
        web_contents.navigate(server.url_for_host("a.localhost", "/check"));
        titles_until(&mut web_contents, &host_rx, |title| title == "checked");
        assert_eq!(
            sent(&server, "/check").as_deref(),
            Some(format!("sid={secret}").as_str())
        );
        web_contents.shutdown();
    }

    // 4. Reopening with a different master key moves the unreadable DB aside.
    {
        let profile = Profile::open(&dir).unwrap();
        let (mut web_contents, host_rx) = tab_in(partition_with_crypto(
            &profile,
            Some(browser::mock_cookie_crypto_with_key([0x55; 32])),
        ));
        web_contents.navigate(server.url_for_host("a.localhost", "/check"));
        titles_until(&mut web_contents, &host_rx, |title| title == "checked");
        assert_eq!(sent(&server, "/check"), None);
        web_contents.shutdown();
    }
    assert!(dir.join("Cookies.undecryptable").is_file());
}

/// A profile's HTTP cache, in its cache folder (here its own folder: a
/// test's is under no user's data folder), outlasts its storage too: the
/// page and its image, fresh, come from it after the profile is opened
/// again.
#[test]
fn a_profiles_http_cache_outlasts_its_storage() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("browser-cookies")
        .join("http-cache");
    let _ = std::fs::remove_dir_all(&dir);
    let fresh = |route: Route| route.with_header("Cache-Control", "max-age=3600");
    let server = server(&[
        (
            "/page",
            fresh(Route::ok(
                "text/html",
                "<img src=/i.png onload=\"document.title = 'loaded'\">",
            )),
        ),
        (
            "/i.png",
            fresh(Route::ok("image/png", crate::loaders::PIXEL.to_vec())),
        ),
    ]);
    for _ in 0..2 {
        let profile = Profile::open(&dir).unwrap();
        assert_eq!(profile.cache_dir().as_deref(), Some(dir.as_path()));
        let (mut web_contents, host_rx) = tab_in(partition_of(&profile));
        web_contents.navigate(server.url_for_host("a.localhost", "/page"));
        titles_until(&mut web_contents, &host_rx, |title| title == "loaded");
        web_contents.shutdown();
    }
    assert!(dir.join("Cache").join("Cache").is_file());
    let hits = |target: &str| {
        server
            .requests()
            .iter()
            .filter(|request| request.target == target)
            .count()
    };
    assert_eq!((hits("/page"), hits("/i.png")), (1, 1));
}

/// `document.cookie`: script reads the page's cookies but `HttpOnly` ones,
/// and what it sets goes with the page's next request; an `about:blank`
/// iframe's document reads its creator's; a document of no browsing
/// context reads none, nor one of a frame taken out of the page.
/// `navigator.cookieEnabled` is true at the top, false in a third party's
/// iframe, whose `document.cookie` keeps no cookie it sets.
#[test]
fn document_cookie_and_cookie_enabled() {
    let server = server(&[
        (
            "/page",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
const results = [];
try {
results.push(document.cookie);
document.cookie = 'script=1';
document.cookie = 'hidden=2';
results.push(document.cookie);
const blank = document.createElement('iframe');
document.documentElement.append(blank);
results.push(blank.contentDocument.cookie);
results.push(document.implementation.createHTMLDocument('').cookie);
results.push(navigator.cookieEnabled);
fetch('/echo').then(() => {
  const same = document.createElement('iframe');
  same.src = '/echo';
  same.onload = () => {
    const detached = same.contentDocument;
    results.push(detached.cookie);
    same.remove();
    results.push(detached.cookie);
    const frame = document.createElement('iframe');
    frame.src = `http://b.localhost:${location.port}/frame`;
    frame.onload = () => { document.title = results.join('|'); };
    document.documentElement.append(frame);
  };
  document.documentElement.append(same);
});
} catch (error) { document.title = `error|${error}`; }
</script>"#,
            )
            .with_header("Set-Cookie", "http=1")
            .with_header("Set-Cookie", "hidden=1; HttpOnly"),
        ),
        ("/echo", Route::ok("text/plain", "echo")),
        ("/report", Route::ok("text/plain", "report")),
        (
            "/frame",
            Route::ok(
                "text/html",
                r#"<script>
let report;
try {
  document.cookie = 'third=1; SameSite=None; Secure';
  report = `${navigator.cookieEnabled}:${document.cookie}`;
} catch (error) { report = `error:${error}`; }
const image = new Image();
image.src = `/report?${report}`;
document.documentElement.append(image);
</script>"#,
            ),
        ),
    ]);
    let (mut web_contents, host_rx) = tab_in(partition());
    web_contents.navigate(server.url_for_host("a.localhost", "/page"));
    let title = titles_until(&mut web_contents, &host_rx, |title| title.contains('|'));
    assert_eq!(
        title,
        "http=1|http=1; script=1|http=1; script=1||true|http=1; script=1|"
    );
    let report = server
        .requests()
        .into_iter()
        .find(|request| request.target.starts_with("/report?"))
        .map(|request| request.target);
    assert_eq!(report.as_deref(), Some("/report?false:"));
    assert_eq!(
        sent(&server, "/echo").as_deref(),
        Some("http=1; hidden=1; script=1")
    );
    web_contents.shutdown();
}

/// A `file:` page's document is cookie-averse: it reads no cookies and
/// throws nothing, and `navigator.cookieEnabled` is true.
#[test]
fn a_file_pages_document_has_no_cookies() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("browser-cookies")
        .join("file");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<script>
try {
  document.cookie = 'a=1';
  document.title = `[${document.cookie}]:${navigator.cookieEnabled}`;
} catch (error) { document.title = `error:${error}`; }
</script>"#,
    )
    .unwrap();
    let (mut web_contents, host_rx) = tab_in(partition());
    web_contents.navigate(url::Url::from_file_path(&page).unwrap().to_string());
    let title = titles_until(&mut web_contents, &host_rx, |title| !title.is_empty());
    assert_eq!(title, "[]:true");
    web_contents.shutdown();
}

/// A link a page opens in a new tab is that page's navigation: to another
/// site, it sends the site's `Lax` cookies and not its `Strict` ones, as a
/// link followed in the page's own tab does; the user's own navigation
/// there sends both.
#[test]
fn a_new_tabs_navigation_is_the_pages_that_opened_it() {
    let server = server(&[
        (
            "/set",
            Route::ok("text/html", "<script>document.title = 'set'</script>")
                .with_header("Set-Cookie", "strict=1; SameSite=Strict")
                .with_header("Set-Cookie", "lax=1; SameSite=Lax"),
        ),
        (
            "/opener",
            Route::ok("text/html", "<script>document.title = 'opener'</script>"),
        ),
        (
            "/check",
            Route::ok("text/html", "<script>document.title = 'checked'</script>"),
        ),
    ]);
    let partition = partition();
    let (mut opener, opener_rx) = tab_in(partition.clone());
    opener.navigate(server.url_for_host("b.localhost", "/set"));
    titles_until(&mut opener, &opener_rx, |title| title == "set");
    opener.navigate(server.url_for_host("a.localhost", "/opener"));
    titles_until(&mut opener, &opener_rx, |title| title == "opener");
    // The renderer's, for a link of the page's (a click of the user's).
    opener.on_renderer_message(&RendererHostMsg::OpenUrl {
        initiator: opener.frame_tree().root_local_token(),
        url: protocol::BoundedUrl::try_new(server.url_for_host("b.localhost", "/check")).unwrap(),
        disposition: WindowOpenDisposition::NewForegroundTab,
        new_window: true,
        has_user_activation: false,
        noreferrer: false,
        referrer_policy: Default::default(),
    });
    let [opened] = <[_; 1]>::try_from(opener.take_opened()).expect("one new tab");
    let (mut tab, tab_rx) = tab_in(partition);
    tab.navigate_opened(&opened);
    titles_until(&mut tab, &tab_rx, |title| title == "checked");
    assert_eq!(sent(&server, "/check").as_deref(), Some("lax=1"));
    tab.navigate(server.url_for_host("b.localhost", "/check"));
    titles_until(&mut tab, &tab_rx, |title| title == "checked");
    let mut both: Vec<String> = sent(&server, "/check")
        .unwrap_or_default()
        .split("; ")
        .map(str::to_owned)
        .collect();
    both.sort();
    assert_eq!(both, ["lax=1", "strict=1"]);
    tab.shutdown();
    opener.shutdown();
}

/// A new tab a page opens at `about:blank` has the page's origin, as an
/// `about:blank` a frame navigates to has its initiator's.
#[test]
fn a_new_tabs_about_blank_is_of_the_page_that_opened_it() {
    let server = server(&[(
        "/opener",
        Route::ok("text/html", "<script>document.title = 'opener'</script>"),
    )]);
    let partition = partition();
    let (mut opener, opener_rx) = tab_in(partition.clone());
    let page = server.url_for_host("a.localhost", "/opener");
    opener.navigate(page.clone());
    titles_until(&mut opener, &opener_rx, |title| title == "opener");
    opener.on_renderer_message(&RendererHostMsg::OpenUrl {
        initiator: opener.frame_tree().root_local_token(),
        url: protocol::BoundedUrl::try_new("about:blank").unwrap(),
        disposition: WindowOpenDisposition::NewForegroundTab,
        new_window: true,
        has_user_activation: false,
        noreferrer: false,
        referrer_policy: Default::default(),
    });
    let [opened] = <[_; 1]>::try_from(opener.take_opened()).expect("one new tab");
    let (mut tab, tab_rx) = tab_in(partition);
    tab.navigate_opened(&opened);
    loop {
        let msg = crate::navigation::next_message(&mut tab, &tab_rx, crate::navigation::TIMEOUT)
            .expect("the renderer commits");
        tab.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidCommitNavigation { .. }) {
            break;
        }
    }
    let main = tab.frame_tree().root();
    assert_eq!(
        tab.frame_tree().origin(main),
        Some(&url::Url::parse(&page).unwrap().origin())
    );
    tab.shutdown();
    opener.shutdown();
}

/// A `data:` URL's worker is of an opaque origin, a cross-site context
/// (HTML's "has cross-site ancestor"): its credentialed requests send no
/// cookies, and `Origin: null`, as Chrome's do, though it goes through
/// the loader of the page that made it. The page's own send them.
#[test]
fn a_data_url_workers_requests_send_no_cookies() {
    let server = server(&[
        (
            "/page",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
const target = `${location.origin}/`;
fetch(target + 'from-page', {credentials: 'include'}).then(() => {
  const source = `fetch('${target}from-worker', {credentials: 'include', mode: 'cors'})
    .then(r => postMessage('worker ' + r.status), e => postMessage('worker ' + e));`;
  const worker = new Worker('data:text/javascript,' + encodeURIComponent(source));
  worker.onmessage = e => { document.title = e.data; };
});
</script>"#,
            )
            .with_header("Set-Cookie", "lax=1; SameSite=Lax")
            .with_header("Set-Cookie", "plain=1"),
        ),
        ("/from-page", Route::ok("text/plain", "page")),
        (
            "/from-worker",
            Route::ok("text/plain", "worker")
                .with_header("Access-Control-Allow-Origin", "null")
                .with_header("Access-Control-Allow-Credentials", "true"),
        ),
    ]);
    let (mut web_contents, host_rx) = tab_in(partition());
    web_contents.navigate(server.url_for_host("a.localhost", "/page"));
    let title = titles_until(&mut web_contents, &host_rx, |title| {
        title.starts_with("worker")
    });
    assert_eq!(title, "worker 200");
    assert_eq!(
        sent(&server, "/from-page").as_deref(),
        Some("lax=1; plain=1")
    );
    let from_worker = server
        .requests()
        .into_iter()
        .rfind(|request| request.target == "/from-worker")
        .expect("the worker's request");
    assert_eq!(from_worker.header("origin"), Some("null"));
    assert_eq!(from_worker.header("cookie"), None);
    web_contents.shutdown();
}

/// A `data:` URL's module worker's static imports are fetched from the
/// page's origin (HTML's "outside settings"), but as the worker's, an
/// opaque context's: no cookies, as Chromium's worker factory of no site
/// for cookies has it.
#[test]
fn a_data_url_module_workers_imports_send_no_cookies() {
    let server = server(&[
        (
            "/page",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
const source = `import '${location.origin}/module.js'; postMessage('imported');`;
const worker = new Worker('data:text/javascript,' + encodeURIComponent(source), {type: 'module'});
worker.onmessage = e => { document.title = e.data; };
worker.onerror = () => { document.title = 'error'; };
</script>"#,
            )
            .with_header("Set-Cookie", "plain=1"),
        ),
        (
            "/module.js",
            Route::ok("text/javascript", "export {};")
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let (mut web_contents, host_rx) = tab_in(partition());
    web_contents.navigate(server.url_for_host("a.localhost", "/page"));
    let title = titles_until(&mut web_contents, &host_rx, |title| {
        title == "imported" || title == "error"
    });
    assert_eq!(title, "imported");
    let imported = server
        .requests()
        .into_iter()
        .rfind(|request| request.target == "/module.js")
        .expect("the import's request");
    assert_eq!(imported.header("cookie"), None);
    web_contents.shutdown();
}
