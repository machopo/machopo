//! The dialogs script opens (`alert()`, `confirm()`, `prompt()`) as DevTools
//! clients hear of them and answer them, against the `machopo` binary with
//! its pipe: `Page.javascriptDialogOpening`, `javascriptDialogClosed` and
//! `handleJavaScriptDialog`. What a page session with `Page` on doesn't
//! answer, nobody does: automation shows none.

use std::time::{Duration, Instant};

use net::test_server::{Route, TestServer};
use protocol::automation::{DialogResult, Error, Event, EventKind, INVALID_PARAMS, Rect};
use serde_json::{Value, json};

use crate::automation_pipe::{Browser, script, server};
use crate::remote_debugging::Machopo;

const PAGE: &str = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
    <div id=b style='height: 100px'></div><script>window.log = [];</script>";

fn page() -> TestServer {
    server(&[("/", Route::ok("text/html", PAGE))])
}

/// Script of `session`'s page runs `body`: the command's id.
fn run(browser: &mut Browser, session: &str, body: &str) -> i32 {
    let params = json!({ "script": body, "args": [] });
    browser.send_for_later(Some(session), "Machopo.executeScript", params)
}

/// The value of a script that ran.
fn value(browser: &mut Browser, id: i32) -> Value {
    browser.answer(id).unwrap()["value"].clone()
}

/// A session of `target` that hears of no dialog: `Page` is off.
fn attach_quietly(browser: &mut Browser, target: &str) -> String {
    let params = json!({ "targetId": target, "flatten": true });
    let attached = browser.call(None, "Target.attachToTarget", params);
    attached.unwrap()["sessionId"].as_str().unwrap().to_owned()
}

/// `Page.handleJavaScriptDialog` on `session`.
fn handle(browser: &mut Browser, session: &str, params: Value) -> Result<Value, Error> {
    browser.call(Some(session), "Page.handleJavaScriptDialog", params)
}

/// The next event of a dialog: its session, and what it says.
fn dialog_event(browser: &mut Browser) -> (String, EventKind) {
    browser.wait_for(|event: &Event| match &event.event {
        EventKind::JavascriptDialogOpening { .. } | EventKind::JavascriptDialogClosed { .. } => {
            Some((event.session_id.clone().unwrap(), event.event.clone()))
        }
        _ => None,
    })
}

/// The message of the dialog that opens next.
fn opening(browser: &mut Browser) -> String {
    match dialog_event(browser).1 {
        EventKind::JavascriptDialogOpening { message, .. } => message,
        event => panic!("{event:?}"),
    }
}

/// How the dialog closes: accepted or not, and what was entered.
fn closed(browser: &mut Browser) -> (bool, String) {
    match dialog_event(browser).1 {
        EventKind::JavascriptDialogClosed {
            result, user_input, ..
        } => (result, user_input),
        event => panic!("{event:?}"),
    }
}

fn no_dialog(answer: Result<Value, Error>) {
    let error = answer.unwrap_err();
    assert_eq!(error.code, INVALID_PARAMS);
    assert_eq!(error.message, "No dialog is showing");
}

