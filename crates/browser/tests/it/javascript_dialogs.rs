//! The dialogs script opens (`alert()`, `confirm()`, `prompt()`), on the
//! browser's side: which show, what closes them and what script hears then,
//! and what of the tab waits meanwhile.
//!
//! Most with a renderer the test speaks for, whose script "waits" as long
//! as the test sends nothing more; the last with pages and their script.

use std::time::{Duration, Instant};

use browser::{BadMessageReason, HangTimeouts, JavaScriptDialog, JavaScriptDialogEvent};
use net::test_server::{Gate, Route};
use protocol::input::InputEvent;
use protocol::renderer::{
    BeginNavigationKind, JavaScriptDialogReply, JavaScriptDialogType, PopupMenuResult,
    RendererHostMsg, RendererMsg,
};
use protocol::sandbox::SandboxFlags;
use protocol::{BoundedUrl, FrameToken, LocalFrameToken, bounded_dialog_text};

use crate::fake_renderer::{Committed, FakeRenderer};
use crate::navigation::{TIMEOUT, in_memory, server};
use crate::site_per_process::{OopifTab, in_process_launcher};

fn pages() -> net::test_server::TestServer {
    server(&[
        ("/", Route::ok("text/html", "<p>one</p>")),
        ("/two", Route::ok("text/html", "<p>two</p>")),
        (
            "/asks",
            Route::ok(
                "text/html",
                "<script>parent.postMessage(String(confirm('?')), '*')</script>",
            ),
        ),
    ])
}

/// A tab in front, whose embedder shows dialogs, with `url` committed.
fn tab_at(url: &str) -> (FakeRenderer, Committed) {
    let mut r = FakeRenderer::new(in_memory());
    r.web_contents.set_javascript_dialogs_enabled(true);
    let page = r.commit(url, TIMEOUT).expect("commits");
    (r, page)
}

fn prompt(default_value: &str) -> JavaScriptDialogType {
    JavaScriptDialogType::Prompt {
        default_value: bounded_dialog_text(default_value),
    }
}

fn accepted(user_input: &str) -> JavaScriptDialogReply {
    JavaScriptDialogReply::Accepted {
        user_input: bounded_dialog_text(user_input),
    }
}

use JavaScriptDialogReply::Canceled;
use JavaScriptDialogType::{Alert, Confirm};

/// Script of `frame` opens a dialog, as request `id`.
fn open(
    r: &mut FakeRenderer,
    frame: LocalFrameToken,
    id: u64,
    kind: JavaScriptDialogType,
    message: &str,
) {
    r.send(RendererHostMsg::RunModalDialog {
        request_id: id,
        frame,
        dialog: protocol::renderer::JavaScriptDialog {
            message: bounded_dialog_text(message),
            kind,
        },
    });
}

/// What script heard of its dialogs, by request, in order.
fn replies(r: &FakeRenderer) -> Vec<(u64, JavaScriptDialogReply)> {
    r.heard
        .iter()
        .filter_map(|msg| match msg {
            RendererMsg::ModalDialogClosed { request_id, reply } => {
                Some((*request_id, reply.clone()))
            }
            _ => None,
        })
        .collect()
}

/// What the browser put in the page's console, each with the frame it was.
fn console(r: &FakeRenderer) -> Vec<(LocalFrameToken, String)> {
    r.heard
        .iter()
        .filter_map(|msg| match msg {
            RendererMsg::AddMessageToConsole { frame, text, .. } => Some((*frame, text.clone())),
            _ => None,
        })
        .collect()
}

/// The dialog the embedder shows, told of each change.
fn shown(r: &FakeRenderer) -> Option<&JavaScriptDialog> {
    assert_eq!(r.dialog.as_ref(), r.web_contents.javascript_dialog());
    r.dialog.as_ref()
}

/// The user closes the dialog shown.
fn answer(r: &mut FakeRenderer, reply: JavaScriptDialogReply) {
    let id = shown(r).expect("a dialog shows").id;
    r.web_contents.respond_javascript_dialog(id, reply);
    r.settle();
}

/// `page`'s script navigates it to `url`.
fn begin_navigation(r: &mut FakeRenderer, page: &Committed, url: &str, gesture: bool) {
    r.send(RendererHostMsg::BeginNavigation {
        frame: FrameToken::Local(page.frame),
        initiator: page.frame,
        id: 1,
        kind: BeginNavigationKind::To {
            url: BoundedUrl::try_new(url).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: gesture,
        referrer_policy: protocol::network::ReferrerPolicy::Default,
    });
}

/// The task that asked for the navigation is over.
fn end_task(r: &mut FakeRenderer) {
    r.send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![1] });
}

