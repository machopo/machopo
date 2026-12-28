//! DevTools' `Network` domain: the requests a page's renderer sends are
//! told to each session that turned it on, as they go, redirect and end,
//! with their responses as they came (all their headers, which script may
//! not see all of) and their bodies, kept for `Network.getResponseBody`
//! within each session's own limits; the commands machopo can't carry out are
//! errors, the rest succeed.

use net::test_server::{Route, refused_port};
use serde_json::{Value, json};

use crate::automation_pipe::server;
use crate::devtools::{evaluate, load, page};
use crate::remote_debugging::{Client, Machopo};

/// The `Network` events up to the `count`th request's end
/// (`loadingFinished` or `loadingFailed`), in order: those that came while
/// waiting for an answer first. The other messages read are kept.
fn network_events(page: &mut Client, count: usize) -> Vec<Value> {
    let is_end = |event: &Value| {
        matches!(
            event["method"].as_str(),
            Some("Network.loadingFinished" | "Network.loadingFailed")
        )
    };
    let mut events = page.take_events("Network.");
    let mut ended = events.iter().filter(|event| is_end(event)).count();
    while ended < count {
        let event = page.read().expect("events");
        if !event["method"]
            .as_str()
            .is_some_and(|method| method.starts_with("Network."))
        {
            page.keep(event);
            continue;
        }
        if is_end(&event) {
            ended += 1;
        }
        events.push(event);
    }
    events
}

/// The params of the first event `method` of request `id`.
fn of<'a>(events: &'a [Value], method: &str, id: &Value) -> &'a Value {
    events
        .iter()
        .find(|event| event["method"] == method && &event["params"]["requestId"] == id)
        .map(|event| &event["params"])
        .unwrap_or_else(|| panic!("no {method} of {id}: {events:#?}"))
}

/// The id of the request for `path` (its first `requestWillBeSent`).
fn id_of(events: &[Value], path: &str) -> Value {
    events
        .iter()
        .find(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["request"]["url"]
                    .as_str()
                    .is_some_and(|url| url.ends_with(path))
        })
        .map(|event| event["params"]["requestId"].clone())
        .unwrap_or_else(|| panic!("no request of {path}: {events:#?}"))
}

/// The page's subresources and `fetch()`es: each told from its frame and
/// document, of its type, with its response as it came (a CORS one with
/// the headers script doesn't see) and its timing; their bodies as text or
/// base64.
#[test]
fn requests_are_told_with_their_responses_and_bodies() {
    let other = server(&[(
        "/shared",
        Route::ok("text/plain", "shared")
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("X-Secret", "1"),
    )]);
    let page_html = "<!DOCTYPE html><link rel=stylesheet href=/s.css><img src=/i.png>";
    let server = server(&[
        ("/", Route::ok("text/html", page_html)),
        ("/s.css", Route::ok("text/css", "p { color: green }")),
        ("/i.png", Route::ok("image/png", vec![0xff, 0x00, 0x10])),
        ("/data.json", Route::ok("application/json", r#"{"a":1}"#)),
    ]);
    let machopo = Machopo::start();
    let (mut page, target) = page(&machopo);
    let enabled = page.call(None, "Network.enable", json!({ "maxPostDataSize": 65536 }));
    assert!(enabled.get("result").is_some(), "{enabled}");
    let navigated = page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    let loader = navigated["result"]["loaderId"].clone();
    // The document's, the stylesheet's and the image's.
    let mut events = network_events(&mut page, 3);
    evaluate(
        &mut page,
        "fetch('/data.json', { method: 'POST', body: 'q=1' }).then(r => r.text()); 0",
        None,
    );
    events.extend(network_events(&mut page, 1));
    let cors = format!(
        "fetch({:?}).then(r => window.secret = r.headers.get('x-secret')); 0",
        other.url("/shared")
    );
    evaluate(&mut page, &cors, None);
    events.extend(network_events(&mut page, 1));

    for (path, kind) in [
        ("/s.css", "Stylesheet"),
        ("/i.png", "Image"),
        ("/data.json", "Fetch"),
        ("/shared", "Fetch"),
    ] {
        let id = id_of(&events, path);
        let sent = of(&events, "Network.requestWillBeSent", &id);
        assert_eq!(sent["type"], kind, "{sent}");
        assert_eq!(sent["frameId"], target.as_str(), "{sent}");
        assert_eq!(sent["loaderId"], loader, "{sent}");
        assert_eq!(sent["documentURL"], server.url("/").as_str(), "{sent}");
        // The parser's (the subresources), or no one's (script asked,
        // but stacks weren't asked for).
        let by = if kind == "Fetch" { "other" } else { "parser" };
        assert_eq!(sent["initiator"]["type"], by, "{sent}");
        let (prefix, number) = id.as_str().unwrap().split_once('.').unwrap();
        assert_eq!(prefix.len(), 16, "{id}");
        assert!(number.parse::<u64>().is_ok(), "{id}");
        let received = of(&events, "Network.responseReceived", &id);
        assert_eq!(received["type"], kind, "{received}");
        assert_eq!(received["response"]["status"], 200, "{received}");
        assert_eq!(received["response"]["protocol"], "http/1.1", "{received}");
        assert_eq!(
            received["response"]["remoteIPAddress"], "127.0.0.1",
            "{received}"
        );
        assert!(received["response"]["timing"]["requestTime"].as_f64() > Some(0.0));
        let finished = of(&events, "Network.loadingFinished", &id);
        assert!(
            finished["encodedDataLength"].as_u64() > Some(0),
            "{finished}"
        );
        assert!(finished["timestamp"].as_f64() >= sent["timestamp"].as_f64());
    }

    let json_id = id_of(&events, "/data.json");
    let received = of(&events, "Network.responseReceived", &json_id);
    assert_eq!(received["response"]["mimeType"], "application/json");
    // Its body came in one piece; its request's body is short enough to be
    // told with it.
    let data = of(&events, "Network.dataReceived", &json_id);
    assert_eq!(
        (&data["dataLength"], &data["encodedDataLength"]),
        (&json!(7), &json!(7))
    );
    let sent = of(&events, "Network.requestWillBeSent", &json_id);
    assert_eq!(sent["request"]["postData"], "q=1", "{sent}");
    let body = page.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": json_id }),
    );
    assert_eq!(
        body["result"],
        json!({ "body": r#"{"a":1}"#, "base64Encoded": false })
    );
    let image = page.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": id_of(&events, "/i.png") }),
    );
    assert_eq!(
        image["result"],
        json!({ "body": "/wAQ", "base64Encoded": true })
    );

    // DevTools sees the CORS response's headers as they came; script, the
    // ones exposed.
    let shared = of(
        &events,
        "Network.responseReceived",
        &id_of(&events, "/shared"),
    );
    assert_eq!(shared["response"]["headers"]["x-secret"], "1", "{shared}");
    assert_eq!(evaluate(&mut page, "window.secret", None), Value::Null);

    let unknown = page.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": "nope" }),
    );
    assert_eq!(
        unknown["error"]["message"],
        "No resource with given identifier found"
    );
    // A new document: the bodies kept go.
    load(&mut page, &server.url("/data.json"));
    let gone = page.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": json_id }),
    );
    assert!(gone.get("error").is_some(), "{gone}");
}

