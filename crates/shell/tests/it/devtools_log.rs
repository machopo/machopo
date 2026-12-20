//! DevTools' `Log` domain: the page's loads that got a response of 400 or
//! more, or failed, are logged whether or not DevTools is there, printed
//! to stderr, kept for a session that turns `Log` on later and told to the
//! sessions that have it on, each linked to its request in `Network`; a
//! main frame's new document starts afresh. A session that asks of
//! `Network` what machopo can't do is warned in its own log. A warning about
//! what script asked (an observer of an entry type machopo doesn't make) is
//! the page's, as a load's error is.

use net::test_server::{Route, refused_port};
use serde_json::{Value, json};

use crate::automation_pipe::server;
use crate::devtools::{evaluate, load, page};
use crate::remote_debugging::{Client, Machopo};

/// The entries of the `Log.entryAdded` events that came, in order.
fn entries(page: &mut Client) -> Vec<Value> {
    page.take_events("Log.entryAdded")
        .into_iter()
        .map(|event| event["params"]["entry"].clone())
        .collect()
}

/// The next `Log.entryAdded`'s entry.
fn next_entry(page: &mut Client) -> Value {
    page.event("Log.entryAdded")["params"]["entry"].clone()
}

const NOT_FOUND: &str =
    "Failed to load resource: the server responded with a status of 404 (Not Found)";