/// `parent`'s document has a new `<iframe>`, `frame`.
fn new_child(parent: LocalFrameToken, frame: LocalFrameToken) -> RendererHostMsg {
    RendererHostMsg::DidCreateChildFrame {
        parent,
        frame,
        name: protocol::BoundedFrameName::new(),
        created_by_script: true,
        sandbox: SandboxFlags::NONE,
        container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
    }
}

/// `frame` has committed the last navigation it was told to, to `url`.
fn did_commit(r: &mut FakeRenderer, frame: LocalFrameToken, url: &str) {
    let navigation_id = r
        .heard
        .iter()
        .rev()
        .find_map(|msg| match msg {
            RendererMsg::CommitNavigation { navigation_id, .. } => Some(*navigation_id),
            _ => None,
        })
        .unwrap();
    r.send(RendererHostMsg::DidCommitNavigation {
        frame,
        navigation_id,
        url: BoundedUrl::try_new(url).unwrap(),
    });
}

fn commits(r: &FakeRenderer) -> Vec<String> {
    r.heard
        .iter()
        .filter_map(|msg| match msg {
            RendererMsg::CommitNavigation { url, .. } => Some(url.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn script_waits_for_what_the_user_answers() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 7, prompt("Ada"), "a\r\nb\rc\nd");
    let dialog = shown(&r).expect("shows").clone();
    assert_eq!(dialog.kind, prompt("Ada"));
    assert_eq!(
        dialog.message, "a\nb\nc\nd",
        "each line's end is a line feed"
    );
    assert_eq!(
        dialog.origin,
        url::Url::parse(&srv.url("/")).unwrap().origin()
    );
    assert!(dialog.same_origin_as_main_frame);
    assert_eq!(replies(&r), [], "script waits");

    r.web_contents
        .respond_javascript_dialog(dialog.id + 1, accepted("no"));
    assert_eq!(shown(&r), Some(&dialog), "that was another's answer");

    answer(&mut r, accepted("Grace"));
    assert_eq!(replies(&r), [(7, accepted("Grace"))]);
    assert_eq!(shown(&r), None);
    r.web_contents
        .respond_javascript_dialog(dialog.id, accepted("again"));
    r.settle();
    assert_eq!(replies(&r).len(), 1, "it is closed");
    r.shutdown();
}

#[test]
fn each_is_canceled_where_the_embedder_shows_none() {
    let srv = pages();
    let mut r = FakeRenderer::new(in_memory());
    let page = r.commit(&srv.url("/"), TIMEOUT).expect("commits");
    open(&mut r, page.frame, 1, Alert, "");
    open(&mut r, page.frame, 2, Confirm, "");
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r), [(1, Canceled), (2, Canceled)]);
    r.shutdown();
}

#[test]
fn another_dialog_closes_the_one_before() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 1, Confirm, "one");
    let first = shown(&r).unwrap().id;
    open(&mut r, page.frame, 2, Confirm, "two");
    assert_eq!(replies(&r), [(1, Canceled)]);
    assert_eq!(shown(&r).unwrap().message, "two");
    r.web_contents
        .respond_javascript_dialog(first, accepted(""));
    r.settle();
    assert_eq!(
        replies(&r).len(),
        1,
        "a click on the first isn't the second's"
    );
    r.shutdown();
}

#[test]
fn a_tab_behind_shows_an_alert_once_it_is_in_front_and_no_other() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.was_hidden();
    open(&mut r, page.frame, 1, Alert, "later");
    assert_eq!(replies(&r), [(1, accepted(""))], "script goes on");
    assert_eq!(shown(&r), None);
    assert_eq!(console(&r), [], "it isn't lost");
    r.web_contents.was_shown();
    r.settle();
    assert_eq!(shown(&r).unwrap().message, "later");
    answer(&mut r, accepted(""));
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r).len(), 1, "script was told once");

    r.web_contents.was_hidden();
    open(&mut r, page.frame, 2, Confirm, "");
    open(&mut r, page.frame, 3, prompt(""), "");
    assert_eq!(replies(&r)[1..], [(2, Canceled), (3, Canceled)]);
    let console = console(&r);
    assert_eq!(console.len(), 2);
    assert!(console.iter().all(|(frame, _)| *frame == page.frame));
    assert!(
        console[0]
            .1
            .starts_with("A window.confirm() dialog generated by this page")
    );
    assert!(console[0].1.ends_with("feature/5140698722467840"));
    assert!(
        console[1]
            .1
            .starts_with("A window.prompt() dialog generated by this page")
    );
    assert!(console[1].1.ends_with("feature/5637107137642496"));
    r.web_contents.was_shown();
    assert_eq!(shown(&r), None, "canceled, they are gone");
    r.shutdown();
}