/// The session is told what script asks and who else asks the user, and
/// script goes on with its answer, once it is told the dialog closed.
#[test]
fn a_page_session_hears_of_a_dialog_and_answers_it() {
    let server = page();
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let frame_id = browser.targets()[0].clone();
    no_dialog(handle(&mut browser, &session, json!({ "accept": true })));

    let mut ask = |body: &str, kind: &str, default_prompt: &str, answer: Value| {
        let asked = run(&mut browser, &session, body);
        let (of, event) = dialog_event(&mut browser);
        assert_eq!(of, session);
        assert_eq!(
            event,
            EventKind::JavascriptDialogOpening {
                url: server.url("/"),
                frame_id: frame_id.clone(),
                message: "a\nb".into(),
                kind: kind.into(),
                has_browser_handler: false,
                default_prompt: default_prompt.into(),
            }
        );
        handle(&mut browser, &session, answer.clone()).unwrap();
        // Told before the command was answered.
        assert!(
            browser
                .heard()
                .iter()
                .any(|event| matches!(event.event, EventKind::JavascriptDialogClosed { .. }))
        );
        let closed = closed(&mut browser);
        assert_eq!(closed.0, answer["accept"] == true);
        no_dialog(handle(&mut browser, &session, answer));
        (closed.1, value(&mut browser, asked))
    };
    assert_eq!(
        ask(
            "return String(alert('a\\r\\nb'))",
            "alert",
            "",
            json!({ "accept": true })
        ),
        (String::new(), json!("undefined"))
    );
    let confirm = "return confirm('a\\nb')";
    assert_eq!(
        ask(confirm, "confirm", "", json!({ "accept": true })).1,
        true
    );
    assert_eq!(
        ask(confirm, "confirm", "", json!({ "accept": false })).1,
        false
    );
    let prompt = "return prompt('a\\nb', 'c')";
    assert_eq!(
        ask(
            prompt,
            "prompt",
            "c",
            json!({ "accept": true, "promptText": "d" })
        ),
        ("d".to_owned(), json!("d"))
    );
    // Not its default: the client says what is entered.
    assert_eq!(
        ask(prompt, "prompt", "c", json!({ "accept": true })),
        (String::new(), json!(""))
    );
    assert_eq!(
        ask(
            prompt,
            "prompt",
            "c",
            json!({ "accept": false, "promptText": "d" })
        ),
        (String::new(), Value::Null)
    );
    assert!(browser.end().success());
}

/// A dialog no session would answer is canceled as it opens, or as the last
/// that would goes: `Page.disable`, detached.
#[test]
fn a_dialog_nobody_hears_of_is_canceled() {
    let mut browser = Browser::start();
    let target = browser.targets()[0].clone();
    let asking = "return [confirm('?'), prompt('?', 'a')]";
    let quiet = attach_quietly(&mut browser, &target);
    let canceled = Ok(json!([false, null]));
    assert_eq!(
        script(&mut browser, &quiet, asking, json!([])),
        canceled.clone()
    );

    let first = browser.attach();
    let second = browser.attach();
    let asked = run(&mut browser, &quiet, "return confirm('one')");
    assert_eq!(opening(&mut browser), "one");
    assert_eq!(opening(&mut browser), "one", "each hears of it");
    // Its renderer answers once script goes on.
    let disabled = browser.send_for_later(Some(&first), "Page.disable", json!({}));
    no_dialog(handle(&mut browser, &first, json!({ "accept": true })));
    handle(&mut browser, &second, json!({ "accept": true })).unwrap();
    assert_eq!(closed(&mut browser), (true, String::new()));
    assert_eq!(
        value(&mut browser, asked),
        true,
        "the second was there still"
    );
    browser.answer(disabled).unwrap();

    let asked = run(&mut browser, &quiet, "return confirm('two')");
    assert_eq!(opening(&mut browser), "two");
    browser
        .call(
            None,
            "Target.detachFromTarget",
            json!({ "sessionId": second }),
        )
        .unwrap();
    assert_eq!(value(&mut browser, asked), false);
    assert_eq!(script(&mut browser, &quiet, asking, json!([])), canceled);
    assert!(browser.end().success());
}

/// A tab's dialogs are for the sessions of its page with `Page` on: not for
/// one without, nor another tab's, which hears of nothing, may close none,
/// and keeps none open.
#[test]
fn another_tabs_session_has_no_part_in_a_dialog() {
    let mut browser = Browser::start();
    let page = browser.attach();
    let target = browser.targets()[0].clone();
    let quiet = attach_quietly(&mut browser, &target);
    let made = browser
        .call(
            None,
            "Target.createTarget",
            json!({ "url": "about:blank", "background": true }),
        )
        .unwrap();
    let other = browser.attach_to(made["targetId"].as_str().unwrap());

    let asked = run(&mut browser, &quiet, "return confirm('?')");
    let (of, _) = dialog_event(&mut browser);
    assert_eq!(of, page);
    no_dialog(handle(&mut browser, &other, json!({ "accept": true })));
    no_dialog(handle(&mut browser, &quiet, json!({ "accept": true })));
    // The last of this page's that would answer.
    let disabled = browser.send_for_later(Some(&page), "Page.disable", json!({}));
    assert_eq!(value(&mut browser, asked), false);
    browser.answer(disabled).unwrap();
    let told = |event: &Event| matches!(event.event, EventKind::JavascriptDialogClosed { .. });
    assert!(!browser.heard().iter().any(told));
    assert!(browser.end().success());
}