#[test]
fn failed_loads_are_logged_and_kept() {
    let html = "<!DOCTYPE html><img src=/missing.png><link rel=stylesheet href=/s.css>";
    let server = server(&[
        ("/", Route::ok("text/html", html)),
        ("/missing.png", Route::new(404, "no")),
        ("/s.css", Route::ok("text/css", "p {}")),
        ("/next", Route::ok("text/html", "<!DOCTYPE html>next")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    load(&mut page, &server.url("/"));
    let missing = server.url("/missing.png");
    assert_eq!(
        machopo.error_line("[console]"),
        format!("[console] {NOT_FOUND} ({missing})")
    );
    let refused_port = refused_port();
    let refused = format!("http://127.0.0.1:{}/x", refused_port.port());
    evaluate(
        &mut page,
        &format!("fetch({refused:?}).catch(() => {{}}); 0"),
        None,
    );
    assert_eq!(
        machopo.error_line("[console]"),
        format!("[console] Failed to load resource: net::ERR_CONNECTION_REFUSED ({refused})")
    );

    // Kept for a session that turns `Log` on later, before its answer.
    let enabled = page.call(None, "Log.enable", json!({}));
    assert!(enabled.get("result").is_some(), "{enabled}");
    let kept = entries(&mut page);
    assert_eq!(kept.len(), 2, "{kept:#?}");
    let (not_found, failed) = (&kept[0], &kept[1]);
    assert_eq!(not_found["source"], "network");
    assert_eq!(not_found["level"], "error");
    assert_eq!(not_found["text"], NOT_FOUND);
    assert_eq!(not_found["url"], missing.as_str());
    assert!(
        not_found["timestamp"].as_f64() > Some(1.6e12),
        "{not_found}"
    );
    assert_eq!(failed["url"], refused.as_str());
    // Each is linked to its request.
    let sent: Vec<Value> = page.take_events("Network.requestWillBeSent");
    for (entry, url) in [(not_found, &missing), (failed, &refused)] {
        let request = sent
            .iter()
            .find(|event| event["params"]["request"]["url"] == url.as_str())
            .unwrap_or_else(|| panic!("no request of {url}: {sent:#?}"));
        assert_eq!(
            entry["networkRequestId"], request["params"]["requestId"],
            "{entry}"
        );
    }

    // Told as it comes, while on.
    evaluate(
        &mut page,
        &format!("fetch({refused:?}).catch(() => {{}}); 0"),
        None,
    );
    assert_eq!(next_entry(&mut page)["url"], refused.as_str());

    // Cleared, and gone with the document.
    page.call(None, "Log.clear", json!({}));
    page.call(None, "Log.disable", json!({}));
    page.call(None, "Log.enable", json!({}));
    assert_eq!(entries(&mut page), Vec::<Value>::new());
    page.call(None, "Log.disable", json!({}));
    load(&mut page, &server.url("/"));
    load(&mut page, &server.url("/next"));
    page.call(None, "Log.enable", json!({}));
    assert_eq!(entries(&mut page), Vec::<Value>::new());
}

/// A `<link>`'s sheet that went nowhere is logged with the URL it asked
/// for (no response tells one).
#[test]
fn a_sheet_that_fails_is_logged_with_its_url() {
    let refused_port = refused_port();
    let refused = format!("http://127.0.0.1:{}/s.css", refused_port.port());
    let html = format!("<!DOCTYPE html><link rel=stylesheet href={refused:?}>");
    let server = server(&[("/", Route::ok("text/html", html))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    assert_eq!(
        machopo.error_line("[console]"),
        format!("[console] Failed to load resource: net::ERR_CONNECTION_REFUSED ({refused})")
    );
}

/// A document of 404 is logged too, linked to its navigation.
#[test]
fn a_document_not_found_is_logged() {
    let server = server(&[("/", Route::new(404, "<!DOCTYPE html>gone"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    let navigated = page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    let entry = next_entry(&mut page);
    assert_eq!(entry["text"], NOT_FOUND);
    assert_eq!(entry["url"], server.url("/").as_str());
    assert_eq!(entry["networkRequestId"], navigated["result"]["loaderId"]);
}

/// `data` as a zlib stream (`Content-Encoding: deflate`) that stops short:
/// one stored block that isn't the last, and no more.
pub(crate) fn deflate_cut_short(data: &[u8]) -> Vec<u8> {
    let length = u16::try_from(data.len()).expect("a stored block's");
    let mut stream = vec![0x78, 0x01, 0x00];
    stream.extend(length.to_le_bytes());
    stream.extend((!length).to_le_bytes());
    stream.extend(data);
    stream
}

/// A document whose body stops short after its head is logged as failed,
/// linked to its navigation (its document keeps what came).
#[test]
fn a_document_whose_body_stops_short_is_logged() {
    let server = server(&[(
        "/",
        Route::ok("text/html", deflate_cut_short(b"<!DOCTYPE html>part"))
            .with_header("Content-Encoding", "deflate"),
    )]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    let navigated = page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    let entry = next_entry(&mut page);
    assert_eq!(
        entry["text"],
        "Failed to load resource: net::ERR_CONTENT_DECODING_FAILED"
    );
    assert_eq!(entry["url"], server.url("/").as_str());
    assert_eq!(entry["networkRequestId"], navigated["result"]["loaderId"]);
}

/// Its markup is what came (`Page.getResourceContent`), once what came is
/// in: an aborted document has no `DOMContentLoaded` or `load` to tell the
/// `Page` agent of it then.
#[test]
fn a_document_whose_body_stops_short_has_what_came_as_its_content() {
    let html = "<!DOCTYPE html>part";
    let server = server(&[(
        "/",
        Route::ok("text/html", deflate_cut_short(html.as_bytes()))
            .with_header("Content-Encoding", "deflate"),
    )]);
    let machopo = Machopo::start();
    let (mut page, target) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    page.call(None, "Page.enable", json!({}));
    page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    // Logged as its end comes.
    next_entry(&mut page);
    let got = page.call(
        None,
        "Page.getResourceContent",
        json!({ "frameId": target, "url": server.url("/") }),
    );
    assert_eq!(got["result"]["content"], html, "{got}");
}

/// What machopo can't do, the renderer's `Network` and the browser's alike,
/// is answered as an error and warned of in the session's log, if it has
/// `Log` on.
#[test]
fn commands_machopo_cant_carry_out_are_warned_of() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>page"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    let headers = json!({ "headers": { "X": "1" } });
    let offline = json!({
        "offline": true,
        "latency": 0,
        "downloadThroughput": -1,
        "uploadThroughput": -1,
    });
    // Not without `Log`.
    let answer = page.call(None, "Network.setExtraHTTPHeaders", headers.clone());
    assert!(answer.get("error").is_some(), "{answer}");
    page.call(None, "Network.emulateNetworkConditions", offline.clone());
    assert!(!page.came("Log.entryAdded"));

    page.call(None, "Log.enable", json!({}));
    let answer = page.call(None, "Network.setExtraHTTPHeaders", headers);
    assert_eq!(
        answer["error"]["message"], "machopo can't add headers to requests",
        "{answer}"
    );
    let warning = next_entry(&mut page);
    assert_eq!(warning["source"], "other");
    assert_eq!(warning["level"], "warning");
    assert_eq!(
        warning["text"],
        "Network.setExtraHTTPHeaders: machopo can't add headers to requests"
    );
    let answer = page.call(None, "Network.emulateNetworkConditions", offline);
    assert!(answer.get("error").is_some(), "{answer}");
    let warning = next_entry(&mut page);
    assert_eq!(warning["level"], "warning");
    assert_eq!(
        warning["text"],
        "Network.emulateNetworkConditions: machopo can't take the network offline or throttle it"
    );
    // Not kept: another session that turns `Log` on hears of none.
    page.call(None, "Log.disable", json!({}));
    page.call(None, "Log.enable", json!({}));
    assert_eq!(entries(&mut page), Vec::<Value>::new());
}

/// What script asked that earns a warning is logged as the page's: a
/// `javascript` warning, printed and told to the session, with Chrome
/// 152's text.
#[test]
fn script_warnings_are_logged() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>page"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Log.enable", json!({}));
    evaluate(
        &mut page,
        "new PerformanceObserver(() => {}).observe({ type: 'nope' }); 0",
        None,
    );
    let text = "The entry type 'nope' does not exist or isn't supported.";
    assert_eq!(machopo.error_line("[console]"), format!("[console] {text}"));
    let entry = next_entry(&mut page);
    assert_eq!(entry["source"], "javascript");
    assert_eq!(entry["level"], "warning");
    assert_eq!(entry["text"], text);
    evaluate(
        &mut page,
        "new PerformanceObserver(() => {}).observe({ entryTypes: ['mark'], buffered: true }); 0",
        None,
    );
    let text =
        "The PerformanceObserver does not support buffered flag with the entryTypes argument.";
    assert_eq!(machopo.error_line("[console]"), format!("[console] {text}"));
    assert_eq!(next_entry(&mut page)["text"], text);
}

/// A page no DevTools session is attached to logs script's warnings too
/// (printed), as they come: those of its parser's script, and those of a
/// timer's that comes when nothing else does.
#[test]
fn script_warnings_are_logged_without_a_session() {
    let html = "<!DOCTYPE html><script>
         new PerformanceObserver(() => {}).observe({ type: 'first' });
         setTimeout(() => new PerformanceObserver(() => {}).observe({ type: 'later' }), 300);
       </script>";
    let server = server(&[("/", Route::ok("text/html", html))]);
    let machopo = Machopo::start();
    let mut browser = machopo.connect_browser();
    let created = browser.call(
        None,
        "Target.createTarget",
        json!({ "url": server.url("/") }),
    );
    assert!(created.get("result").is_some(), "{created}");
    for name in ["first", "later"] {
        assert_eq!(
            machopo.error_line("[console]"),
            format!("[console] The entry type '{name}' does not exist or isn't supported.")
        );
    }
}

/// `entry` without its time, which no two runs share.
fn timeless(mut entry: Value) -> Value {
    entry.as_object_mut().expect("an entry").remove("timestamp");
    entry
}

/// What the browser refuses a frame, and an `X-Frame-Options` it can't
/// read, is in the page's log as Chrome logs it: `X-Frame-Options`'
/// messages of the frame's document once it commits (its error page, or
/// the document an invalid one didn't refuse), line 0; a `frame-ancestors`
/// violation a `security` message of no URL.
#[test]
fn what_the_browser_refuses_is_logged_as_chrome_logs_it() {
    let html = "<!DOCTYPE html>\
                <iframe src=/deny></iframe>\
                <iframe src=/invalid></iframe>\
                <iframe src=/framed></iframe>";
    let server = server(&[
        ("/", Route::ok("text/html", html)),
        (
            "/deny",
            Route::ok("text/html", "deny").with_header("X-Frame-Options", "DENY"),
        ),
        (
            "/invalid",
            Route::ok("text/html", "invalid").with_header("X-Frame-Options", "bogus"),
        ),
        (
            "/framed",
            Route::ok("text/html", "framed")
                .with_header("Content-Security-Policy", "frame-ancestors 'none'"),
        ),
    ]);
    let origin = server.url("/");
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &origin);
    // The frames load side by side: their messages in any order.
    let mut logged: Vec<Value> = (0..3).map(|_| timeless(next_entry(&mut page))).collect();
    logged.sort_by_key(|entry| entry["text"].as_str().map(str::to_owned));
    assert_eq!(
        logged,
        [
            json!({
                "source": "security",
                "level": "error",
                "text": format!("Framing '{origin}' violates the following Content Security Policy directive: \"frame-ancestors 'none'\". The request has been blocked.\n"),
            }),
            json!({
                "source": "other",
                "level": "error",
                "text": format!("Invalid 'X-Frame-Options' header encountered when loading '{origin}': 'bogus' is not a recognized directive. The header will be ignored."),
                "url": server.url("/invalid"),
                "lineNumber": 0,
            }),
            json!({
                "source": "other",
                "level": "error",
                "text": format!("Refused to display '{origin}' in a frame because it set 'X-Frame-Options' to 'deny'."),
                "url": "chrome-error://chromewebdata/",
                "lineNumber": 0,
            }),
        ]
    );
    // Nothing else.
    evaluate(&mut page, "0", None);
    assert_eq!(entries(&mut page), Vec::<Value>::new());
}

/// A report-only Content Security Policy longer than a document carries
/// is left out, and the document's console told so (a document's message,
/// as an invalid `X-Frame-Options`'s is); an enforced one refuses the
/// response, and its error page shows in the document's place.
#[test]
fn a_content_security_policy_past_the_limits_is_said_or_refuses_the_document() {
    let too_long = format!("img-src {}", "a".repeat(64 * 1024));
    let server = server(&[
        (
            "/report",
            Route::ok("text/html", "<!DOCTYPE html><title>kept</title>")
                .with_header("Content-Security-Policy-Report-Only", &too_long),
        ),
        (
            "/enforced",
            Route::ok("text/html", "<!DOCTYPE html><title>shown</title>")
                .with_header("Content-Security-Policy", &too_long),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/report"));
    assert_eq!(
        timeless(next_entry(&mut page)),
        json!({
            "source": "other",
            "level": "error",
            "text": "A report-only Content Security Policy is longer than 65536 bytes and was ignored.",
            "url": server.url("/report"),
            "lineNumber": 0,
        })
    );
    assert_eq!(evaluate(&mut page, "document.title", None), "kept");
    assert_eq!(entries(&mut page), Vec::<Value>::new());

    page.call(None, "Page.enable", json!({}));
    page.take_events("");
    page.call(
        None,
        "Page.navigate",
        json!({ "url": server.url("/enforced") }),
    );
    let navigated = page.event("Page.frameNavigated");
    assert_eq!(
        navigated["params"]["frame"]["url"],
        "chrome-error://chromewebdata/"
    );
    assert_ne!(evaluate(&mut page, "document.title", None), "shown");
}

/// What a document's Content Security Policy refuses is in the page's
/// log as Chrome words it: a `security` error for what an enforced policy
/// blocked (a request never sent, and a redirect not followed, named by
/// where it led), an `info` note for what a report-only one only tells
/// of; before them, what the response's policy had that isn't a
/// policy's. No refusal is logged again as a load that failed: the image
/// asked for last, which isn't found, is the next entry.
#[test]
fn what_a_content_security_policy_refuses_is_logged_as_chrome_logs_it() {
    let other = server(&[("/redirected.png", Route::ok("image/png", "png"))]);
    let redirected = other.url("/redirected.png");
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html>page")
                .with_header(
                    "Content-Security-Policy",
                    "default-src 'self'; nonsense-src x",
                )
                .with_header("Content-Security-Policy-Report-Only", "img-src 'none'"),
        ),
        ("/hop", Route::redirect(302, &redirected)),
    ]);
    let blocked = other.url("/blocked.png");
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/"));
    evaluate(
        &mut page,
        &format!(
            "const refused = new Image();\
             refused.onerror = () => {{\
               const hop = new Image();\
               hop.onerror = () => {{ new Image().src = '/missing.png'; }};\
               hop.src = '/hop';\
             }};\
             refused.src = {blocked:?}; 0"
        ),
        None,
    );
    let enforced = "violates the following Content Security Policy directive: \"default-src 'self'\". \
        Note that 'img-src' was not explicitly set, so 'default-src' is used as a fallback. \
        The action has been blocked.";
    let reported = "violates the following Content Security Policy directive: \"img-src 'none'\". \
        The policy is report-only, so the violation has been logged but no further action has been taken.";
    let security = |level: &str, text: String| {
        json!({
            "source": "security",
            "level": level,
            "text": text,
            "url": server.url("/"),
        })
    };
    let hop = server.url("/hop");
    let missing = server.url("/missing.png");
    let expected = [
        // What a policy has that isn't one's, as its document commits.
        security(
            "error",
            "Unrecognized Content-Security-Policy directive 'nonsense-src'.".to_owned(),
        ),
        security("error", format!("Loading the image '{blocked}' {enforced}")),
        security("info", format!("Loading the image '{blocked}' {reported}")),
        // The request for the redirect, as it is sent.
        security("info", format!("Loading the image '{hop}' {reported}")),
        security(
            "error",
            format!("Loading the image '{redirected}' {enforced}"),
        ),
        security(
            "info",
            format!("Loading the image '{redirected}' {reported}"),
        ),
        security("info", format!("Loading the image '{missing}' {reported}")),
    ];
    for expected in expected {
        assert_eq!(timeless(next_entry(&mut page)), expected);
    }
    let logged = next_entry(&mut page);
    assert_eq!(
        (&logged["source"], &logged["text"], &logged["url"]),
        (&json!("network"), &json!(NOT_FOUND), &json!(missing))
    );
    assert_eq!(
        other.requests().len(),
        0,
        "neither asked for nor followed to"
    );
}

/// Each fetch directive's refusal is logged as Chrome words it, its kind
/// of request named: a font's (found as the page is laid out, where no
/// script is), a script's, a stylesheet's and a connection's, each
/// falling back to `default-src`; a script `'strict-dynamic'` refuses
/// whatever its URL says so.
#[test]
fn what_each_fetch_directive_refuses_is_logged_as_chrome_logs_it() {
    let other = server(&[]);
    let (font, script, sheet, data) = (
        other.url("/g.woff"),
        other.url("/x.js"),
        other.url("/x.css"),
        other.url("/data"),
    );
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!DOCTYPE html><style>@font-face {{ font-family: g; src: url({font}); }}</style>\
                     <p style='font-family: g'>page</p>"
                ),
            )
            .with_header("Content-Security-Policy", "default-src 'self' 'unsafe-inline'"),
        ),
        (
            "/dynamic",
            Route::ok("text/html", "<!DOCTYPE html><script src='/x.js'></script>page")
                .with_header(
                    "Content-Security-Policy",
                    "script-src 'self' 'strict-dynamic'",
                ),
        ),
        ("/x.js", Route::ok("text/javascript", "")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/"));
    evaluate(&mut page, "document.body.offsetWidth", None);
    let fallback = |directive: &str| {
        format!(
            "violates the following Content Security Policy directive: \"default-src 'self' 'unsafe-inline'\". \
             Note that '{directive}' was not explicitly set, so 'default-src' is used as a fallback. \
             The action has been blocked."
        )
    };
    let security = |text: String, url: &str| json!({ "source": "security", "level": "error", "text": text, "url": url });
    let page_url = server.url("/");
    assert_eq!(
        timeless(next_entry(&mut page)),
        security(
            format!("Loading the font '{font}' {}", fallback("font-src")),
            &page_url
        )
    );
    page.call(
        None,
        "Runtime.evaluate",
        json!({
            "expression": format!(
                "(async () => {{
                   const failed = (tag, attributes) => new Promise(resolve => {{
                     const e = document.createElement(tag);
                     for (const [name, value] of Object.entries(attributes)) {{
                       e.setAttribute(name, value);
                     }}
                     e.onerror = resolve;
                     document.head.append(e);
                   }});
                   await failed('script', {{ src: {script:?} }});
                   await failed('link', {{ rel: 'stylesheet', href: {sheet:?} }});
                   await fetch({data:?}).catch(() => 0);
                 }})()"
            ),
            "awaitPromise": true,
        }),
    );
    for expected in [
        format!(
            "Loading the script '{script}' {}",
            fallback("script-src-elem")
        ),
        format!(
            "Loading the stylesheet '{sheet}' {}",
            fallback("style-src-elem")
        ),
        format!("Connecting to '{data}' {}", fallback("connect-src")),
    ] {
        assert_eq!(
            timeless(next_entry(&mut page)),
            security(expected, &page_url)
        );
    }

    // The parser's script: its URL is the policy's, which the note says
    // doesn't count.
    let dynamic = server.url("/dynamic");
    let parsers = server.url("/x.js");
    load(&mut page, &dynamic);
    assert_eq!(
        timeless(next_entry(&mut page)),
        security(
            format!(
                "Loading the script '{parsers}' violates the following Content Security Policy \
                 directive: \"script-src 'self' 'strict-dynamic'\". Note that 'strict-dynamic' is \
                 present, so host-based allowlisting is disabled. Note that 'script-src-elem' was \
                 not explicitly set, so 'script-src' is used as a fallback. The action has been blocked."
            ),
            &dynamic
        )
    );
    assert!(
        other.requests().is_empty(),
        "nothing is asked of the other origin"
    );
}

/// What the policies refuse on the page itself is logged as Chrome logs
/// it: the parser's inline script where the parser found it, a string
/// compiled as script and a `<base>` where the script is.
#[test]
fn what_the_page_itself_is_refused_is_logged_as_chrome_logs_it() {
    let html = "<!DOCTYPE html>\n<script>var x = 1;</script>\n<script nonce=n>\
                try { eval('2'); } catch (e) {}\n\
                document.head.append(Object.assign(document.createElement('base'), \
                { href: 'https://other.test/' }));</script>";
    let server = server(&[(
        "/",
        Route::ok("text/html", html).with_header(
            "Content-Security-Policy",
            "script-src 'nonce-n'; base-uri 'self'",
        ),
    )]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    let url = server.url("/");
    load(&mut page, &url);
    let security = |text: &str, line: u32| json!({ "source": "security", "level": "error", "text": text, "url": url, "lineNumber": line });
    for expected in [
        security(
            "Executing inline script violates the following Content Security Policy directive \
             'script-src 'nonce-n''. Either the 'unsafe-inline' keyword, a hash \
             ('sha256-9nfWt3DNT14o+tZCP3YilfLwTrhLI98eqbN689B7ajY='), or a nonce ('nonce-...') \
             is required to enable inline execution. The action has been blocked.",
            1,
        ),
        security(
            "Evaluating a string as JavaScript violates the following Content Security Policy \
             directive because 'unsafe-eval' is not an allowed source of script: \
             \"script-src 'nonce-n'\".\n The action has been blocked.",
            2,
        ),
        security(
            "Setting the document's base URI to 'https://other.test/' violates the following \
             Content Security Policy directive: \"base-uri 'self'\". The action has been blocked.",
            3,
        ),
    ] {
        assert_eq!(timeless(next_entry(&mut page)), expected);
    }
}

/// A redirect the browser follows itself, of a synchronous XHR's and an
/// `EventSource`'s request, is asked of the document's policy as the
/// renderer asks of a `fetch()`'s: refused, it is logged as Chrome logs it,
/// naming where it led, and a `securitypolicyviolation` names the URL
/// first asked for; where it led is never asked for.
#[test]
fn a_redirect_the_browser_follows_is_refused_and_logged_as_chrome_logs_it() {
    let other = server(&[]);
    let away = other.url("/x");
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html>page")
                .with_header("Content-Security-Policy", "connect-src 'self'"),
        ),
        ("/sync", Route::redirect(302, &away)),
        ("/events", Route::redirect(302, &away)),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/"));
    let answer = page.call(
        None,
        "Runtime.evaluate",
        json!({
            "expression": "(async () => {
                 const seen = [];
                 addEventListener('securitypolicyviolation', e =>
                   seen.push([e.blockedURI, e.effectiveDirective, e.disposition].join(' ')));
                 const x = new XMLHttpRequest();
                 x.open('GET', '/sync', false);
                 let thrown = 'nothing';
                 try { x.send(); } catch (e) { thrown = e.name; }
                 await new Promise(resolve => {
                   const events = new EventSource('/events');
                   events.onerror = () => { events.close(); resolve(); };
                 });
                 await new Promise(resolve => setTimeout(resolve));
                 return [thrown, ...seen].join('|');
               })()",
            "awaitPromise": true,
            "returnByValue": true,
        }),
    );
    let page_url = server.url("/");
    assert_eq!(
        answer["result"]["result"]["value"],
        format!(
            "NetworkError|{page_url}sync connect-src enforce|{page_url}events connect-src enforce"
        )
    );
    let refused = format!(
        "Connecting to '{away}' violates the following Content Security Policy directive: \
         \"connect-src 'self'\". The action has been blocked."
    );
    for _ in 0..2 {
        assert_eq!(
            timeless(next_entry(&mut page)),
            json!({ "source": "security", "level": "error", "text": refused, "url": page_url })
        );
    }
    assert!(other.requests().is_empty(), "{:?}", other.requests());
}