#[test]
fn a_tab_put_behind_keeps_its_alert_and_cancels_what_asks() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 1, Alert, "still here");
    r.web_contents.was_hidden();
    r.settle();
    assert_eq!(replies(&r), [(1, accepted(""))]);
    r.web_contents.was_shown();
    assert_eq!(shown(&r).unwrap().message, "still here");
    r.web_contents.was_hidden();
    r.settle();
    assert_eq!(replies(&r).len(), 1);
    r.web_contents.was_shown();

    open(&mut r, page.frame, 2, Confirm, "");
    r.web_contents.was_hidden();
    r.settle();
    assert_eq!(replies(&r)[1..], [(2, Canceled)]);
    r.web_contents.was_shown();
    assert_eq!(shown(&r), None);
    r.shutdown();
}

/// Where someone debugs the page, a tab behind another isn't one the user
/// doesn't look at.
#[test]
fn a_debugged_tab_shows_each_wherever_it_is() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.devtools_attach("session");
    r.web_contents.was_hidden();
    open(&mut r, page.frame, 1, Confirm, "");
    assert!(shown(&r).is_some());
    r.web_contents.was_shown();
    r.web_contents.was_hidden();
    r.settle();
    assert!(shown(&r).is_some());
    assert_eq!(replies(&r), []);
    r.shutdown();
}

/// `page`, whose dialogs a DevTools client hears of; the embedder shows them
/// too if `embedder`.
fn devtools_tab_at(url: &str, embedder: bool) -> (FakeRenderer, Committed) {
    let (mut r, page) = tab_at(url);
    r.web_contents.set_javascript_dialogs_enabled(embedder);
    r.web_contents.devtools_attach("session");
    r.web_contents.set_devtools_handles_dialogs(true);
    (r, page)
}

