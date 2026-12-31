//! What is in place of a page that didn't load, as the user meets it: the
//! button, a frame's that says why where the pointer is, the UI's language.
//! (What it says of each error is `browser`'s to test.)

use net::test_server::Route;
use protocol::automation::EventKind;
use serde_json::{Value, json};

use crate::automation_pipe::{Browser, script, script_in, server, switch_in};

/// Redirected for good: `ERR_TOO_MANY_REDIRECTS`.
fn loops() -> Route {
    Route::redirect(302, "/x")
}

fn mouse(browser: &mut Browser, session: &str, kind: &str, (x, y): (f64, f64)) {
    let mut params = json!({ "type": kind, "x": x, "y": y });
    if kind != "mouseMoved" {
        params["button"] = json!("left");
        params["clickCount"] = json!(1);
    }
    browser
        .call(Some(session), "Input.dispatchMouseEvent", params)
        .unwrap();
}

fn click(browser: &mut Browser, session: &str, at: (f64, f64)) {
    mouse(browser, session, "mousePressed", at);
    mouse(browser, session, "mouseReleased", at);
}

/// In the same entry of the session's history.
#[test]
fn the_button_loads_the_page_again() {
    let server = server(&[("/x", loops())]);
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/x"));
    let page = "const { x, y } = document.querySelector('button').getBoundingClientRect(); \
        return [document.querySelector('h1').textContent, history.length, x + 5, y + 5]";
    let page = script(&mut browser, &session, page, json!([])).unwrap();
    assert_eq!(page[0], "This page isn't working");

    let back = "<!DOCTYPE html><title>Back</title>";
    server.serve("/x", Route::ok("text/html", back));
    let button = (page[2].as_f64().unwrap(), page[3].as_f64().unwrap());
    click(&mut browser, &session, button);
    browser.wait_for(|event| match &event.event {
        EventKind::LifecycleEvent { name, .. } if name == "load" => Some(()),
        _ => None,
    });
    let now = "return [document.title, location.pathname, history.length]";
    assert_eq!(
        script(&mut browser, &session, now, json!([])),
        Ok(json!(["Back", "/x", page[1]]))
    );
    assert!(browser.end().success());
}

/// A popup of a page whose sandbox runs no scripts is sandboxed as it is.
#[test]
fn there_is_no_button_in_a_sandbox_that_would_not_run_it() {
    let link = "<!DOCTYPE html><style>a { position: fixed; inset: 0 }</style>\
        <a href=/x target=_blank>Loops</a>";
    let sandboxed =
        Route::ok("text/html", link).with_header("Content-Security-Policy", "sandbox allow-popups");
    let server = server(&[("/", sandboxed), ("/x", loops())]);
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let first = browser.targets();
    let discover = json!({ "discover": true });
    browser
        .call(None, "Target.setDiscoverTargets", discover)
        .unwrap();
    click(&mut browser, &session, (5.0, 5.0));
    let popup = browser.wait_for(|event| match &event.event {
        EventKind::TargetCreated { target_info } if !first.contains(&target_info.target_id) => {
            Some(target_info.target_id.clone())
        }
        _ => None,
    });
    browser.attach_to(&popup);
    // Until the page that failed has taken the place of the tab's first.
    let said = loop {
        let title = browser.query("h1");
        if title["element"].is_object() {
            break title;
        }
    };
    assert_eq!(said["element"]["text"], "This page isn't working");
    assert_eq!(browser.query("button")["element"], Value::Null);
    assert!(browser.end().success());
}

#[test]
fn a_frame_says_why_where_the_pointer_is() {
    let page = "<!DOCTYPE html><style>body { margin: 0 } \
        iframe { position: absolute; top: 50px; border: 0 }</style>\
        <iframe src=/x style='left: 0; width: 400px; height: 200px'></iframe>\
        <iframe src=/x style='left: 400px; width: 150px; height: 90px'></iframe>";
    let server = server(&[("/", Route::ok("text/html", page)), ("/x", loops())]);
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let frames = [0, 1].map(|index| {
        let frame = switch_in(&mut browser, &session, None, json!({ "index": index })).unwrap();
        frame.as_str().unwrap().to_owned()
    });
    let said = |browser: &mut Browser, frame: &str| {
        let read = "const p = document.querySelector('p'), style = getComputedStyle(p); \
            return [document.body.textContent, style.display, style.visibility]";
        script_in(browser, &session, Some(frame), read, json!([])).unwrap()
    };
    const WHY: &str = "127.0.0.1 redirected too many times.";
    let [big, small] = &frames;
    assert_eq!(said(&mut browser, big), json!([WHY, "block", "hidden"]));
    mouse(&mut browser, &session, "mouseMoved", (200.0, 60.0));
    assert_eq!(said(&mut browser, big), json!([WHY, "block", "visible"]));
    // No room for it.
    mouse(&mut browser, &session, "mouseMoved", (450.0, 60.0));
    assert_eq!(said(&mut browser, small)[1], "none");
    // The pointer has left the first.
    assert_eq!(said(&mut browser, big), json!([WHY, "block", "hidden"]));
    assert!(browser.end().success());
}

#[test]
fn it_is_in_the_uis_language() {
    let server = server(&[("/x", loops())]);
    let mut browser = Browser::start_with_args_and_env(&["--lang=ja"], &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/x"));
    let read = "return [document.documentElement.lang, document.querySelector('h1').textContent, \
        document.querySelector('button').textContent]";
    assert_eq!(
        script(&mut browser, &session, read, json!([])),
        Ok(json!(["ja", "このページは動作していません", "再読み込み"]))
    );
    assert!(browser.end().success());
}