/// A sound's is told as it ends, as the others are, but for its body, which is
/// played as it comes and kept nowhere. Where there is no such file the
/// response is one that has ended, and the log has it.
#[test]
fn a_sound_files_request_is_told() {
    let refused = refused_port();
    let page_html = format!(
        "<!DOCTYPE html><audio src=/a.wav></audio><audio src=/gone.wav></audio>\
         <audio src=http://127.0.0.1:{}/none.wav></audio>",
        refused.port()
    );
    // A quarter of a second of silence.
    let mut file = b"RIFF\xc4\x0f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    file.extend(b"\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\xa0\x0f\0\0");
    file.resize(44 + 4000, 0);
    let server = server(&[
        ("/", Route::ok("text/html", page_html)),
        ("/a.wav", Route::ok("audio/wav", file)),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    page.call(None, "Log.enable", json!({}));
    page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    let mut events = network_events(&mut page, 4);
    evaluate(&mut page, "0", None);
    events.extend(page.take_events("Network."));

    for (path, status) in [("/a.wav", 200), ("/gone.wav", 404)] {
        let id = id_of(&events, path);
        assert_eq!(
            of(&events, "Network.requestWillBeSent", &id)["type"],
            "Media"
        );
        let received = of(&events, "Network.responseReceived", &id);
        assert_eq!(received["type"], "Media");
        assert_eq!(received["response"]["status"], status);
        let finished = of(&events, "Network.loadingFinished", &id);
        let whole = finished["encodedDataLength"].as_u64() > Some(4044);
        assert_eq!(whole, status == 200, "{finished}");
    }
    let failed = of(
        &events,
        "Network.loadingFailed",
        &id_of(&events, "/none.wav"),
    );
    assert_eq!(failed["errorText"], "net::ERR_CONNECTION_REFUSED");
    let mut logged: Vec<_> = page
        .take_events("Log.entryAdded")
        .iter()
        .map(|event| {
            let entry = &event["params"]["entry"];
            let url = entry["url"].as_str().unwrap_or_default();
            let file = url.rsplit('/').next().unwrap_or_default();
            format!("{file} {}", entry["text"].as_str().unwrap_or_default())
        })
        .collect();
    logged.sort();
    assert_eq!(
        logged,
        [
            "gone.wav Failed to load resource: the server responded with a status of 404 (Not Found)",
            "none.wav Failed to load resource: net::ERR_CONNECTION_REFUSED",
        ]
    );
}

/// A document's request that is redirected to a URL that another program
/// opens ends canceled, as Chrome's does.
#[test]
fn a_request_sent_on_to_another_program_is_canceled() {
    let server = server(&[("/signed-in", Route::redirect(302, "slack:in"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    let url = server.url("/signed-in");
    let navigated = page.call(None, "Page.navigate", json!({ "url": url }));
    let events = network_events(&mut page, 1);
    let id = id_of(&events, "/signed-in");
    assert_eq!(navigated["result"]["loaderId"], id, "{navigated}");
    let failed = of(&events, "Network.loadingFailed", &id);
    assert_eq!(failed["errorText"], "net::ERR_ABORTED");
    assert_eq!(failed["canceled"], true);
}

/// A document whose body stops short after its head ends in one
/// `loadingFailed`, the renderer's (its document committed), after what
/// came of its body.
#[test]
fn a_document_whose_body_stops_short_fails_once() {
    let server = server(&[(
        "/",
        Route::ok(
            "text/html",
            crate::devtools_log::deflate_cut_short(b"<!DOCTYPE html>part"),
        )
        .with_header("Content-Encoding", "deflate"),
    )]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    let navigated = page.call(None, "Page.navigate", json!({ "url": server.url("/") }));
    let id = navigated["result"]["loaderId"].clone();
    let mut events = network_events(&mut page, 1);
    // Anything after it is told by now.
    evaluate(&mut page, "0", None);
    events.extend(page.take_events("Network."));
    let ends: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["params"]["requestId"] == id
                && matches!(
                    event["method"].as_str(),
                    Some("Network.loadingFinished" | "Network.loadingFailed")
                )
        })
        .collect();
    assert_eq!(ends.len(), 1, "{events:#?}");
    assert_eq!(ends[0]["method"], "Network.loadingFailed");
    assert_eq!(
        (
            &ends[0]["params"]["errorText"],
            &ends[0]["params"]["canceled"]
        ),
        (&json!("net::ERR_CONTENT_DECODING_FAILED"), &json!(false))
    );
    of(&events, "Network.dataReceived", &id);
}

/// A frame the browser refuses its response (`X-Frame-Options: DENY`)
/// ends in one `loadingFailed`, `net::ERR_BLOCKED_BY_RESPONSE` blocked
/// for `other`, after its `responseReceived`, as Chrome tells it; its
/// error page commits.
#[test]
fn a_refused_frame_fails_after_its_response() {
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html><iframe src=/framed></iframe>"),
        ),
        (
            "/framed",
            Route::ok("text/html", "<!DOCTYPE html>framed").with_header("X-Frame-Options", "DENY"),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    load(&mut page, &server.url("/"));
    let mut events = network_events(&mut page, 2);
    evaluate(&mut page, "0", None);
    events.extend(page.take_events("Network."));
    let id = id_of(&events, "/framed");
    let ends: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["params"]["requestId"] == id
                && matches!(
                    event["method"].as_str(),
                    Some("Network.loadingFinished" | "Network.loadingFailed")
                )
        })
        .collect();
    assert_eq!(ends.len(), 1, "{events:#?}");
    assert_eq!(ends[0]["method"], "Network.loadingFailed");
    assert_eq!(
        (
            &ends[0]["params"]["errorText"],
            &ends[0]["params"]["blockedReason"]
        ),
        (&json!("net::ERR_BLOCKED_BY_RESPONSE"), &json!("other"))
    );
    assert_eq!(
        of(&events, "Network.responseReceived", &id)["response"]["status"],
        json!(200)
    );
}

/// A response CORP blocks fails with its reason, in its `errorText` and as
/// its `blockedReason` (Chrome's `corp-not-same-origin`,
/// `corp-not-same-site`); one ORB blocks with none, as in Chrome.
#[test]
fn a_blocked_response_fails_with_its_reason() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/json", Route::ok("application/json", "{\"a\": 1}")),
        (
            "/corp",
            Route::ok("image/png", "png")
                .with_header("Cross-Origin-Resource-Policy", "same-origin"),
        ),
        (
            "/site",
            Route::ok("image/png", "png").with_header("Cross-Origin-Resource-Policy", "same-site"),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    // The page is of an IP address, which no other origin is the same
    // site as (CORP's `same-site` takes none).
    let urls: Vec<String> = ["/json", "/corp", "/site"]
        .iter()
        .map(|path| server.url_for_host("localhost", path))
        .collect();
    evaluate(
        &mut page,
        &format!("for (const url of {urls:?}) new Image().src = url; 0"),
        None,
    );
    let events = network_events(&mut page, 3);
    let failed = |path: &str| {
        let params = of(&events, "Network.loadingFailed", &id_of(&events, path));
        (
            params["errorText"].clone(),
            params.get("blockedReason").cloned(),
        )
    };
    assert_eq!(failed("/json"), (json!("net::ERR_BLOCKED_BY_ORB"), None));
    assert_eq!(
        failed("/corp"),
        (
            json!("net::ERR_BLOCKED_BY_RESPONSE.NotSameOrigin"),
            Some(json!("corp-not-same-origin"))
        )
    );
    assert_eq!(
        failed("/site"),
        (
            json!("net::ERR_BLOCKED_BY_RESPONSE.NotSameSite"),
            Some(json!("corp-not-same-site"))
        )
    );
}

/// A `fetch()` is told as it is sent: its redirect, which comes while the
/// script that sent it is busy, is told after it, as the same request's
/// second `requestWillBeSent` (were it told only once the script's task
/// had ended, the redirect would find no request to be of).
#[test]
fn a_fetch_is_told_as_it_is_sent_before_its_redirect() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/moved", Route::redirect(302, "/plain")),
        ("/plain", Route::ok("text/plain", "plain")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    evaluate(
        &mut page,
        "fetch('/moved'); { const until = Date.now() + 200; while (Date.now() < until); } 0",
        None,
    );
    let events = network_events(&mut page, 1);
    let sent = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .count();
    assert_eq!(sent, 2, "{events:?}");
}

/// An image's request is sent in the microtask that updates its image
/// data (Blink's `ImageLoader`), told to DevTools then: before a `fetch()`
/// of a task queued after it.
#[test]
fn an_image_is_requested_in_its_microtask() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/a.png", Route::ok("image/png", "")),
        ("/plain", Route::ok("text/plain", "plain")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    evaluate(
        &mut page,
        "new Image().src = '/a.png'; setTimeout(() => fetch('/plain'), 0); 0",
        None,
    );
    let events = network_events(&mut page, 2);
    let sent: Vec<String> = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| {
            event["params"]["request"]["url"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(sent, [server.url("/a.png"), server.url("/plain")]);
}

/// A script script inserts is requested as it is prepared (Blink's
/// `ScriptLoader::PrepareScript`), told to DevTools then: before a
/// `fetch()` of a task queued after it.
#[test]
fn a_script_is_requested_as_it_is_prepared() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/s.js", Route::ok("text/javascript", "0")),
        ("/plain", Route::ok("text/plain", "plain")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    evaluate(
        &mut page,
        "const s = document.createElement('script'); s.src = '/s.js'; document.body.append(s);
         setTimeout(() => fetch('/plain'), 0); 0",
        None,
    );
    let events = network_events(&mut page, 2);
    let sent: Vec<String> = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| {
            event["params"]["request"]["url"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(sent, [server.url("/s.js"), server.url("/plain")]);
}

/// A `fetch()`'s `requestWillBeSent` is stamped as it is sent, not once the
/// script that sent it is done: before its `loadingFinished`, which may
/// come while the script is busy.
#[test]
fn a_fetch_is_stamped_as_it_is_sent() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/plain", Route::ok("text/plain", "plain")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    evaluate(
        &mut page,
        "fetch('/plain'); { const until = Date.now() + 200; while (Date.now() < until); } 0",
        None,
    );
    let events = network_events(&mut page, 1);
    let at = |method: &str| {
        events
            .iter()
            .find(|event| event["method"] == method)
            .and_then(|event| event["params"]["timestamp"].as_f64())
            .expect(method)
    };
    assert!(
        at("Network.loadingFinished") >= at("Network.requestWillBeSent"),
        "{events:?}"
    );
}

/// A document replaced in the same renderer takes its `fetch()`es still on
/// their way with it, the one its `pagehide` sends too: each ends in a
/// cancelled `loadingFailed` (Chrome cancels a gone context's loads), not in
/// its response. Navigating to a wasm document swaps to a new renderer
/// process, so the old renderer's in-flight fetches go with it and never
/// finish in the new document.
#[test]
fn a_replaced_documents_fetches_are_cancelled() {
    use std::time::Duration;
    let slow = || Route::ok("text/plain", "late").with_delay(Duration::from_secs(2));
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>onpagehide = () => fetch('/hidden');</script>page",
            ),
        ),
        ("/slow", slow()),
        ("/hidden", slow()),
        ("/js", Route::ok("text/html", "<!DOCTYPE html>next")),
        (
            "/wasm",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><meta name="script" content="wasm">next"#,
            ),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    evaluate(&mut page, "fetch('/slow'); 0", None);
    load(&mut page, &server.url("/js"));
    // Each fetch's request, and how it ended.
    let mut events = page.take_events("Network.");
    let ended = |events: &[Value], path: &str| {
        let id = events
            .iter()
            .find(|event| {
                event["method"] == "Network.requestWillBeSent"
                    && event["params"]["request"]["url"]
                        .as_str()
                        .is_some_and(|url| url.ends_with(path))
            })
            .map(|event| event["params"]["requestId"].clone())?;
        events
            .iter()
            .find(|event| {
                event["params"]["requestId"] == id
                    && matches!(
                        event["method"].as_str(),
                        Some("Network.loadingFinished" | "Network.loadingFailed")
                    )
            })
            .cloned()
    };
    while ended(&events, "/slow").is_none() || ended(&events, "/hidden").is_none() {
        events.push(page.read().expect("events"));
    }
    for path in ["/slow", "/hidden"] {
        let end = ended(&events, path).expect("ended");
        assert_eq!(
            (end["method"].as_str(), end["params"]["canceled"].as_bool()),
            (Some("Network.loadingFailed"), Some(true)),
            "/js {path}: {end}"
        );
    }

    // Switching to a wasm document swaps to a fresh renderer process.
    let mut machopo = Machopo::start();
    let (mut page, _) = crate::devtools::page(&machopo);
    load(&mut page, &server.url("/"));
    let pids = |machopo: &mut Machopo| -> Vec<u64> {
        machopo.pipe_call(None, "SystemInfo.getProcessInfo", json!({}))["result"]["processInfo"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|info| info["type"] == "renderer")
            .map(|info| info["id"].as_u64().unwrap())
            .collect()
    };
    let before = pids(&mut machopo);
    assert_eq!(before.len(), 1, "{before:?}");
    page.call(None, "Network.enable", json!({}));
    evaluate(&mut page, "fetch('/slow'); 0", None);
    load(&mut page, &server.url("/wasm"));
    let after = pids(&mut machopo);
    assert_eq!(after.len(), 1, "{after:?}");
    assert_ne!(after, before, "wasm document swaps renderer process");
    let wasm_events = page.take_events("Network.");
    assert!(
        ended(&wasm_events, "/slow").is_none(),
        "unloading renderer does not finish old fetches in new document: {wasm_events:?}"
    );
}

/// A redirect is another `requestWillBeSent` of the same request, with the
/// redirect's response; a load that fails, and one cancelled, end in
/// `loadingFailed`.
#[test]
fn redirects_and_failures_are_told() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/moved", Route::redirect(302, "/plain")),
        ("/plain", Route::ok("text/plain", "plain")),
        (
            "/slow",
            Route::ok("text/plain", "slow").with_delay(std::time::Duration::from_millis(500)),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));

    evaluate(&mut page, "fetch('/moved'); 0", None);
    let events = network_events(&mut page, 1);
    let sent: Vec<&Value> = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| &event["params"])
        .collect();
    assert_eq!(sent.len(), 2, "{events:#?}");
    assert_eq!(sent[0]["requestId"], sent[1]["requestId"]);
    assert!(sent[0].get("redirectResponse").is_none());
    assert_eq!(sent[1]["redirectResponse"]["status"], 302, "{}", sent[1]);
    assert_eq!(sent[1]["request"]["url"], server.url("/plain").as_str());
    let received = of(&events, "Network.responseReceived", &sent[0]["requestId"]);
    assert_eq!(received["response"]["url"], server.url("/plain").as_str());

    let refused_port = refused_port();
    let refused = format!("http://127.0.0.1:{}/", refused_port.port());
    evaluate(
        &mut page,
        &format!("fetch({refused:?}).catch(() => 0); 0"),
        None,
    );
    let events = network_events(&mut page, 1);
    let failed = &events.last().unwrap()["params"];
    assert_eq!(
        (&failed["errorText"], &failed["canceled"]),
        (&json!("net::ERR_CONNECTION_REFUSED"), &json!(false)),
        "{failed}"
    );

    evaluate(
        &mut page,
        "const c = new AbortController(); fetch('/slow', { signal: c.signal }).catch(() => 0); c.abort(); 0",
        None,
    );
    let events = network_events(&mut page, 1);
    let cancelled = &events.last().unwrap()["params"];
    assert_eq!(
        (&cancelled["errorText"], &cancelled["canceled"]),
        (&json!("net::ERR_ABORTED"), &json!(true)),
        "{cancelled}"
    );
}