/// The dialog DevTools is told opened: which, where, and whether the
/// embedder shows it.
fn told_of(r: &mut FakeRenderer) -> (JavaScriptDialog, String, bool) {
    let events = r.web_contents.take_javascript_dialog_events();
    let [
        JavaScriptDialogEvent::Opened {
            dialog,
            frame,
            url,
            embedder_shows,
        },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(*frame, r.web_contents.devtools_frame_token());
    (dialog.clone(), url.clone(), *embedder_shows)
}

/// The replies DevTools is told dialogs closed with, nothing opened.
fn told_closed(r: &mut FakeRenderer) -> Vec<JavaScriptDialogReply> {
    let frame = r.web_contents.devtools_frame_token();
    r.web_contents
        .take_javascript_dialog_events()
        .into_iter()
        .map(|event| match event {
            JavaScriptDialogEvent::Closed { frame: of, reply } if of == frame => reply,
            event => panic!("{event:?}"),
        })
        .collect()
}

/// Where the embedder shows none, a DevTools client alone is asked: nothing
/// is on the tab, and the page hears its input once script goes on.
#[test]
fn devtools_answers_a_dialog_the_embedder_doesnt_show() {
    let srv = pages();
    let (mut r, page) = devtools_tab_at(&srv.url("/"), false);
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    r.web_contents
        .forward_input_event(InputEvent::mouse_move(1.0, 1.0));
    r.settle();
    let in_flight = r.web_contents.input_in_flight();
    open(&mut r, page.frame, 1, prompt("b"), "a\r\nc");
    assert_eq!(shown(&r), None);
    assert_eq!(r.web_contents.input_in_flight(), in_flight);
    r.web_contents
        .forward_input_event(InputEvent::mouse_move(2.0, 2.0));
    r.settle();
    assert_eq!(r.web_contents.input_in_flight(), in_flight + 1);
    assert_eq!(replies(&r), []);

    let (dialog, url, embedder_shows) = told_of(&mut r);
    assert_eq!(
        (dialog.kind, dialog.message.as_str()),
        (prompt("b"), "a\nc")
    );
    assert_eq!((url, embedder_shows), (srv.url("/"), false));
    assert_eq!(told_closed(&mut r), [], "told once");
    r.web_contents
        .respond_javascript_dialog(dialog.id, accepted("d"));
    r.settle();
    assert_eq!(replies(&r), [(1, accepted("d"))]);
    assert_eq!(told_closed(&mut r), [accepted("d")]);

    // The tab goes behind another: it is debugged still.
    open(&mut r, page.frame, 2, Confirm, "");
    r.web_contents.was_hidden();
    r.settle();
    assert_eq!(replies(&r).len(), 1);
    told_of(&mut r);
    // And the one before closes as another opens.
    open(&mut r, page.frame, 3, Confirm, "");
    let events = r.web_contents.take_javascript_dialog_events();
    assert!(
        matches!(
            events[..],
            [
                JavaScriptDialogEvent::Closed {
                    reply: Canceled,
                    ..
                },
                JavaScriptDialogEvent::Opened { .. }
            ]
        ),
        "{events:?}"
    );
    r.shutdown();
}

/// Where the embedder shows them too, the first answer closes both.
#[test]
fn devtools_hears_of_a_dialog_the_embedder_shows() {
    let srv = pages();
    let (mut r, page) = devtools_tab_at(&srv.url("/"), true);
    open(&mut r, page.frame, 1, Confirm, "");
    let (dialog, _, embedder_shows) = told_of(&mut r);
    assert!(embedder_shows);
    assert_eq!(shown(&r), Some(&dialog));
    answer(&mut r, accepted(""));
    assert_eq!(told_closed(&mut r), [accepted("")]);
    r.web_contents
        .respond_javascript_dialog(dialog.id, Canceled);
    assert_eq!(told_closed(&mut r), []);
    assert_eq!(replies(&r), [(1, accepted(""))]);
    r.shutdown();
}

/// With the last client that would answer goes the dialog, unless the
/// embedder shows it; without one, nothing is told.
#[test]
fn a_dialog_goes_with_the_last_that_would_answer_it() {
    let srv = pages();
    for embedder in [false, true] {
        let (mut r, page) = devtools_tab_at(&srv.url("/"), embedder);
        open(&mut r, page.frame, 1, Confirm, "");
        // Another client: nothing changes.
        r.web_contents.set_devtools_handles_dialogs(true);
        r.settle();
        assert_eq!(replies(&r), []);
        r.web_contents.set_devtools_handles_dialogs(false);
        r.settle();
        assert_eq!(r.web_contents.take_javascript_dialog_events(), []);
        if embedder {
            assert!(shown(&r).is_some());
            answer(&mut r, accepted(""));
            assert_eq!(replies(&r), [(1, accepted(""))]);
            open(&mut r, page.frame, 2, Confirm, "");
            assert!(shown(&r).is_some());
        } else {
            assert_eq!(replies(&r), [(1, Canceled)]);
            open(&mut r, page.frame, 2, Confirm, "");
            assert_eq!(replies(&r)[1..], [(2, Canceled)]);
        }
        assert_eq!(r.web_contents.take_javascript_dialog_events(), []);
        r.shutdown();
    }
}

/// So does what waited for the dialog, as after an answer.
#[test]
fn a_held_navigation_goes_on_as_devtools_goes() {
    let srv = pages();
    let (mut r, page) = devtools_tab_at(&srv.url("/"), false);
    let before = commits(&r).len();
    begin_navigation(&mut r, &page, &srv.url("/two"), false);
    open(&mut r, page.frame, 2, Confirm, "leave?");
    end_task(&mut r);
    assert!(r.wait_for(TIMEOUT, held), "ready to commit");
    assert_eq!(commits(&r).len(), before, "held");
    r.web_contents.set_devtools_handles_dialogs(false);
    r.settle();
    assert_eq!(commits(&r)[before..], [srv.url("/two")]);
    r.shutdown();
}

#[test]
fn a_dialog_goes_as_the_main_frame_navigates() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 1, Confirm, "");
    r.navigate(srv.url("/two"));
    assert_eq!(replies(&r), [(1, Canceled)], "as it starts");
    assert_eq!(shown(&r), None);
    r.shutdown();
}

#[test]
fn a_dialog_goes_as_the_user_goes_back_within_the_document() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.send(RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: page.frame,
        url: BoundedUrl::try_new(srv.url("/#a")).unwrap(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: None,
    });
    open(&mut r, page.frame, 1, Confirm, "");
    assert!(r.go_back());
    assert_eq!(replies(&r), [(1, Canceled)]);
    assert_eq!(shown(&r), None);
    r.shutdown();
}