/// What ORB blocks isn't logged, as Blink leaves it to the network
/// service's DevTools issues; what CORP blocks is, with its reason. The
/// image CORP blocks is asked for once the one ORB blocks has failed, so
/// that the first message would be ORB's, were there one.
#[test]
fn orb_is_not_logged_and_corp_is_with_its_reason() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/json", Route::ok("application/json", "{\"a\": 1}")),
        (
            "/corp",
            Route::ok("image/png", "png")
                .with_header("Cross-Origin-Resource-Policy", "same-origin"),
        ),
    ]);
    let (json_url, corp_url) = (
        server.url_for_host("localhost", "/json"),
        server.url_for_host("localhost", "/corp"),
    );
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/"));
    evaluate(
        &mut page,
        &format!(
            "const orb = new Image();\
             orb.onerror = () => {{ new Image().src = {corp_url:?}; }};\
             orb.src = {json_url:?}; 0"
        ),
        None,
    );
    let logged = next_entry(&mut page);
    assert_eq!(
        (&logged["source"], &logged["text"], &logged["url"]),
        (
            &json!("network"),
            &json!("Failed to load resource: net::ERR_BLOCKED_BY_RESPONSE.NotSameOrigin"),
            &json!(corp_url)
        )
    );
}

/// What a sandbox blocks is in the page's log as Chrome logs it (each
/// message as it was measured): a script of a document sandboxed without
/// `allow-scripts` a `security` error at the document's URL, of no line; a
/// navigation of the top-level frame a `javascript` error, a new window
/// without `allow-popups` a `security` one, both at the script's line.
#[test]
fn what_a_sandbox_blocks_is_logged_as_chrome_logs_it() {
    let html = "<!DOCTYPE html>\
                <iframe sandbox srcdoc='<script>0</script>'></iframe>\
                <iframe sandbox=allow-scripts srcdoc=\"<script>\n\
                  try { top.location.href = '/away'; } catch (e) {}</script>\"></iframe>\
                <iframe sandbox=allow-scripts srcdoc=\"<a href=/new target=_blank></a><script>\n\n\
                  document.querySelector('a').click();</script>\"></iframe>";
    let server = server(&[("/", Route::ok("text/html", html))]);
    let origin = server.url("/");
    let top_origin = origin.trim_end_matches('/');
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &origin);
    // The frames load side by side: their messages in any order.
    let mut logged: Vec<Value> = (0..3).map(|_| timeless(next_entry(&mut page))).collect();
    logged.sort_by_key(|entry| entry["text"].as_str().map(str::to_owned));
    assert_eq!(
        logged,
        [
            json!({
                "source": "security",
                "level": "error",
                "text": format!("Blocked opening '{origin}new' in a new window because the request was made in a sandboxed frame whose 'allow-popups' permission is not set."),
                "url": "about:srcdoc",
                "lineNumber": 2,
            }),
            json!({
                "source": "security",
                "level": "error",
                "text": "Blocked script execution in 'about:srcdoc' because the document's frame is sandboxed and the 'allow-scripts' permission is not set.",
                "url": "about:srcdoc",
            }),
            json!({
                "source": "javascript",
                "level": "error",
                "text": format!("Unsafe attempt to initiate navigation for frame with origin '{top_origin}' from frame with URL 'about:srcdoc'. The frame attempting navigation of the top-level window is sandboxed, but the flag of 'allow-top-navigation' or 'allow-top-navigation-by-user-activation' is not set.\n"),
                "url": "about:srcdoc",
                "lineNumber": 1,
            }),
        ]
    );
    // Nothing else.
    evaluate(&mut page, "0", None);
    assert_eq!(entries(&mut page), Vec::<Value>::new());
}