/// The session of a frame in a renderer of its own isn't its page's: the
/// page's hears of the dialogs of both.
#[test]
fn a_frames_session_has_no_part_in_a_dialog() {
    let server = server(&[
        ("/", Route::ok("text/html", PAGE)),
        (
            "/child",
            Route::ok(
                "text/html",
                "<!DOCTYPE html>Child<script>onmessage = () => \
                   parent.postMessage(String(confirm('from the child')), '*')</script>",
            ),
        ),
    ]);
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let child = server.url_for_host("localhost", "/child");
    let grow = "const f = document.createElement('iframe'); f.src = args[0]; \
                const loaded = new Promise(done => f.onload = done); \
                document.body.append(f); await loaded";
    let grow = grow.replace("args[0]", "arguments[0]");
    script(&mut browser, &session, &grow, json!([child])).unwrap();
    let targets = browser.targets();
    assert_eq!(targets.len(), 2, "{targets:?}");
    let frame = browser.attach_to(&targets[1]);

    let asked = run(&mut browser, &session, "return confirm('?')");
    assert_eq!(dialog_event(&mut browser).0, session);
    let refused = handle(&mut browser, &frame, json!({ "accept": true })).unwrap_err();
    assert_eq!(
        refused.message,
        "Command can only be executed on top-level targets"
    );
    handle(&mut browser, &session, json!({ "accept": true })).unwrap();
    let (of, event) = dialog_event(&mut browser);
    assert_eq!(of, session, "{event:?}");
    assert_eq!(value(&mut browser, asked), true);

    // The frame's own dialog too, and the page isn't in it.
    let ask = "window.heard = 'nothing'; onmessage = e => { heard = e.data }; \
               document.querySelector('iframe').contentWindow.postMessage('ask', '*')";
    script(&mut browser, &session, ask, json!([])).unwrap();
    let (of, event) = dialog_event(&mut browser);
    let EventKind::JavascriptDialogOpening {
        url,
        frame_id,
        message,
        ..
    } = event
    else {
        panic!("{event:?}");
    };
    assert_eq!((of, message.as_str()), (session.clone(), "from the child"));
    assert_eq!((url, frame_id), (child, targets[1].clone()));
    let heard = |browser: &mut Browser| script(browser, &session, "return heard", json!([]));
    assert_eq!(heard(&mut browser), Ok(json!("nothing")));
    handle(&mut browser, &frame, json!({ "accept": true })).unwrap_err();
    handle(&mut browser, &session, json!({ "accept": true })).unwrap();
    assert_eq!(dialog_event(&mut browser).0, session);
    let deadline = Instant::now() + Duration::from_secs(30);
    while heard(&mut browser) != Ok(json!("true")) {
        assert!(Instant::now() < deadline, "the frame's script goes on");
    }

    // Alone, it keeps none open.
    browser
        .call(Some(&session), "Page.disable", json!({}))
        .unwrap();
    assert_eq!(
        script(&mut browser, &session, "return confirm('?')", json!([])),
        Ok(json!(false))
    );
    assert!(browser.end().success());
}

/// A client that goes without a word takes the dialog only it would have
/// answered with it.
#[test]
fn a_dialog_goes_with_the_client_that_hears_of_it() {
    let mut machopo = Machopo::start();
    let target = machopo.targets()[0]["id"].clone();
    let attach = json!({ "targetId": target, "flatten": true });
    let session = |attached: &Value| attached["result"]["sessionId"].as_str().unwrap().to_owned();
    let quiet = session(&machopo.pipe_call(None, "Target.attachToTarget", attach.clone()));
    let mut client = machopo.connect_browser();
    let page = session(&client.call(None, "Target.attachToTarget", attach));
    client.call(Some(&page), "Page.enable", json!({}));
    let ask = "window.got = 'waits'; setTimeout(() => { got = confirm('?') })";
    client.send(
        Some(&page),
        "Runtime.evaluate",
        json!({ "expression": ask }),
    );
    client.event("Page.javascriptDialogOpening");
    drop(client);
    let got = machopo.pipe_call(
        Some(&quiet),
        "Machopo.executeScript",
        json!({ "script": "return got", "args": [] }),
    );
    assert_eq!(got["result"]["value"], false, "{got}");
}