/// A redirect the document's Content Security Policy refuses fails its
/// request as Chrome tells it, `csp` its reason, with no redirect told;
/// a request the policy refuses outright is never sent, so `Network`
/// has nothing of it.
#[test]
fn a_redirect_a_policy_refuses_fails_with_its_reason() {
    let other = server(&[("/redirected.png", Route::ok("image/png", "png"))]);
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html>page")
                .with_header("Content-Security-Policy", "img-src 'self'"),
        ),
        ("/hop", Route::redirect(302, &other.url("/redirected.png"))),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    let blocked = other.url("/blocked.png");
    evaluate(
        &mut page,
        &format!("new Image().src = {blocked:?}; new Image().src = '/hop'; 0"),
        None,
    );
    let events = network_events(&mut page, 1);
    let sent: Vec<&Value> = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| &event["params"])
        .collect();
    assert_eq!(sent.len(), 1, "{events:#?}");
    assert_eq!(sent[0]["request"]["url"], server.url("/hop").as_str());
    let failed = of(&events, "Network.loadingFailed", &sent[0]["requestId"]);
    assert_eq!(
        (
            &failed["errorText"],
            &failed["blockedReason"],
            &failed["canceled"]
        ),
        (
            &json!("net::ERR_BLOCKED_BY_CSP"),
            &json!("csp"),
            &json!(false)
        ),
        "{failed}"
    );
    assert_eq!(other.requests().len(), 0);
}