/// The user's click on a link to a new window in a frame sandboxed
/// without `allow-popups`: the message is at the frame's document's URL,
/// of no line (no script runs to place it at, as Blink's message with no
/// script on the stack).
#[test]
fn a_new_window_a_click_doesnt_open_is_logged_at_the_document() {
    let html = "<!DOCTYPE html><style>body { margin: 0 } iframe { display: block; border: 0 }</style>\
                <iframe sandbox srcdoc=\"<style>body { margin: 0 } a { display: block; height: 50px }</style>\
                  <a href=/new target=_blank>new</a>\"></iframe>";
    let server = server(&[("/", Route::ok("text/html", html))]);
    let origin = server.url("/");
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &origin);
    // A frame of the page first: input goes to the document the compositor
    // last had a frame of.
    page.call(None, "Page.captureScreenshot", json!({}));
    for kind in ["mousePressed", "mouseReleased"] {
        let click = json!({ "type": kind, "x": 10, "y": 10, "button": "left", "clickCount": 1 });
        page.call(None, "Input.dispatchMouseEvent", click);
    }
    assert_eq!(
        timeless(next_entry(&mut page)),
        json!({
            "source": "security",
            "level": "error",
            "text": format!("Blocked opening '{origin}new' in a new window because the request was made in a sandboxed frame whose 'allow-popups' permission is not set."),
            "url": "about:srcdoc",
        })
    );
}