/// Each session with `Page` on hears of a dialog and of its end, and the
/// first to answer is the one script hears. One that came after it opened
/// isn't asked, but hears of its end.
#[test]
fn the_first_answer_is_the_one() {
    let mut browser = Browser::start();
    let sessions = [browser.attach(), browser.attach()];
    let asked = run(&mut browser, &sessions[0], "return prompt('?')");
    let mut told = [dialog_event(&mut browser).0, dialog_event(&mut browser).0];
    told.sort();
    let mut expected = sessions.clone();
    expected.sort();
    assert_eq!(told, expected);
    let target = browser.targets()[0].clone();
    let late = attach_quietly(&mut browser, &target);
    // Its renderer answers once script goes on.
    let enabled = browser.send_for_later(Some(&late), "Page.enable", json!({}));
    no_dialog(handle(&mut browser, &late, json!({ "accept": true })));
    let answer = json!({ "accept": true, "promptText": "first" });
    handle(&mut browser, &sessions[1], answer).unwrap();
    no_dialog(handle(
        &mut browser,
        &sessions[0],
        json!({ "accept": true }),
    ));
    for _ in 0..3 {
        assert_eq!(closed(&mut browser), (true, "first".to_owned()));
    }
    assert_eq!(value(&mut browser, asked), "first");
    browser.answer(enabled).unwrap();
    assert!(browser.end().success());
}

/// Where the window shows dialogs too, whoever answers first closes both;
/// that DevTools goes away leaves it to the user.
#[test]
fn the_user_and_a_session_are_both_asked() {
    let server = page();
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    browser
        .call(
            Some(&session),
            "Machopo.setJavaScriptDialogs",
            json!({ "enabled": true }),
        )
        .unwrap();
    let key = |browser: &mut Browser, key: &str| {
        browser
            .call(
                Some(&session),
                "Machopo.dispatchWindowInput",
                json!({ "type": "key", "key": key }),
            )
            .unwrap();
    };

    let asked = run(&mut browser, &session, "return confirm('?')");
    let (_, event) = dialog_event(&mut browser);
    assert!(
        matches!(
            event,
            EventKind::JavascriptDialogOpening {
                has_browser_handler: true,
                ..
            }
        ),
        "{event:?}"
    );
    key(&mut browser, "Enter");
    assert_eq!(closed(&mut browser), (true, String::new()));
    assert_eq!(value(&mut browser, asked), true);
    no_dialog(handle(&mut browser, &session, json!({ "accept": true })));

    let asked = run(&mut browser, &session, "return confirm('?')");
    opening(&mut browser);
    handle(&mut browser, &session, json!({ "accept": true })).unwrap();
    assert_eq!(closed(&mut browser), (true, String::new()));
    assert_eq!(value(&mut browser, asked), true);
    assert!(browser.end().success());
}