/// Each fetch directive refuses its kind of request before it leaves,
/// and fails it as that kind fails: a script's and a sheet's element gets
/// `error`, a `fetch()` rejects, a font face doesn't load, a socket and an
/// event source error. A same-origin request redirected where the
/// directive refuses fails at the redirect, `csp` its reason (a font's
/// too, whose redirects the renderer asks of apart from the DOM's
/// requests); a script whose nonce the policy has loads from anywhere.
/// The other origin is asked for that script alone.
#[test]
fn each_fetch_directive_refuses_its_requests_and_their_redirects() {
    let other = server(&[("/ok.js", Route::ok("text/javascript", "window.ok = 1;"))]);
    let elsewhere = |path: &str| other.url(path);
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html>page").with_header(
                "Content-Security-Policy",
                "script-src 'self' 'nonce-n'; style-src 'self'; connect-src 'self'; font-src 'self'",
            ),
        ),
        ("/hop.js", Route::redirect(302, &elsewhere("/x.js"))),
        ("/hop.css", Route::redirect(302, &elsewhere("/x.css"))),
        ("/hop", Route::redirect(302, &elsewhere("/data"))),
        ("/hop.woff", Route::redirect(302, &elsewhere("/h.woff"))),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    let socket = elsewhere("/ws").replacen("http", "ws", 1);
    let answer = page.call(
        None,
        "Runtime.evaluate",
        json!({
            "expression": format!(
                "(async () => {{
                   const element = (tag, attributes) => new Promise(resolve => {{
                     const e = document.createElement(tag);
                     for (const [name, value] of Object.entries(attributes)) {{
                       e.setAttribute(name, value);
                     }}
                     e.onload = () => resolve('load');
                     e.onerror = () => resolve('error');
                     document.head.append(e);
                   }});
                   const settled = p => p.then(() => 'ok', e => e.name);
                   return [
                     await element('script', {{ src: {x_js:?} }}),
                     await element('script', {{ src: '/hop.js' }}),
                     await element('script', {{ src: {ok_js:?}, nonce: 'n' }}),
                     await element('link', {{ rel: 'stylesheet', href: {x_css:?} }}),
                     await element('link', {{ rel: 'stylesheet', href: '/hop.css' }}),
                     await settled(fetch({data:?})),
                     await settled(fetch('/hop')),
                     await settled(new FontFace('f', 'url({font})').load()),
                     await settled(new FontFace('h', 'url(/hop.woff)').load()),
                     await new Promise(resolve => {{
                       const ws = new WebSocket({socket:?});
                       ws.onopen = () => resolve('open');
                       ws.onerror = () => resolve('error');
                     }}),
                     await new Promise(resolve => {{
                       const es = new EventSource({events:?});
                       es.onerror = () => resolve(es.readyState);
                     }}),
                   ];
                 }})()",
                x_js = elsewhere("/x.js"),
                ok_js = elsewhere("/ok.js"),
                x_css = elsewhere("/x.css"),
                data = elsewhere("/data"),
                font = elsewhere("/f.woff"),
                events = elsewhere("/events"),
            ),
            "awaitPromise": true,
            "returnByValue": true,
        }),
    );
    assert_eq!(
        answer["result"]["result"]["value"],
        json!([
            "error",
            "error",
            "load",
            "error",
            "error",
            "TypeError",
            "TypeError",
            "NetworkError",
            "NetworkError",
            "error",
            2
        ]),
        "{answer}"
    );
    let paths: Vec<String> = other.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(paths, ["/ok.js"]);

    // The four redirects failed, the nonce's script loaded; nothing else
    // was sent.
    let events = network_events(&mut page, 5);
    let sent: Vec<&Value> = events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .map(|event| &event["params"])
        .collect();
    let urls: Vec<&str> = sent
        .iter()
        .map(|sent| sent["request"]["url"].as_str().unwrap())
        .collect();
    let hops = [
        server.url("/hop.js"),
        server.url("/hop.css"),
        server.url("/hop"),
        server.url("/hop.woff"),
    ];
    assert_eq!(
        urls,
        [
            hops[0].as_str(),
            elsewhere("/ok.js").as_str(),
            &hops[1],
            &hops[2],
            &hops[3]
        ],
        "{events:#?}"
    );
    for hop in &hops {
        let id = &sent
            .iter()
            .find(|sent| sent["request"]["url"] == hop.as_str())
            .unwrap()["requestId"];
        let failed = of(&events, "Network.loadingFailed", id);
        assert_eq!(
            (&failed["errorText"], &failed["blockedReason"]),
            (&json!("net::ERR_BLOCKED_BY_CSP"), &json!("csp")),
            "{hop}: {failed}"
        );
    }
}