/// A cross-site iframe refused by `Content-Security-Policy: frame-ancestors`
/// is emitted directly by the browser to DevTools `Log.entryAdded`, buffered
/// for late `Log.enable`, and cleared by `Log.clear` without forwarding the
/// cross-origin response metadata to the ancestor's renderer process.
#[test]
fn frame_ancestors_violation_replays_on_late_log_enable_and_clears() {
    let blocked = server(&[(
        "/secret",
        Route::ok("text/html", "secret")
            .with_header("Content-Security-Policy", "frame-ancestors 'none'"),
    )]);
    let blocked_url = blocked.url("/secret").replace("127.0.0.1", "localhost");
    let blocked_origin = format!("{}/", blocked_url.trim_end_matches("/secret"));
    let top_html = format!("<!DOCTYPE html><iframe src=\"{blocked_url}\"></iframe>");
    let top = server(&[("/", Route::ok("text/html", top_html))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);

    // Load BEFORE enabling Log so the violation must be buffered browser-side
    // and replayed when Log.enable arrives later.
    load(&mut page, &top.url("/"));
    assert!(!page.came("Log.entryAdded"));
    let expected_text = format!(
        "Framing '{blocked_origin}' violates the following Content Security Policy directive: \"frame-ancestors 'none'\". The request has been blocked.\n"
    );
    assert_eq!(
        machopo.error_line("[console]"),
        format!("[console] {}", expected_text.trim_end_matches('\n'))
    );

    page.call(None, "Log.enable", json!({}));
    assert_eq!(
        timeless(next_entry(&mut page)),
        json!({
            "source": "security",
            "level": "error",
            "text": expected_text,
        })
    );

    // Log.clear drops the buffered browser log so disabling and re-enabling
    // Log does not replay it again.
    page.call(None, "Log.clear", json!({}));
    page.call(None, "Log.disable", json!({}));
    page.call(None, "Log.enable", json!({}));
    evaluate(&mut page, "0", None);
    assert_eq!(entries(&mut page), Vec::<Value>::new());
}

/// An invalid token in `Content-Security-Policy: sandbox` is reported to the
/// console using Chromium's wording without extra IPC, and `Page.frameNavigated`
/// reports `"://"` as the opaque origin immediately on commit.
#[test]
fn csp_sandbox_invalid_token_is_logged_and_frame_navigated_reports_opaque_origin() {
    let server = server(&[
        (
            "/sandbox",
            Route::ok("text/html", "<!DOCTYPE html><p>sandboxed</p>")
                .with_header("Content-Security-Policy", "sandbox allow-scripts bogus"),
        ),
        (
            "/parent",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><iframe src=\"/child\"></iframe>",
            ),
        ),
        (
            "/child",
            Route::ok("text/html", "<!DOCTYPE html><p>child</p>")
                .with_header("Content-Security-Policy", "sandbox"),
        ),
    ]);
    let sandbox_url = server.url("/sandbox");
    let parent_url = server.url("/parent");
    let child_url = server.url("/child");
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    page.call(None, "Page.enable", json!({}));
    page.take_events("");

    // 1. Top-level CSP sandbox: `Page.frameNavigated` immediately reports `"://"`
    //    and the invalid token logs Chromium's console error.
    page.call(None, "Page.navigate", json!({ "url": sandbox_url }));
    let navigated = page.event("Page.frameNavigated");
    assert_eq!(navigated["params"]["frame"]["url"], sandbox_url);
    assert_eq!(
        navigated["params"]["frame"]["securityOrigin"], "://",
        "main Page.frameNavigated must report opaque securityOrigin immediately for CSP sandbox: {navigated}"
    );
    assert_eq!(
        timeless(next_entry(&mut page)),
        json!({
            "source": "security",
            "level": "error",
            "text": "Error while parsing the 'sandbox' Content Security Policy directive: 'bogus' is an invalid sandbox flag.",
            "url": sandbox_url,
        })
    );

    // 2. Same-site child iframe with `CSP: sandbox`: `committing_child_info`
    //    immediately reports `"://"` on `Page.frameNavigated`.
    page.take_events("");
    page.call(None, "Page.navigate", json!({ "url": parent_url }));
    let mut child_origin = None;
    while child_origin.is_none() {
        let navigated = page.event("Page.frameNavigated");
        let frame = &navigated["params"]["frame"];
        if frame["url"] == child_url {
            child_origin = frame["securityOrigin"].as_str().map(str::to_owned);
        }
    }
    assert_eq!(
        child_origin.as_deref(),
        Some("://"),
        "child Page.frameNavigated must report opaque securityOrigin immediately for CSP sandbox"
    );
}