#[test]
fn a_dialog_goes_with_its_renderer_and_with_its_tab() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 1, Confirm, "");
    r.gone();
    assert_eq!(shown(&r), None);
    r.shutdown();

    let (mut r, page) = tab_at(&srv.url("/"));
    open(&mut r, page.frame, 1, Confirm, "");
    r.web_contents.ask_to_shut_down();
    r.settle();
    assert_eq!(replies(&r), [(1, Canceled)], "script ends, to let it exit");
    r.shutdown();
}

#[test]
fn a_dialog_goes_with_its_frame() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let (child, other) = (LocalFrameToken([1; 16]), LocalFrameToken([2; 16]));
    for frame in [child, other] {
        r.send(new_child(page.frame, frame));
    }
    open(&mut r, child, 1, Alert, "the child's");
    assert!(shown(&r).is_some(), "{:?}", r.refused);
    r.send(detach(other));
    assert!(shown(&r).is_some(), "another frame went");
    r.send(detach(child));
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r), [(1, Canceled)]);
    // A document on its way out opens none.
    open(&mut r, child, 2, Alert, "");
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r)[1..], [(2, Canceled)]);
    assert_eq!(r.refused, []);
    r.shutdown();
}

#[test]
fn a_dialog_of_a_frame_the_tab_never_had_ends_its_renderer() {
    let srv = pages();
    let (mut r, _) = tab_at(&srv.url("/"));
    open(&mut r, LocalFrameToken([9; 16]), 1, Alert, "");
    assert_eq!(r.refused, [BadMessageReason::DialogOfUnknownFrame]);
    assert_eq!(shown(&r), None);
    r.shutdown();
}

#[test]
fn a_dialog_ends_fullscreen_and_keeps_the_page_out_of_it() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let request = |request_id| RendererHostMsg::RequestFullscreen {
        request_id,
        frame: page.frame,
    };
    r.send(request(1));
    assert!(r.web_contents.is_fullscreen());
    open(&mut r, page.frame, 2, Alert, "");
    assert!(!r.web_contents.is_fullscreen());
    r.send(request(3));
    assert!(!r.web_contents.is_fullscreen());
    assert!(
        r.heard
            .iter()
            .any(|m| matches!(m, RendererMsg::FullscreenRejected { request_id: 3, .. }))
    );
    answer(&mut r, accepted(""));
    r.send(request(4));
    assert!(r.web_contents.is_fullscreen());

    // As it does where the embedder shows none.
    r.web_contents.set_javascript_dialogs_enabled(false);
    open(&mut r, page.frame, 5, Alert, "");
    assert!(!r.web_contents.is_fullscreen());
    r.shutdown();
}

#[test]
fn a_dialog_closes_the_pages_dropdown() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    r.send(RendererHostMsg::ShowPopupMenu {
        id: 3,
        menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
            bounds: gfx::RectF::new(0.0, 0.0, 40.0, 20.0),
            font_size: 13.0,
            color: gfx::Color::BLACK,
            items: Vec::new(),
            selected: None,
            right_aligned: false,
        }),
    });
    open(&mut r, page.frame, 4, Alert, "");
    assert!(r.web_contents.take_popup_menu().is_none());
    assert!(r.web_contents.take_popup_menu_hidden());
    assert!(r.heard.iter().any(|msg| matches!(
        msg,
        RendererMsg::PopupMenuClosed {
            id: 3,
            result: PopupMenuResult::Canceled { by_press: false }
        }
    )));
    r.shutdown();
}

#[test]
fn the_page_hears_no_input_while_its_dialog_shows() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    open(&mut r, page.frame, 1, Alert, "");
    let move_to = |r: &mut FakeRenderer, at| {
        r.web_contents
            .forward_input_event(InputEvent::mouse_move(at, at));
        r.settle();
        r.web_contents.input_in_flight()
    };
    assert_eq!(move_to(&mut r, 1.0), 0, "nothing waits for its ack");
    answer(&mut r, accepted(""));
    assert_eq!(move_to(&mut r, 2.0), 1);
    // One that waits for the tab to be in front isn't on it yet.
    r.web_contents.was_hidden();
    open(&mut r, page.frame, 2, Alert, "");
    assert_eq!(move_to(&mut r, 3.0), 2);
    r.web_contents.was_shown();
    let left = r.web_contents.input_in_flight();
    assert_eq!(left, 3, "the pointer left the page for the dialog");
    assert_eq!(move_to(&mut r, 4.0), left);
    r.shutdown();
}