/// A synchronous XHR's redirect, which the browser follows and asks of
/// the document's policy, fails as one the renderer refuses does: at the
/// redirect, `csp` its reason; where it led isn't asked for.
#[test]
fn a_sync_xhrs_redirect_the_browser_refuses_fails_with_csp_its_reason() {
    let other = server(&[]);
    let server = server(&[
        (
            "/",
            Route::ok("text/html", "<!DOCTYPE html>page")
                .with_header("Content-Security-Policy", "connect-src 'self'"),
        ),
        ("/hop", Route::redirect(302, &other.url("/data"))),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    assert_eq!(
        evaluate(
            &mut page,
            "const x = new XMLHttpRequest(); x.open('GET', '/hop', false); \
             try { x.send(); 'sent' } catch (e) { e.name }",
            None
        ),
        json!("NetworkError")
    );
    let events = network_events(&mut page, 1);
    let failed = of(&events, "Network.loadingFailed", &id_of(&events, "/hop"));
    assert_eq!(
        (&failed["errorText"], &failed["blockedReason"]),
        (&json!("net::ERR_BLOCKED_BY_CSP"), &json!("csp")),
        "{failed}"
    );
    assert!(other.requests().is_empty());
}

/// Each session keeps its own: what it turned on, its limits, the bodies
/// it holds and the requests' bodies; one without `Network` on hears of
/// nothing.
#[test]
fn each_session_keeps_its_own() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>page")),
        ("/a", Route::ok("text/plain", "aaaaaaaaaa")),
        ("/b", Route::ok("text/plain", "bbbbbbbbbb")),
        ("/post", Route::ok("text/plain", "posted")),
    ]);
    let machopo = Machopo::start();
    let (mut first, _) = page(&machopo);
    let (mut second, target) = page(&machopo);
    let (mut quiet, _) = page(&machopo);
    load(&mut first, &server.url("/"));
    first.call(
        None,
        "Network.enable",
        json!({ "maxTotalBufferSize": 15, "maxPostDataSize": 3 }),
    );
    second.call(
        None,
        "Network.enable",
        json!({ "maxResourceBufferSize": 5 }),
    );

    // One after the other: the older is the one dropped.
    evaluate(&mut first, "fetch('/a'); 0", None);
    let mut firsts = network_events(&mut first, 1);
    evaluate(&mut first, "fetch('/b'); 0", None);
    firsts.extend(network_events(&mut first, 1));
    let seconds = network_events(&mut second, 2);
    let body = |client: &mut Client, events: &[Value], path: &str| {
        client.call(
            None,
            "Network.getResponseBody",
            json!({ "requestId": id_of(events, path) }),
        )
    };
    // Ten bytes each, fifteen in all: `/a` made way for `/b`.
    let evicted = "Request content was evicted from inspector cache";
    assert_eq!(body(&mut first, &firsts, "/a")["error"]["message"], evicted);
    assert_eq!(
        body(&mut first, &firsts, "/b")["result"]["body"],
        "bbbbbbbbbb"
    );
    // Five bytes a body at most: neither.
    assert_eq!(
        body(&mut second, &seconds, "/a")["error"]["message"],
        evicted
    );
    assert_eq!(
        body(&mut second, &seconds, "/b")["error"]["message"],
        evicted
    );

    evaluate(
        &mut first,
        "fetch('/post', { method: 'POST', body: 'x=12345' }); 0",
        None,
    );
    let firsts = network_events(&mut first, 1);
    let sent = of(
        &firsts,
        "Network.requestWillBeSent",
        &id_of(&firsts, "/post"),
    );
    assert_eq!(sent["request"]["hasPostData"], true, "{sent}");
    assert!(
        sent["request"].get("postData").is_none(),
        "longer than 3: {sent}"
    );
    let post = first.call(
        None,
        "Network.getRequestPostData",
        json!({ "requestId": id_of(&firsts, "/post") }),
    );
    assert_eq!(post["result"]["postData"], "x=12345");
    network_events(&mut second, 1);

    // One session turning `Network` off leaves the other's on.
    second.call(None, "Network.disable", json!({}));
    let after = body(&mut second, &seconds, "/b");
    assert_eq!(
        after["error"]["message"],
        "No resource with given identifier found"
    );
    evaluate(&mut first, "fetch('/a'); 0", None);
    network_events(&mut first, 1);
    assert_eq!(
        evaluate(&mut quiet, "1", None),
        1,
        "the quiet session is still there"
    );
    assert!(!quiet.came("Network.requestWillBeSent"));
    assert!(!second.came("Network.requestWillBeSent"));
    assert!(!target.is_empty());
}

/// An iframe's document is a request of its own, from the child frame: its
/// id is the loader of the document it brings.
#[test]
fn an_iframes_document_is_its_own_request() {
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>top")),
        ("/child", Route::ok("text/html", "<!DOCTYPE html>child")),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Page.enable", json!({}));
    page.call(None, "Network.enable", json!({}));
    evaluate(
        &mut page,
        &format!(
            "const f = document.createElement('iframe'); f.src = '{}'; document.body.append(f); 0",
            server.url("/child")
        ),
        None,
    );
    let child = page.event("Page.frameAttached")["params"]["frameId"].clone();
    let sent = page.event("Network.requestWillBeSent")["params"].clone();
    let id = sent["requestId"].clone();
    assert_eq!(
        (&sent["type"], &sent["frameId"], &sent["loaderId"]),
        (&json!("Document"), &child, &id),
        "{sent}"
    );
    let navigated = page.event("Page.frameNavigated")["params"]["frame"].clone();
    assert_eq!(navigated["loaderId"], id, "{navigated}");
}