/// Subresource Integrity failures across `<script>`, `<link rel="stylesheet">`,
/// and `fetch()` emit Chromium-style `security` / `error` entries in DevTools'
/// `Log` domain, while matching integrity succeeds cleanly.
#[test]
fn sri_failures_log_security_console_entries_for_script_stylesheet_and_fetch() {
    const BAD_HASH: &str = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const DATA_BODY: &str = "hello sri";
    const DATA_HASH: &str = "sha256-oWKvb5mcM3rN0zVDhrFXWJ/bCBHJwzqsEBynUdq27cg=";
    const SCRIPT_BODY: &str = "window.sriRan = true;";
    const SCRIPT_HASH: &str = "sha256-182DmBBoPOcw4Nudp5poWcaqAEAp16Vnc0pry6QyMeI=";
    const CSS_BODY: &str = "body { color: red; }";
    const CSS_HASH: &str = "sha256-XeYlw2NVzOfB1UCIJqCyGr+0n7bA4fFslFpvKu84IAw=";

    let html = format!(
        "<!DOCTYPE html>\
         <link rel=stylesheet href=/bad.css integrity=\"{BAD_HASH}\">\
         <script src=/bad.js integrity=\"{BAD_HASH}\"></script>\
         <p>sri</p>"
    );
    let server = server(&[
        ("/", Route::ok("text/html", html)),
        ("/bad.css", Route::ok("text/css", CSS_BODY)),
        ("/bad.js", Route::ok("text/javascript", SCRIPT_BODY)),
        ("/data.txt", Route::ok("text/plain", DATA_BODY)),
    ]);
    let css_url = server.url("/bad.css");
    let js_url = server.url("/bad.js");
    let data_url = server.url("/data.txt");

    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url("/"));

    let mut seen = Vec::new();
    while seen.len() < 2 {
        seen.push(timeless(next_entry(&mut page)));
    }
    let script_expected = format!(
        "Failed to find a valid digest in the 'integrity' attribute for resource '{js_url}' with computed SHA-256 integrity '{}'. The resource has been blocked.",
        &SCRIPT_HASH["sha256-".len()..]
    );
    let css_expected = format!(
        "Failed to find a valid digest in the 'integrity' attribute for resource '{css_url}' with computed SHA-256 integrity '{}'. The resource has been blocked.",
        &CSS_HASH["sha256-".len()..]
    );
    assert!(
        seen.contains(&json!({
            "source": "security",
            "level": "error",
            "text": script_expected,
            "url": js_url,
        })),
        "missing script SRI log in {seen:#?}"
    );
    assert!(
        seen.contains(&json!({
            "source": "security",
            "level": "error",
            "text": css_expected,
            "url": css_url,
        })),
        "missing stylesheet SRI log in {seen:#?}"
    );

    // Blocked script must not have executed; valid `fetch()` succeeds and
    // mismatched `fetch()` rejects and logs a Security error entry.
    let fetch_result = page.call(
        None,
        "Runtime.evaluate",
        json!({
            "expression": format!(
                "(async () => {{\
                   const okResp = await fetch('/data.txt', {{ integrity: '{DATA_HASH}' }});\
                   const okText = await okResp.text();\
                   let badErr = 'none';\
                   try {{ await fetch('/data.txt', {{ integrity: '{BAD_HASH}' }}); }} catch (e) {{ badErr = e.name + ':' + e.message; }}\
                   return [Boolean(window.sriRan), okResp.status, okText, badErr].join('|');\
                 }})()"
            ),
            "awaitPromise": true,
            "returnByValue": true,
        }),
    );
    assert_eq!(
        fetch_result["result"]["result"]["value"], "false|200|hello sri|TypeError:Failed to fetch",
        "{fetch_result}"
    );

    let fetch_expected = format!(
        "Failed to find a valid digest in the 'integrity' attribute for resource '{data_url}' with computed SHA-256 integrity '{}'. The resource has been blocked.",
        &DATA_HASH["sha256-".len()..]
    );
    assert_eq!(
        timeless(next_entry(&mut page)),
        json!({
            "source": "security",
            "level": "error",
            "text": fetch_expected,
            "url": data_url,
        })
    );
}