#[test]
fn a_renderer_whose_script_waits_in_a_dialog_isnt_hung() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    r.hosts.set_hang_timeouts(HangTimeouts {
        input: Duration::from_secs(1),
        commit: Duration::from_secs(1),
    });
    r.web_contents
        .forward_input_event(InputEvent::mouse_move(1.0, 1.0));
    let late = Instant::now() + Duration::from_secs(60);
    assert!(r.web_contents.check_responsiveness(&mut r.hosts, late));
    assert!(r.hosts.any_unresponsive());

    open(&mut r, page.frame, 1, Alert, "");
    assert!(!r.hosts.any_unresponsive());
    assert_eq!(r.web_contents.next_hang_deadline(&r.hosts), None);
    assert!(!r.web_contents.check_responsiveness(&mut r.hosts, late));

    let closed = Instant::now();
    answer(&mut r, accepted(""));
    let deadline = r.web_contents.next_hang_deadline(&r.hosts).expect("counts");
    assert!(deadline >= closed + Duration::from_secs(1), "from then");
    assert!(r.web_contents.check_responsiveness(&mut r.hosts, late));

    // An alert whose script went on is nothing to wait for.
    open(&mut r, page.frame, 2, Alert, "");
    r.web_contents.was_hidden();
    r.settle();
    assert!(r.web_contents.next_hang_deadline(&r.hosts).is_some());
    r.shutdown();
}

/// The page under a dialog stays, whatever it set off before.
#[test]
fn a_navigation_script_started_commits_after_its_dialog() {
    let srv = pages();
    let refused = {
        // A port no one listens at any more.
        let gone = server(&[]);
        gone.url("/")
    };
    for (url, commits_url) in [
        (srv.url("/two"), srv.url("/two")),
        ("about:blank".to_owned(), "about:blank".to_owned()),
        (refused.clone(), refused),
    ] {
        let (mut r, page) = tab_at(&srv.url("/"));
        let before = commits(&r).len();
        // The task that asked is over while a dialog is open: another
        // renderer's, say.
        begin_navigation(&mut r, &page, &url, false);
        open(&mut r, page.frame, 2, Confirm, "leave?");
        end_task(&mut r);
        assert!(r.wait_for(TIMEOUT, held), "{url}: ready to commit");
        assert_eq!(commits(&r).len(), before, "{url}: held");
        assert!(shown(&r).is_some(), "{url}");
        answer(&mut r, Canceled);
        assert_eq!(commits(&r)[before..], [commits_url], "{url}");
        r.shutdown();
    }
}

#[test]
fn a_navigation_the_user_started_commits_over_a_dialog() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let before = commits(&r).len();
    begin_navigation(&mut r, &page, &srv.url("/two"), true);
    open(&mut r, page.frame, 2, Alert, "saved");
    // `location = "/two"; alert("saved")`: the user reads it.
    assert!(r.wait_for(TIMEOUT, held));
    assert!(shown(&r).is_some(), "the task that asked isn't over");
    assert_eq!(commits(&r).len(), before);
    end_task(&mut r);
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r), [(2, Canceled)], "it would keep script from it");
    assert_eq!(commits(&r)[before..], [srv.url("/two")]);
    r.shutdown();
}

/// Whichever of the page's frames opened it, after the browser had another
/// renderer commit the next.
#[test]
fn a_dialog_goes_as_the_next_page_is_in() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let child = LocalFrameToken([1; 16]);
    r.send(new_child(page.frame, child));
    let before = commits(&r).len();
    r.navigate(srv.url("/two"));
    assert!(r.wait_for(TIMEOUT, |r| commits(r).len() > before));
    open(&mut r, child, 1, Confirm, "");
    assert!(shown(&r).is_some(), "{:?}", r.refused);
    did_commit(&mut r, page.frame, &srv.url("/two"));
    assert_eq!(shown(&r), None);
    assert_eq!(replies(&r), [(1, Canceled)]);
    r.shutdown();
}

/// Going back in a frame leaves the page in place, and its dialog; a page
/// the browser makes itself (`about:blank`) waits too.
#[test]
fn a_frames_navigation_waits_whoever_started_it() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let child = LocalFrameToken([1; 16]);
    r.send(new_child(page.frame, child));
    let in_child = Committed {
        frame: child,
        ..page.clone()
    };
    for url in [srv.url("/two"), "about:blank#a".to_owned(), srv.url("/")] {
        let before = commits(&r).len();
        begin_navigation(&mut r, &in_child, &url, true);
        end_task(&mut r);
        assert!(r.wait_for(TIMEOUT, |r| commits(r).len() > before), "{url}");
        did_commit(&mut r, child, &url);
    }
    open(&mut r, page.frame, 2, Confirm, "");
    let before = commits(&r).len();
    assert!(r.go_back());
    assert!(shown(&r).is_some());
    assert_eq!(commits(&r).len(), before, "held");
    answer(&mut r, Canceled);
    assert_eq!(commits(&r)[before..], ["about:blank#a"]);
    r.shutdown();
}