/// What holds in machopo anyway succeeds (no service workers, the network
/// as it is); what it can't do is an error. Cookies are
/// `devtools_cookies`'.
#[test]
fn commands_machopo_cant_carry_out_are_errors() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>page"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    let ok = |page: &mut Client, method: &str, params: Value| {
        let answer = page.call(None, method, params);
        assert!(answer.get("result").is_some(), "{method}: {answer}");
        answer["result"].clone()
    };
    let error = |page: &mut Client, method: &str, params: Value| {
        let answer = page.call(None, method, params);
        assert!(answer.get("error").is_some(), "{method}: {answer}");
    };
    error(
        &mut page,
        "Network.setAttachDebugStack",
        json!({ "enabled": true }),
    );
    ok(&mut page, "Network.enable", json!({}));
    ok(
        &mut page,
        "Network.setAttachDebugStack",
        json!({ "enabled": true }),
    );
    ok(
        &mut page,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": true }),
    );
    ok(
        &mut page,
        "Network.setBypassServiceWorker",
        json!({ "bypass": true }),
    );
    ok(
        &mut page,
        "Network.setBlockedURLs",
        json!({ "urlPatterns": [] }),
    );
    error(
        &mut page,
        "Network.setBlockedURLs",
        json!({ "urlPatterns": [{ "urlPattern": "*", "block": true }] }),
    );
    ok(
        &mut page,
        "Network.setExtraHTTPHeaders",
        json!({ "headers": {} }),
    );
    error(
        &mut page,
        "Network.setExtraHTTPHeaders",
        json!({ "headers": { "X": "1" } }),
    );
    let state = |offline: bool, latency: f64| {
        json!({
            "offline": offline,
            "latency": latency,
            "downloadThroughput": -1,
            "uploadThroughput": -1,
        })
    };
    ok(&mut page, "Network.overrideNetworkState", state(false, 0.0));
    error(&mut page, "Network.overrideNetworkState", state(true, 0.0));
    error(
        &mut page,
        "Network.emulateNetworkConditions",
        state(false, 100.0),
    );
    ok(
        &mut page,
        "Network.emulateNetworkConditions",
        state(false, 0.0),
    );
    let rules = ok(
        &mut page,
        "Network.emulateNetworkConditionsByRule",
        json!({ "offline": false, "matchedNetworkConditions": [] }),
    );
    assert_eq!(rules, json!({ "ruleIds": [] }));
    error(
        &mut page,
        "Network.emulateNetworkConditionsByRule",
        json!({ "offline": true, "matchedNetworkConditions": [] }),
    );
    error(
        &mut page,
        "Network.emulateNetworkConditionsByRule",
        json!({
            "matchedNetworkConditions": [{
                "urlPattern": "",
                "latency": 100,
                "downloadThroughput": -1,
                "uploadThroughput": -1,
            }],
        }),
    );
    ok(&mut page, "Network.clearBrowserCache", json!({}));
    assert_eq!(
        ok(&mut page, "Network.canEmulateNetworkConditions", json!({})),
        json!({ "result": false })
    );
}

/// A response from the HTTP cache is told as `fromDiskCache`; while a
/// session with `Network` on has the cache disabled, the tab's navigations
/// and subresources go past it, until it turns it back on, turns `Network`
/// off or goes; `clearBrowserCache` empties it.
#[test]
fn devtools_sees_the_http_cache_and_can_go_past_it_or_clear_it() {
    let fresh = |content_type: &str, body: &str| {
        Route::ok(content_type, body).with_header("Cache-Control", "max-age=60")
    };
    let server = server(&[
        (
            "/",
            fresh(
                "text/html",
                "<!DOCTYPE html><link rel=stylesheet href=/s.css><img src=/i.png>\
                 <script>fetch('/f')</script>page",
            ),
        ),
        ("/s.css", fresh("text/css", "p {}")),
        ("/i.png", fresh("image/png", "")),
        ("/f", fresh("text/plain", "")),
    ]);
    let machopo = Machopo::start();
    let (mut page, target) = page(&machopo);
    let ok = |page: &mut Client, session: Option<&str>, method: &str, params: Value| {
        let answer = page.call(session, method, params);
        assert!(answer.get("result").is_some(), "{method}: {answer}");
    };
    // Loads `/`: whether the document, its stylesheet, image and fetch came
    // from the cache, and how many times each has reached the server.
    let paths = ["/", "/s.css", "/i.png", "/f"];
    let visit = |page: &mut Client| {
        load(page, &server.url("/"));
        let events = network_events(page, paths.len());
        paths.map(|path| {
            let response =
                &of(&events, "Network.responseReceived", &id_of(&events, path))["response"];
            let reached = server
                .requests()
                .iter()
                .filter(|request| request.target == path)
                .count();
            (response["fromDiskCache"] == true, reached)
        })
    };
    ok(&mut page, None, "Network.enable", json!({}));
    assert_eq!(visit(&mut page), [(false, 1); 4]);
    assert_eq!(visit(&mut page), [(true, 1); 4]);

    ok(
        &mut page,
        None,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": true }),
    );
    assert_eq!(visit(&mut page), [(false, 2); 4]);
    for path in paths {
        let request = server
            .requests()
            .into_iter()
            .rfind(|request| request.target == path)
            .unwrap();
        assert_eq!(request.header("cache-control"), Some("no-cache"), "{path}");
        assert_eq!(request.header("pragma"), Some("no-cache"), "{path}");
    }
    // What went past it is kept.
    ok(
        &mut page,
        None,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": false }),
    );
    assert_eq!(visit(&mut page), [(true, 2); 4]);

    ok(&mut page, None, "Network.clearBrowserCache", json!({}));
    assert_eq!(visit(&mut page), [(false, 3); 4]);

    ok(
        &mut page,
        None,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": true }),
    );
    ok(&mut page, None, "Network.disable", json!({}));
    ok(&mut page, None, "Network.enable", json!({}));
    assert_eq!(visit(&mut page), [(true, 3); 4]);

    // Another session's: the tab goes past the cache while one of them has
    // it disabled.
    let mut browser = machopo.connect_browser();
    let attach = |browser: &mut Client, target: &str| {
        browser.call(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
        )["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let disable_cache = |browser: &mut Client, session: &str| {
        ok(browser, Some(session), "Network.enable", json!({}));
        ok(
            browser,
            Some(session),
            "Network.setCacheDisabled",
            json!({ "cacheDisabled": true }),
        );
    };
    let session = attach(&mut browser, &target);
    // Not while its `Network` is off.
    let refused = browser.call(
        Some(&session),
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": true }),
    );
    assert!(refused.get("error").is_some(), "{refused}");
    assert_eq!(visit(&mut page), [(true, 3); 4]);
    disable_cache(&mut browser, &session);
    assert_eq!(visit(&mut page), [(false, 4); 4]);
    ok(
        &mut browser,
        None,
        "Target.detachFromTarget",
        json!({ "sessionId": session }),
    );
    assert_eq!(visit(&mut page), [(true, 4); 4]);

    // Another tab's session: that tab's.
    let other = browser.call(None, "Target.createTarget", json!({ "url": "about:blank" }));
    let other = other["result"]["targetId"].as_str().unwrap().to_owned();
    let other = attach(&mut browser, &other);
    disable_cache(&mut browser, &other);
    // This tab's own, told again, isn't overruled by it.
    ok(
        &mut page,
        None,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": false }),
    );
    assert_eq!(visit(&mut page), [(true, 4); 4]);

    // A client gone takes its sessions' with it.
    let session = attach(&mut browser, &target);
    disable_cache(&mut browser, &session);
    assert_eq!(visit(&mut page), [(false, 5); 4]);
    drop(browser);
    let start = std::time::Instant::now();
    while !visit(&mut page).iter().all(|(cached, _)| *cached) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "the cache stays disabled"
        );
    }
}