/// `Machopo.getDialog` tells the dialog as the user has it on the
/// window: none where only a session is asked, nor on another tab; its
/// buttons are where a click presses them.
#[test]
fn the_dialog_shown_is_read_and_clicked() {
    let server = page();
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let shown = |browser: &mut Browser| {
        let answer = browser.call(Some(&session), "Machopo.getDialog", json!({}));
        serde_json::from_value::<DialogResult>(answer.unwrap())
            .unwrap()
            .dialog
    };
    let click = |browser: &mut Browser, button: Rect| {
        let at = json!({
            "type": "click",
            "x": button.x + button.width / 2.0,
            "y": button.y + button.height / 2.0,
        });
        let method = "Machopo.dispatchWindowInput";
        browser.call(Some(&session), method, at).unwrap();
    };
    assert_eq!(shown(&mut browser), None);

    let asked = run(&mut browser, &session, "return confirm('of the session')");
    opening(&mut browser);
    assert_eq!(shown(&mut browser), None);
    handle(&mut browser, &session, json!({ "accept": true })).unwrap();
    closed(&mut browser);
    browser.answer(asked).unwrap();

    let method = "Machopo.setJavaScriptDialogs";
    let enabled = json!({ "enabled": true });
    browser.call(Some(&session), method, enabled).unwrap();
    let shows = |browser: &mut Browser| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(dialog) = shown(browser) {
                break dialog;
            }
            assert!(Instant::now() < deadline, "no dialog shows");
        }
    };
    let url = server.url("");
    let host = url.trim_start_matches("http://");
    for accept in [true, false] {
        let asked = run(&mut browser, &session, "return confirm('two\\nlines')");
        opening(&mut browser);
        let dialog = shows(&mut browser);
        // In marks that keep its direction to itself.
        assert_eq!(dialog.title, format!("\u{2068}{host}\u{2069} says"));
        assert_eq!(dialog.message, "two\nlines");
        let cancel = dialog.cancel.expect("a confirm() has two buttons");
        // Side by side.
        assert_eq!(cancel.y, dialog.ok.y);
        assert!(cancel.x + cancel.width <= dialog.ok.x, "{dialog:?}");
        click(&mut browser, if accept { dialog.ok } else { cancel });
        assert_eq!(closed(&mut browser), (accept, String::new()));
        assert_eq!(shown(&mut browser), None);
        assert_eq!(value(&mut browser, asked), accept);
    }
    let asked = run(&mut browser, &session, "alert('one')");
    opening(&mut browser);
    let dialog = shows(&mut browser);
    assert_eq!((&*dialog.message, dialog.cancel), ("one", None));
    click(&mut browser, dialog.ok);
    assert_eq!(closed(&mut browser), (true, String::new()));
    browser.answer(asked).unwrap();
    assert!(browser.end().success());
}

/// The page hears the input it gets with its script in a dialog once that
/// goes on, there being no dialog on the window to keep it from it: a
/// command is answered then. A navigation closes the dialog.
#[test]
fn input_waits_for_the_dialog_and_a_navigation_doesnt() {
    let server = page();
    let mut browser = Browser::start();
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    script(
        &mut browser,
        &session,
        "for (const type of ['mousedown', 'mouseup', 'click']) \
         addEventListener(type, () => log.push(type)); \
         addEventListener('mousedown', () => log.push(confirm('?')))",
        json!([]),
    )
    .unwrap();
    let mouse = |browser: &mut Browser, kind: &str, buttons: u8| {
        let params = json!({
            "type": kind, "x": 10, "y": 10,
            "button": "left", "buttons": buttons, "clickCount": 1,
        });
        browser.send_for_later(Some(&session), "Input.dispatchMouseEvent", params)
    };
    let pressed = mouse(&mut browser, "mousePressed", 1);
    assert_eq!(opening(&mut browser), "?");
    let released = mouse(&mut browser, "mouseReleased", 0);
    // Neither is answered before the dialog is.
    handle(&mut browser, &session, json!({ "accept": true })).unwrap();
    browser.answer(pressed).unwrap();
    browser.answer(released).unwrap();
    assert_eq!(
        script(&mut browser, &session, "return log", json!([])),
        Ok(json!(["mousedown", true, "mouseup", "click"]))
    );

    closed(&mut browser);
    // The page's own, no command waiting for it.
    let left = run(&mut browser, &session, "setTimeout(() => alert('stay'))");
    browser.answer(left).unwrap();
    assert_eq!(opening(&mut browser), "stay");
    let loader = browser.start_navigation(&session, &server.url("/?next"));
    assert_eq!(closed(&mut browser), (false, String::new()));
    browser.load(&loader);
    assert_eq!(
        script(&mut browser, &session, "return location.search", json!([])),
        Ok(json!("?next"))
    );
    assert!(browser.end().success());
}