#[test]
fn mixed_content_logs_security_source_for_browser_subframe_and_renderer_subresources() {
    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs");
    let ca_path = certs.join("cacert.pem");
    let leaf = std::fs::read(certs.join("web-platform.test.pem")).expect("wpt leaf cert");
    let key = std::fs::read(certs.join("web-platform.test.key")).expect("wpt leaf key");
    let html = "<!DOCTYPE html>\
                <iframe src=\"http://insecure.example/frame\"></iframe>\
                <img src=\"http://insecure.example/pic.png\">\
                <script>\
                  fetch('http://insecure.example/api').catch(() => {});\
                  fetch('/hop-fetch').catch(() => {});\
                </script>";
    let server = net::test_server::TestServer::start_https(
        [
            ("/".to_owned(), Route::ok("text/html", html)),
            (
                "/hop-fetch".to_owned(),
                Route::redirect(302, "http://insecure.example/redirected"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("https test server starts");
    let ca_str = ca_path.to_str().expect("utf-8 ca path");
    let machopo = Machopo::start_with(&[
        "--host-resolver-rules",
        "MAP *.test 127.0.0.1",
        "--additional-trust-anchors",
        ca_str,
    ]);
    let (mut page, _) = page(&machopo);
    page.call(None, "Log.enable", json!({}));
    load(&mut page, &server.url_for_host("web-platform.test", "/"));

    let mut seen: Vec<Value> = entries(&mut page);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let has_iframe = seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/frame"))
        });
        let has_fetch = seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/api"))
        });
        let has_redirect = seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/redirected"))
        });
        let has_img_upgrade = seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "warning"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("automatically upgraded"))
        });
        if has_iframe && has_fetch && has_redirect && has_img_upgrade {
            break;
        }
        seen.push(next_entry(&mut page));
    }

    assert!(
        seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/frame"))
        }),
        "expected browser subframe mixed-content security error: {seen:#?}"
    );
    assert!(
        seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/api"))
        }),
        "expected renderer fetch mixed-content security error: {seen:#?}"
    );
    assert!(
        seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "error"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("http://insecure.example/redirected"))
        }),
        "expected renderer redirect mixed-content security error: {seen:#?}"
    );
    assert!(
        seen.iter().any(|e| {
            e["source"] == "security"
                && e["level"] == "warning"
                && e["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("automatically upgraded"))
        }),
        "expected renderer image autoupgrade security warning: {seen:#?}"
    );
}