/// A sheet the page loaded is used again without a request, but while its
/// session has the cache disabled: then it is fetched anew each time.
#[test]
fn a_loaded_sheet_is_fetched_again_with_the_cache_disabled() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><link rel=stylesheet href=/s.css>page",
            ),
        ),
        (
            "/s.css",
            Route::ok("text/css", "p {}").with_header("Cache-Control", "max-age=3600"),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    // How many times the sheet has reached the server, one more `<link>` in.
    let add = |page: &mut Client| {
        let answer = page.call(
            None,
            "Runtime.evaluate",
            json!({
                "expression": "new Promise(resolve => {
                    const link = document.createElement('link');
                    link.rel = 'stylesheet';
                    link.href = '/s.css';
                    link.onload = () => resolve('load');
                    link.onerror = () => resolve('error');
                    document.body.append(link);
                })",
                "awaitPromise": true,
            }),
        );
        assert_eq!(answer["result"]["result"]["value"], "load", "{answer}");
        server
            .requests()
            .iter()
            .filter(|request| request.target == "/s.css")
            .count()
    };
    assert_eq!(add(&mut page), 1);
    page.call(None, "Network.enable", json!({}));
    let disable = |page: &mut Client, disabled: bool| {
        let params = json!({ "cacheDisabled": disabled });
        let answer = page.call(None, "Network.setCacheDisabled", params);
        assert!(answer.get("result").is_some(), "{answer}");
    };
    disable(&mut page, true);
    assert_eq!(add(&mut page), 2);
    assert_eq!(add(&mut page), 3);
    disable(&mut page, false);
    assert_eq!(add(&mut page), 3);
}

/// A navigation of the main frame is a request too: the browser tells of
/// it as it starts, redirects and its response comes, the renderer of its
/// body as its document commits; then the document's `DOMContentLoaded`
/// and `load`. Its id is its loader; its body is kept.
#[test]
fn a_navigation_is_told_by_the_browser_and_the_renderer() {
    let html = "<!DOCTYPE html><title>Here</title>";
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html>first")),
        ("/old", Route::redirect(302, "/new")),
        ("/new", Route::ok("text/html", html)),
    ]);
    let machopo = Machopo::start();
    let (mut page, target) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Page.enable", json!({}));
    page.call(
        None,
        "Page.setLifecycleEventsEnabled",
        json!({ "enabled": true }),
    );
    page.call(None, "Network.enable", json!({}));
    let navigated = page.call(None, "Page.navigate", json!({ "url": server.url("/old") }));
    let loader = navigated["result"]["loaderId"].clone();
    let events = network_events(&mut page, 1);
    let methods: Vec<&str> = events
        .iter()
        .filter(|event| event["params"]["requestId"] == loader)
        .map(|event| event["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "Network.requestWillBeSent",
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.dataReceived",
            "Network.loadingFinished",
        ],
        "{events:#?}"
    );
    let sent = of(&events, "Network.requestWillBeSent", &loader);
    assert_eq!(
        (&sent["type"], &sent["loaderId"], &sent["frameId"]),
        (&json!("Document"), &loader, &json!(target)),
        "{sent}"
    );
    assert_eq!(sent["request"]["url"], server.url("/old").as_str());
    let redirected = events
        .iter()
        .find(|event| event["params"].get("redirectResponse").is_some())
        .unwrap();
    assert_eq!(redirected["params"]["redirectResponse"]["status"], 302);
    assert_eq!(
        redirected["params"]["request"]["url"],
        server.url("/new").as_str()
    );
    let received = of(&events, "Network.responseReceived", &loader);
    assert_eq!(received["response"]["url"], server.url("/new").as_str());
    assert_eq!(received["response"]["mimeType"], "text/html");
    // Its body as it came (here at once); what came over the network,
    // only its end tells.
    let data = of(&events, "Network.dataReceived", &loader);
    assert_eq!(
        (&data["dataLength"], &data["encodedDataLength"]),
        (&json!(html.len()), &json!(0))
    );
    let finished = of(&events, "Network.loadingFinished", &loader);
    assert!(finished["encodedDataLength"].as_u64() > Some(html.len() as u64));
    // The same clock as the browser's own events.
    assert!(finished["timestamp"].as_f64() >= sent["timestamp"].as_f64());
    let body = page.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": loader }),
    );
    assert_eq!(body["result"]["body"], html, "{body}");

    let dom_content_loaded = page.event("Page.domContentEventFired")["params"]["timestamp"].clone();
    let loaded = page.event("Page.loadEventFired")["params"]["timestamp"].clone();
    assert!(dom_content_loaded.as_f64() >= sent["timestamp"].as_f64());
    assert!(loaded.as_f64() >= dom_content_loaded.as_f64());
    // The lifecycle events, on the same clock.
    let lifecycle = loop {
        let event = page.event("Page.lifecycleEvent")["params"].clone();
        if event["name"] == "load" && event["loaderId"] == loader {
            break event;
        }
    };
    let (at, sent_at) = (
        lifecycle["timestamp"].as_f64().unwrap(),
        sent["timestamp"].as_f64().unwrap(),
    );
    assert!(
        at >= sent_at && at - sent_at < 30.0,
        "{lifecycle} after {sent}"
    );
}

/// A navigation that fails is a failed request; its error page is no
/// request of its own.
#[test]
fn a_navigation_that_fails_is_a_failed_request() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>first"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    let refused_port = refused_port();
    let refused = format!("http://127.0.0.1:{}/", refused_port.port());
    let navigated = page.call(None, "Page.navigate", json!({ "url": refused }));
    let loader = navigated["result"]["loaderId"].clone();
    let events = network_events(&mut page, 1);
    let failed = of(&events, "Network.loadingFailed", &loader);
    assert_eq!(
        failed["errorText"], "net::ERR_CONNECTION_REFUSED",
        "{failed}"
    );
    assert_eq!(failed["type"], "Document");
    assert!(
        !events
            .iter()
            .any(|event| event["method"] == "Network.responseReceived"),
        "{events:#?}"
    );
    // Off, the browser tells of no more navigations.
    page.call(None, "Network.disable", json!({}));
    load(&mut page, &server.url("/"));
    assert!(!page.came("Network.requestWillBeSent"));
}

/// The browser's own pages make no request.
#[test]
fn the_browsers_own_pages_are_no_requests() {
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    page.call(None, "Network.enable", json!({}));
    load(&mut page, "about:blank");
    assert!(!page.came("Network.requestWillBeSent"));
}

/// DevTools' reload: `Page.reload` with its parameters reloads the page,
/// whose requests the session hears of; a script to run on load machopo can't,
/// nor reload a document no longer shown.
#[test]
fn devtools_reloads_the_page() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>page"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    load(&mut page, &server.url("/"));
    page.call(None, "Network.enable", json!({}));
    let loader =
        page.call(None, "Page.getFrameTree", json!({}))["result"]["frameTree"]["frame"]["loaderId"]
            .clone();
    let script = page.call(
        None,
        "Page.reload",
        json!({ "ignoreCache": true, "scriptToEvaluateOnLoad": "1" }),
    );
    assert!(script.get("error").is_some(), "{script}");
    let stale = page.call(None, "Page.reload", json!({ "loaderId": "0" }));
    assert!(stale.get("error").is_some(), "{stale}");
    let reloaded = page.call(
        None,
        "Page.reload",
        json!({ "ignoreCache": false, "loaderId": loader }),
    );
    assert!(reloaded.get("result").is_some(), "{reloaded}");
    let events = network_events(&mut page, 1);
    let sent = &events[0]["params"];
    assert_eq!(
        (&sent["type"], &sent["request"]["url"]),
        (&json!("Document"), &json!(server.url("/"))),
        "{sent}"
    );
    assert_ne!(sent["loaderId"], loader, "a new document");
}