/// The user goes to `about:memory` and closes the page's dialog before the
/// processes have answered: what waited for the dialog goes on, but there is no
/// page to commit yet.
#[test]
fn about_memory_waits_for_what_it_is_made_of_past_a_dialog() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    let child = LocalFrameToken([1; 16]);
    r.send(new_child(page.frame, child));
    let in_child = Committed {
        frame: child,
        ..page.clone()
    };
    // Something has to wait for the dialog.
    begin_navigation(&mut r, &in_child, &srv.url("/two"), false);
    open(&mut r, page.frame, 2, Confirm, "");
    end_task(&mut r);
    assert!(r.wait_for(TIMEOUT, held));
    r.navigate("about:memory");
    if shown(&r).is_some() {
        answer(&mut r, Canceled);
    }
    let of_memory = |r: &FakeRenderer| {
        r.heard.iter().find_map(|msg| match msg {
            RendererMsg::CommitNavigation { url, body, .. } if url.as_str() == "about:memory" => {
                Some(String::from_utf8_lossy(body).into_owned())
            }
            _ => None,
        })
    };
    assert!(r.wait_for(TIMEOUT, |r| of_memory(r).is_some()));
    let body = of_memory(&r).unwrap();
    assert!(body.contains("processes, "), "{body}");
    r.shutdown();
}

/// An alert whose script went on keeps nothing waiting.
#[test]
fn a_navigation_doesnt_wait_for_an_alert_script_isnt_in() {
    let srv = pages();
    let (mut r, page) = tab_at(&srv.url("/"));
    r.web_contents.was_hidden();
    let before = commits(&r).len();
    begin_navigation(&mut r, &page, &srv.url("/two"), false);
    open(&mut r, page.frame, 2, Alert, "");
    end_task(&mut r);
    assert!(r.wait_for(TIMEOUT, |r| commits(r).len() > before));
    r.shutdown();
}

/// A navigation is ready to commit, and waits.
fn held(r: &FakeRenderer) -> bool {
    !r.web_contents.frame_tree().held_navigations().is_empty()
}

fn detach(frame: LocalFrameToken) -> RendererHostMsg {
    RendererHostMsg::DidDetachFrame {
        frame: FrameToken::Local(frame),
    }
}

/// The value of `expression`, which opens a dialog, once `answers` has had
/// each it opens.
fn eval_with_dialogs(
    tab: &mut OopifTab,
    expression: &str,
    mut answers: impl FnMut(&JavaScriptDialog) -> JavaScriptDialogReply,
) -> serde_json::Value {
    tab.eval_main_meanwhile(expression, |tab| {
        if let Some(dialog) = tab.contents.javascript_dialog() {
            let (id, reply) = (dialog.id, answers(dialog));
            tab.contents.respond_javascript_dialog(id, reply);
        }
    })
}

/// Script gets what the user answers, and the whole of its task goes on.
#[test]
fn a_page_asks_and_goes_on_with_the_answer() {
    let srv = pages();
    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_javascript_dialogs_enabled(true);
    tab.navigate(srv.url("/"));
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(srv.url("/").as_str()));
    let mut seen = Vec::new();
    let value = eval_with_dialogs(
        &mut tab,
        "alert('a'); [confirm('b'), confirm('c'), prompt('d', 'e'), prompt('f')].join()",
        |dialog| {
            seen.push((dialog.message.clone(), dialog.kind.clone()));
            match dialog.message.as_str() {
                "b" => accepted(""),
                "d" => accepted("typed"),
                _ => Canceled,
            }
        },
    );
    assert_eq!(value, "true,false,typed,");
    assert_eq!(
        seen,
        [
            ("a".to_owned(), Alert),
            ("b".to_owned(), Confirm),
            ("c".to_owned(), Confirm),
            ("d".to_owned(), prompt("e")),
            ("f".to_owned(), prompt("")),
        ]
    );
    tab.shutdown();
}