#[test]
fn mixed_content_reports_mixed_content_blocked_reason_for_subframe_and_redirects() {
    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs");
    let ca_path = certs.join("cacert.pem");
    let leaf = std::fs::read(certs.join("web-platform.test.pem")).expect("wpt leaf cert");
    let key = std::fs::read(certs.join("web-platform.test.key")).expect("wpt leaf key");
    let html = "<!DOCTYPE html>\
                <iframe src=\"http://insecure.example/frame\"></iframe>\
                <script>\
                  fetch('/hop-fetch').catch(() => {});\
                  const x = new XMLHttpRequest();\
                  x.open('GET', '/hop-sync', false);\
                  try { x.send(); } catch (_) {}\
                </script>";
    let server = net::test_server::TestServer::start_https(
        [
            ("/".to_owned(), Route::ok("text/html", html)),
            (
                "/hop-fetch".to_owned(),
                Route::redirect(302, "http://insecure.example/data"),
            ),
            (
                "/hop-sync".to_owned(),
                Route::redirect(302, "http://insecure.example/sync"),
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
    page.call(None, "Network.enable", json!({}));
    load(&mut page, &server.url_for_host("web-platform.test", "/"));

    let events = network_events(&mut page, 4);
    for target in [
        "http://insecure.example/frame",
        &server.url_for_host("web-platform.test", "/hop-fetch"),
        &server.url_for_host("web-platform.test", "/hop-sync"),
    ] {
        let id = id_of(&events, target);
        let failed = of(&events, "Network.loadingFailed", &id);
        assert_eq!(
            (&failed["errorText"], &failed["blockedReason"]),
            (
                &json!("net::ERR_BLOCKED_BY_CLIENT"),
                &json!("mixed-content")
            ),
            "{target}: {failed}"
        );
    }
}

/// DevTools `Network.setCacheDisabled` bypasses the CORS preflight cache and
/// `Network.clearBrowserCache` empties it.
#[test]
fn devtools_cache_controls_apply_to_cors_preflight_cache() {
    let api = server(&[
        (
            "OPTIONS /item",
            Route::ok("text/plain", "")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "PUT")
                .with_header("Access-Control-Allow-Headers", "x-test")
                .with_header("Access-Control-Max-Age", "600"),
        ),
        (
            "PUT /item",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let app = server(&[("/", Route::ok("text/html", "<!DOCTYPE html><p>app</p>"))]);
    let machopo = Machopo::start();
    let (mut page, _) = page(&machopo);
    let ok = |page: &mut Client, method: &str, params: Value| {
        let answer = page.call(None, method, params);
        assert!(answer.get("result").is_some(), "{method}: {answer}");
    };
    ok(&mut page, "Network.enable", json!({}));
    load(&mut page, &app.url("/"));
    let _ = network_events(&mut page, 1);

    let api_url = api.url("/item");
    let fire_put = |page: &mut Client, value: &str| {
        evaluate(
            page,
            &format!(
                "fetch({api_url:?}, {{ method: 'PUT', headers: {{ 'x-test': {value:?} }} }}).then(r => r.text()); 0"
            ),
            None,
        );
        let events = network_events(page, 1);
        let id = id_of(&events, "/item");
        assert_eq!(
            of(&events, "Network.responseReceived", &id)["response"]["status"],
            200
        );
    };
    let options_count = || {
        api.requests()
            .iter()
            .filter(|r| r.method == "OPTIONS" && r.target == "/item")
            .count()
    };

    fire_put(&mut page, "1");
    assert_eq!(options_count(), 1);

    // Cached: skips `OPTIONS`.
    fire_put(&mut page, "2");
    assert_eq!(options_count(), 1);

    // `setCacheDisabled(true)` bypasses lookup and forces a fresh `OPTIONS`.
    ok(
        &mut page,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": true }),
    );
    fire_put(&mut page, "3");
    assert_eq!(options_count(), 2);

    // Re-enabling cache reuses the entry refreshed during bypass.
    ok(
        &mut page,
        "Network.setCacheDisabled",
        json!({ "cacheDisabled": false }),
    );
    fire_put(&mut page, "4");
    assert_eq!(options_count(), 2);

    // `clearBrowserCache` empties the preflight cache too.
    ok(&mut page, "Network.clearBrowserCache", json!({}));
    fire_put(&mut page, "5");
    assert_eq!(options_count(), 3);
}

/// DevTools reports an HSTS upgrade as a synthetic `307 Internal Redirect`
/// `redirectResponse` carrying `Non-Authoritative-Reason: HSTS`.
#[test]
fn hsts_internal_redirect_is_reported_in_devtools_network_events() {
    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs");
    let ca_path = certs.join("cacert.pem");
    let leaf = std::fs::read(certs.join("web-platform.test.pem")).expect("wpt leaf cert");
    let key = std::fs::read(certs.join("web-platform.test.key")).expect("wpt leaf key");
    let https = net::test_server::TestServer::start_https(
        [
            (
                "/enable".to_owned(),
                Route::ok("text/html", "<!DOCTYPE html><p>hsts enabled</p>")
                    .with_header("Strict-Transport-Security", "max-age=3600"),
            ),
            (
                "/target".to_owned(),
                Route::ok("text/html", "<!DOCTYPE html><p>upgraded</p>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("https test server starts");
    let https_port = url::Url::parse(&https.url("/"))
        .expect("url")
        .port()
        .expect("port");
    let ca_str = ca_path.to_str().expect("utf-8 ca path");
    let machopo = Machopo::start_with(&[
        "--host-resolver-rules",
        "MAP *.test 127.0.0.1",
        "--additional-trust-anchors",
        ca_str,
    ]);
    let (mut page, _) = page(&machopo);
    let enabled = page.call(None, "Network.enable", json!({}));
    assert!(enabled.get("result").is_some(), "{enabled}");

    // 1. Prime HSTS over HTTPS.
    load(
        &mut page,
        &https.url_for_host("web-platform.test", "/enable"),
    );
    let _ = network_events(&mut page, 1);

    // 2. Navigate to `http://web-platform.test:{port}/target`: DevTools sees
    // the synthetic `307 Internal Redirect` with `Non-Authoritative-Reason: HSTS`
    // and the final `200` on `https://`.
    let http_target = format!("http://web-platform.test:{https_port}/target");
    let https_target = format!("https://web-platform.test:{https_port}/target");
    load(&mut page, &http_target);
    let events = network_events(&mut page, 1);

    let redirect_sent = events
        .iter()
        .find(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"].get("redirectResponse").is_some()
        })
        .unwrap_or_else(|| panic!("expected HSTS redirectResponse event: {events:#?}"));
    let params = &redirect_sent["params"];
    assert_eq!(params["request"]["url"], https_target, "{params}");
    let redirect = &params["redirectResponse"];
    assert_eq!(redirect["status"], 307, "{redirect}");
    assert_eq!(redirect["statusText"], "Internal Redirect", "{redirect}");
    assert_eq!(
        redirect["headers"]["non-authoritative-reason"], "HSTS",
        "{redirect}"
    );
    assert_eq!(redirect["headers"]["location"], https_target, "{redirect}");

    let id = &params["requestId"];
    let final_resp = of(&events, "Network.responseReceived", id);
    assert_eq!(final_resp["response"]["url"], https_target, "{final_resp}");
    assert_eq!(final_resp["response"]["status"], 200, "{final_resp}");
}