/// A frame asks as itself: the title is to tell the page from one embedded
/// in it.
#[test]
fn a_dialog_says_whose_it_is() {
    let srv = pages();
    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_javascript_dialogs_enabled(true);
    tab.navigate(srv.url_for_host("a.test", "/"));
    let top = srv.url_for_host("a.test", "/");
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(top.as_str()));

    let ask = "<script>parent.postMessage(String(confirm('?')), '*')</script>";
    let mut asked = Vec::new();
    for frame in [
        format!("f.src = '{}'", srv.url_for_host("b.test", "/asks")),
        format!("f.src = '{}'", srv.url_for_host("a.test", "/asks")),
        format!("f.src = `data:text/html,{ask}`"),
    ] {
        asked.clear();
        let answered = tab.eval_main_meanwhile(
            &format!(
                "new Promise(answered => {{ \
                   onmessage = e => answered(e.data); \
                   const f = document.createElement('iframe'); \
                   {frame}; document.body.append(f); }})"
            ),
            |tab| {
                if let Some(dialog) = tab.contents.javascript_dialog() {
                    asked.push((dialog.origin.is_tuple(), dialog.same_origin_as_main_frame));
                    let id = dialog.id;
                    tab.contents.respond_javascript_dialog(id, accepted(""));
                }
            },
        );
        assert_eq!(answered, "true");
        let whose = match frame {
            f if f.contains("b.test") => (true, false),
            f if f.contains("a.test") => (true, true),
            _ => (false, false),
        };
        assert_eq!(asked, [whose]);
    }
    tab.shutdown();
}

/// The page around another site's frame goes on under the frame's dialog,
/// which goes with the frame, whoever takes it away.
#[test]
fn the_page_goes_on_under_another_sites_dialog() {
    let srv = pages();
    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_javascript_dialogs_enabled(true);
    let top = srv.url_for_host("a.test", "/");
    tab.navigate(top.clone());
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(top.as_str()));
    let asks = srv.url_for_host("b.test", "/asks");
    let embed = format!(
        "f = document.createElement('iframe'); f.src = '{asks}'; document.body.append(f); 0"
    );
    tab.eval_main(&embed);
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
    assert_eq!(tab.eval_main("1 + 41"), 42);
    tab.eval_main("f.remove(); 0");
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_none());

    // Its renderer ends, with the dialog open.
    tab.eval_main(&embed);
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
    let tree = tab.contents.frame_tree();
    let child = tree.children(tree.root())[0];
    let renderer = tree.renderer_id(child).unwrap();
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        renderer,
        browser::BadMessageReason::ProcessLockMismatch,
    );
    assert_eq!(tab.contents.javascript_dialog(), None);
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.eval_main("f.remove(); 1 + 41"), 42);

    // Another page for the frame waits, as one in the page's renderer does.
    tab.eval_main(&embed);
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
    let next = srv.url_for_host("b.test", "/");
    tab.eval_main(&format!("f.src = '{next}'; 0"));
    tab.wait_for(|tab| !tab.contents.frame_tree().held_navigations().is_empty());
    let id = tab.contents.javascript_dialog().expect("stays").id;
    tab.contents.respond_javascript_dialog(id, accepted(""));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let child = tree.children(tree.root())[0];
        tree.url(child) == Some(next.as_str())
    });
    tab.shutdown();
}

/// The next page, of the same renderer, was on its way as the dialog opened:
/// script that waits for the user doesn't keep the renderer from it.
#[test]
fn the_page_the_user_asked_for_comes_in_over_a_dialog() {
    let srv = pages();
    let gate = Gate::new();
    let slow = Route::ok("text/html", "<p>slow</p>");
    srv.serve("/slow", slow.held(&gate));
    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_javascript_dialogs_enabled(true);
    tab.navigate(srv.url("/"));
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(srv.url("/").as_str()));
    tab.navigate(srv.url("/slow"));
    tab.eval_main("setTimeout(() => confirm('stay?')); 0");
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
    gate.open();
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(srv.url("/slow").as_str()));
    assert_eq!(tab.contents.javascript_dialog(), None);
    tab.shutdown();
}

/// A page that never stops asking goes as its tab is closed.
#[test]
fn a_page_that_never_stops_asking_ends_with_its_tab() {
    let srv = pages();
    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_javascript_dialogs_enabled(true);
    tab.navigate(srv.url("/"));
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(srv.url("/").as_str()));
    tab.eval_main("setTimeout(() => { for (;;) alert('again') }); 0");
    for _ in 0..3 {
        tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
        let id = tab.contents.javascript_dialog().unwrap().id;
        tab.contents.respond_javascript_dialog(id, accepted(""));
    }
    tab.wait_for(|tab| tab.contents.javascript_dialog().is_some());
    tab.shutdown();
}
