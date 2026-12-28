//! URLs that other programs open (`mailto:`, `slack:`), as a page navigates
//! to one: what is handed over to the system, what the user is asked first,
//! and what the page's console says.
//!
//! With a renderer the test speaks for, and a system of the test's own: no
//! program is ever started.

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};

use browser::{
    ExternalProtocolDelegate, ExternalProtocolDialog, ExternalProtocolHandler,
    ExternalProtocolPermission, ExternalProtocolReply, HostMappingRules, NetworkContextParams,
    Profile, StoragePartition,
};
use net::test_server::{Route, TestServer};
use protocol::input::{InputEvent, KeyboardEvent, MouseButton};
use protocol::renderer::{
    BeginNavigationKind, ConsoleMessageLevel, PopupMenuResult, RendererHostMsg, RendererMsg,
};
use protocol::sandbox::SandboxFlags;
use protocol::{BoundedUrl, FrameToken, LocalFrameToken};

use crate::fake_renderer::{Committed, FakeRenderer};
use crate::navigation::{TIMEOUT, in_memory, server};

/// What programs there are, and what became of them.
#[derive(Clone, Default)]
struct System(Arc<(Mutex<Calls>, Condvar)>);

#[derive(Default)]
struct Calls {
    /// The URLs it hasn't said yet which program opens.
    held: HashSet<&'static str>,
    looked_up: Vec<String>,
    opened: Vec<String>,
}

impl System {
    fn looked_up(&self) -> Vec<String> {
        self.0.0.lock().unwrap().looked_up.clone()
    }

    /// The URLs opened.
    fn opened(&self) -> Vec<String> {
        self.0.0.lock().unwrap().opened.clone()
    }

    /// The URLs opened, once there are `count`: the tab, told on one thread
    /// which program it is, has it start on another.
    fn wait_till_opened(&self, r: &mut FakeRenderer, count: usize) -> Vec<String> {
        let launched = |r: &FakeRenderer| {
            let is_launch = |(_, _, text): &&(_, _, &str)| text.starts_with("Launched");
            console(r).iter().filter(is_launch).count()
        };
        assert!(
            r.wait_for(TIMEOUT, |r| launched(r) >= count),
            "{:?}",
            console(r)
        );
        let (calls, changed) = &*self.0;
        let calls = calls.lock().unwrap();
        let (calls, _) = changed
            .wait_timeout_while(calls, TIMEOUT, |calls| calls.opened.len() < count)
            .unwrap();
        calls.opened.clone()
    }

    /// It takes its time to say which program opens `url`, till
    /// [`Self::release`].
    fn hold(&self, url: &'static str) {
        self.0.0.lock().unwrap().held.insert(url);
    }

    fn release(&self, url: &'static str) {
        self.0.0.lock().unwrap().held.remove(url);
        self.0.1.notify_all();
    }
}

/// Slack, Mail and Zoom are there; no other program is.
impl ExternalProtocolDelegate for System {
    fn application_name(&self, url: &str) -> Option<String> {
        let (calls, changed) = &*self.0;
        let mut calls = calls.lock().unwrap();
        calls.looked_up.push(url.to_owned());
        drop(
            changed
                .wait_while(calls, |calls| calls.held.contains(url))
                .unwrap(),
        );
        match url.split_once(':')?.0 {
            "slack" => Some("Slack".to_owned()),
            "mailto" => Some("Mail".to_owned()),
            "zoom" => Some("Zoom".to_owned()),
            _ => None,
        }
    }

    fn open(&self, url: &str) {
        self.0.0.lock().unwrap().opened.push(url.to_owned());
        self.0.1.notify_all();
    }
}

fn pages() -> TestServer {
    let csp = |policy| {
        Route::ok("text/html", "<p>policy</p>").with_header("Content-Security-Policy", policy)
    };
    server(&[
        ("/", Route::ok("text/html", "<p>one</p>")),
        ("/two", Route::ok("text/html", "<p>two</p>")),
        ("/no-frames", csp("frame-src 'self'")),
        ("/no-forms", csp("form-action 'self'")),
    ])
}

/// A tab with `url` committed, on a machine with [`System`]'s programs.
fn tab_at(url: &str) -> (FakeRenderer, Committed, System) {
    tab_of(in_memory(), url)
}

/// [`tab_at`], for `srv`'s page at `path` as `host`'s, whatever that is.
fn tab_at_host(srv: &TestServer, host: &str, path: &str) -> (FakeRenderer, Committed, System) {
    let params = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP * 127.0.0.1").unwrap(),
        ..Default::default()
    };
    let partition = StoragePartition::new(&Profile::in_memory(), params).unwrap();
    tab_of(partition, &at_host(srv, host, path))
}

fn at_host(srv: &TestServer, host: &str, path: &str) -> String {
    srv.url(path).replacen("127.0.0.1", host, 1)
}

fn tab_of(partition: StoragePartition, url: &str) -> (FakeRenderer, Committed, System) {
    let mut r = FakeRenderer::new(partition);
    let system = System::default();
    r.web_contents
        .set_external_protocol_handler(ExternalProtocolHandler::new(Box::new(system.clone())));
    let page = r.commit(url, TIMEOUT).expect("commits");
    (r, page, system)
}

/// How a navigation is asked for.
#[derive(Clone, Copy, Default)]
struct How {
    gesture: bool,
    form: bool,
}

/// Script of `initiator` navigates `frame` to `url`; the renderer hears at
/// once that no page comes of it.
fn navigate(
    r: &mut FakeRenderer,
    initiator: LocalFrameToken,
    frame: LocalFrameToken,
    url: &str,
    how: How,
) {
    let dropped = |r: &FakeRenderer| {
        let is_dropped = |msg: &&RendererMsg| matches!(msg, RendererMsg::NavigationDropped { .. });
        r.heard.iter().filter(is_dropped).count()
    };
    let before = dropped(r);
    r.send(begin(initiator, frame, url, how));
    assert_eq!(dropped(r), before + 1, "{url}: {:?}", r.refused);
}

/// Script of `initiator` navigates `frame` to `url`.
fn begin(
    initiator: LocalFrameToken,
    frame: LocalFrameToken,
    url: &str,
    how: How,
) -> RendererHostMsg {
    RendererHostMsg::BeginNavigation {
        frame: FrameToken::Local(frame),
        initiator,
        id: 1,
        kind: BeginNavigationKind::To {
            url: BoundedUrl::try_new(url).unwrap(),
            replace: false,
            post_data: None,
            form_submission: how.form,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: how.gesture,
        referrer_policy: protocol::network::ReferrerPolicy::Default,
    }
}

/// A page of another tab navigates `page` to `url`: one of the same site, as
/// is all the browser is told of it here.
fn go_from_elsewhere(r: &mut FakeRenderer, page: &Committed, url: &str) {
    let elsewhere = LocalFrameToken([0xAB; 16]);
    r.send(begin(elsewhere, page.frame, url, How::default()));
    let [parked] = <[_; 1]>::try_from(r.web_contents.take_initiated_elsewhere()).expect("parked");
    let state = r.web_contents.initiator_state(page.frame);
    assert!(state.is_some());
    r.web_contents
        .begin_initiated_elsewhere(&mut r.hosts, parked, state);
    r.settle();
}

/// `page`'s script goes to `url`.
fn go(r: &mut FakeRenderer, page: &Committed, url: &str) {
    navigate(r, page.frame, page.frame, url, How::default());
}

/// `page` has an iframe sandboxed by `sandbox`, of `url` unless it is still
/// at its first `about:blank`.
fn iframe(
    r: &mut FakeRenderer,
    page: &Committed,
    sandbox: SandboxFlags,
    url: Option<&str>,
) -> LocalFrameToken {
    let frame = LocalFrameToken([7; 16]);
    r.send(RendererHostMsg::DidCreateChildFrame {
        parent: page.frame,
        frame,
        name: protocol::BoundedFrameName::new(),
        created_by_script: true,
        sandbox,
        container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
    });
    let Some(url) = url else {
        return frame;
    };
    let from = r.heard.len();
    r.send(RendererHostMsg::BeginNavigation {
        frame: FrameToken::Local(frame),
        initiator: page.frame,
        id: 9,
        kind: BeginNavigationKind::To {
            url: BoundedUrl::try_new(url).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: false,
        referrer_policy: protocol::network::ReferrerPolicy::Default,
    });
    r.send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9] });
    let mut committed = None;
    assert!(r.wait_for(TIMEOUT, |r| {
        committed = r.heard[from..].iter().find_map(|msg| match msg {
            RendererMsg::CommitNavigation {
                frame,
                navigation_id,
                url,
                ..
            } => Some((*frame, *navigation_id, url.clone())),
            _ => None,
        });
        committed.is_some()
    }));
    let (frame, navigation_id, url) = committed.unwrap();
    r.send(RendererHostMsg::DidCommitNavigation {
        frame,
        navigation_id,
        url: BoundedUrl::try_new(url.as_str()).unwrap(),
    });
    frame
}

use ConsoleMessageLevel::{Error, Info};

/// What the browser put in the page's consoles.
fn console(r: &FakeRenderer) -> Vec<(LocalFrameToken, ConsoleMessageLevel, &str)> {
    r.heard
        .iter()
        .filter_map(|msg| match msg {
            RendererMsg::AddMessageToConsole {
                frame, level, text, ..
            } => Some((*frame, *level, text.as_str())),
            _ => None,
        })
        .collect()
}

/// What the user is asked, the embedder told of each change.
fn asked(r: &FakeRenderer) -> Option<&ExternalProtocolDialog> {
    let dialog = r.external_protocol_dialog.as_ref();
    assert_eq!(dialog, r.web_contents.external_protocol_dialog());
    dialog
}

/// Waits till the user is asked.
fn wait_till_asked(r: &mut FakeRenderer) -> ExternalProtocolDialog {
    r.wait_for(TIMEOUT, |r| asked(r).is_some());
    asked(r)
        .unwrap_or_else(|| panic!("{:?}", console(r)))
        .clone()
}

/// Waits till the tab heard `count` times which program opens a URL.
fn wait_till_looked_up(r: &mut FakeRenderer, count: usize) {
    assert!(r.wait_for(TIMEOUT, |r| r.external_protocols_looked_up >= count));
    assert_eq!(r.external_protocols_looked_up, count);
}

/// Waits till the consoles have `count` messages.
fn wait_for_console(r: &mut FakeRenderer, count: usize) {
    let has = r.wait_for(TIMEOUT, |r| console(r).len() >= count);
    assert!(has, "{:?}", console(r));
}

fn answer(r: &mut FakeRenderer, id: u64, reply: ExternalProtocolReply) {
    r.web_contents
        .respond_external_protocol_dialog(&r.hosts, id, reply);
    r.settle();
}

const OPEN: ExternalProtocolReply = ExternalProtocolReply::Open { always: false };
const ALWAYS: ExternalProtocolReply = ExternalProtocolReply::Open { always: true };
const CANCEL: ExternalProtocolReply = ExternalProtocolReply::Cancel;

/// The user presses a button of the mouse in the page.
fn press(r: &mut FakeRenderer) {
    input(
        r,
        InputEvent::MouseDown {
            x: 1.0,
            y: 1.0,
            button: MouseButton::Left,
            buttons: 1,
            modifiers: Default::default(),
            click_count: 1,
        },
    );
}

fn input(r: &mut FakeRenderer, event: InputEvent) {
    r.web_contents.forward_input_event(event);
    r.settle();
}

fn origin(url: &str) -> url::Origin {
    url::Url::parse(url).unwrap().origin()
}

const LAUNCHED: &str = "Launched external handler for 'slack:'.";
const MAILED: &str = "Launched external handler for 'mailto:'.";
const NEEDS_GESTURE: &str = "Not allowed to launch 'slack:' because a user gesture is required.";

#[test]
fn a_program_opens_a_url_once_the_user_says_so() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    let before = r.web_contents.latest_navigation_id();
    go(&mut r, &page, "slack://open?to=a b|c&code=secret");
    let dialog = wait_till_asked(&mut r);
    assert_eq!(dialog.application, "Slack");
    assert_eq!(dialog.origin, Some(origin(&srv.url("/"))));
    assert_eq!(system.opened(), [""; 0], "nothing yet");
    assert_eq!(console(&r), []);

    // An answer to another question is none to this one.
    answer(&mut r, dialog.id + 1, OPEN);
    assert_eq!(asked(&r), Some(&dialog));
    answer(&mut r, dialog.id, OPEN);
    assert_eq!(asked(&r), None);
    assert_eq!(
        system.wait_till_opened(&mut r, 1),
        ["slack://open?to=a%20b%7Cc&code=secret"]
    );
    assert_eq!(console(&r), [(page.frame, Info, LAUNCHED)]);
    // Nor is one that comes twice.
    answer(&mut r, dialog.id, OPEN);
    assert_eq!(console(&r).len(), 1);

    // The page stays, and nothing was loaded.
    assert_eq!(r.web_contents.latest_navigation_id(), before);
    assert_eq!(
        r.web_contents.last_committed_url(),
        Some(srv.url("/").as_str())
    );
    r.shutdown();
}

#[test]
fn no_program_opens_what_the_user_says_no_to() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    answer(&mut r, dialog.id, CANCEL);
    assert_eq!(asked(&r), None);
    assert_eq!(console(&r), []);
    // Asked again, once the user goes on in the page.
    press(&mut r);
    go(&mut r, &page, "slack:b");
    let another = wait_till_asked(&mut r);
    assert_ne!(another.id, dialog.id);
    answer(&mut r, another.id, OPEN);
    assert_eq!(system.wait_till_opened(&mut r, 1), ["slack:b"]);
    r.shutdown();
}

#[test]
fn a_letter_is_started_without_asking() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    go(&mut r, &page, "MAILTO:a@b.example?subject=x y");
    assert_eq!(
        system.wait_till_opened(&mut r, 1),
        ["mailto:a@b.example?subject=x%20y"]
    );
    wait_for_console(&mut r, 1);
    assert_eq!(console(&r), [(page.frame, Info, MAILED)]);
    assert_eq!(asked(&r), None);
    r.shutdown();
}

#[test]
fn the_console_says_that_no_program_opens_it() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    let text = "Failed to launch 'nobodys:' because the scheme does not have a registered handler.";
    go(&mut r, &page, "nobodys:secret");
    wait_for_console(&mut r, 1);
    assert_eq!(console(&r), [(page.frame, Error, text)]);
    assert_eq!(asked(&r), None);
    assert_eq!(system.opened(), [""; 0]);

    // As where the embedder hands none over.
    r.web_contents
        .set_external_protocol_handler(ExternalProtocolHandler::default());
    go(&mut r, &page, "nobodys:secret");
    wait_for_console(&mut r, 2);
    assert_eq!(console(&r)[1], (page.frame, Error, text));
    r.shutdown();
}

#[test]
fn some_schemes_dont_even_reach_the_system() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    for (url, scheme) in [
        ("vbscript:1", "vbscript"),
        ("view-source:https://a.example/", "view-source"),
        ("c:/windows/notepad.exe", "c"),
        ("local+app:a", "local+app"),
        ("java\nscript:1", "javascript"),
    ] {
        let before = console(&r).len();
        go(&mut r, &page, url);
        let text = format!("Not allowed to launch '{scheme}:'.");
        assert_eq!(
            console(&r)[before..],
            [(page.frame, Error, text.as_str())],
            "{url}"
        );
    }
    // The browser's own, however they are written.
    let before = console(&r).len();
    go(&mut r, &page, "\u{1}https://a.example/");
    assert_eq!(console(&r).len(), before);
    assert_eq!(system.looked_up(), [""; 0]);
    // None of them counts as one launched.
    go(&mut r, &page, "slack:a");
    wait_till_asked(&mut r);
    r.shutdown();
}

#[test]
fn a_page_cant_launch_one_after_another() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    let key = |down| {
        InputEvent::Key(KeyboardEvent {
            down,
            key: "a".into(),
            code: "KeyA".into(),
            key_code: 65,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers: Default::default(),
            clipboard_token: None,
            mac_shortcuts: Default::default(),
        })
    };
    // One that no program opens counts as well.
    go(&mut r, &page, "nobodys:a");
    wait_for_console(&mut r, 1);
    let mut said = 1;
    let mut refused = |r: &mut FakeRenderer| {
        go(r, &page, "slack:a");
        said += 1;
        assert_eq!(console(r).len(), said);
        assert_eq!(
            *console(r).last().unwrap(),
            (page.frame, Error, NEEDS_GESTURE)
        );
    };
    refused(&mut r);
    // Nothing of these is a thing the user does to the page.
    input(&mut r, InputEvent::mouse_move(5.0, 5.0));
    input(&mut r, key(false));
    input(
        &mut r,
        InputEvent::MouseUp {
            x: 1.0,
            y: 1.0,
            button: MouseButton::Left,
            buttons: 0,
            modifiers: Default::default(),
            click_count: 1,
        },
    );
    refused(&mut r);
    // Nor what the renderer says of them.
    navigate(
        &mut r,
        page.frame,
        page.frame,
        "slack:a",
        How {
            gesture: true,
            form: false,
        },
    );
    assert_eq!(console(&r).last().unwrap().2, NEEDS_GESTURE);

    press(&mut r);
    go(&mut r, &page, "mailto:a");
    assert_eq!(system.wait_till_opened(&mut r, 1), ["mailto:a"]);
    input(&mut r, key(true));
    go(&mut r, &page, "mailto:b");
    assert_eq!(system.wait_till_opened(&mut r, 2), ["mailto:a", "mailto:b"]);
    r.shutdown();
}

#[test]
fn one_question_at_a_time() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    // The press isn't the page's.
    let left = r.web_contents.input_in_flight();
    press(&mut r);
    assert_eq!(r.web_contents.input_in_flight(), left);
    go(&mut r, &page, "slack:b");
    go(&mut r, &page, "mailto:b");
    let refused = |scheme| format!("Not allowed to launch '{scheme}:'.");
    assert_eq!(
        console(&r),
        [
            (page.frame, Error, refused("slack").as_str()),
            (page.frame, Error, refused("mailto").as_str()),
        ]
    );
    assert_eq!(asked(&r), Some(&dialog));
    assert_eq!(system.looked_up(), ["slack:a"]);
    // What it was refused for is no permit used.
    answer(&mut r, dialog.id, CANCEL);
    go(&mut r, &page, "slack:c");
    assert_eq!(console(&r).last().unwrap().2, NEEDS_GESTURE);
    press(&mut r);
    assert_eq!(r.web_contents.input_in_flight(), left + 1);
    go(&mut r, &page, "slack:c");
    wait_till_asked(&mut r);
    r.shutdown();
}

fn permission(url: &str, scheme: &str) -> ExternalProtocolPermission {
    ExternalProtocolPermission {
        origin: origin(url),
        scheme: scheme.to_owned(),
    }
}

/// `page`'s script has Slack open `url`, which nobody is asked about, once
/// the user did something. `count`: the URLs opened by then.
fn go_unasked(r: &mut FakeRenderer, page: &Committed, system: &System, url: &str, count: usize) {
    press(r);
    go(r, page, url);
    let opened = system.wait_till_opened(r, count);
    assert_eq!(opened.last().map(String::as_str), Some(url));
    assert_eq!(asked(r), None);
}

#[test]
fn a_site_that_always_may_isnt_asked_about() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    assert_eq!(r.web_contents.external_protocol_permissions(), []);
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    assert!(dialog.can_be_remembered);
    answer(&mut r, dialog.id, ALWAYS);
    let slack = permission(&srv.url("/"), "slack");
    assert_eq!(
        r.external_protocol_permissions,
        std::slice::from_ref(&slack)
    );
    go_unasked(&mut r, &page, &system, "slack:b", 2);
    assert_eq!(console(&r), [(page.frame, Info, LAUNCHED); 2]);
    // It still takes the user's doing something.
    go(&mut r, &page, "slack:c");
    assert_eq!(console(&r).last().unwrap().2, NEEDS_GESTURE);

    // Another program is another question.
    press(&mut r);
    go(&mut r, &page, "zoom:a");
    let dialog = wait_till_asked(&mut r);
    assert_eq!(dialog.application, "Zoom");
    answer(&mut r, dialog.id, CANCEL);
    // Of another page of the site, it isn't.
    let page = r.commit(&srv.url("/two"), TIMEOUT).expect("commits");
    go_unasked(&mut r, &page, &system, "slack:d", 3);

    // Taken back, it is asked again.
    assert!(
        r.web_contents
            .content_settings()
            .set_external_protocol_allowed(&slack, false)
    );
    assert_eq!(r.web_contents.external_protocol_permissions(), []);
    press(&mut r);
    go(&mut r, &page, "slack:e");
    wait_till_asked(&mut r);
    r.shutdown();
}

#[test]
fn only_an_always_is_remembered() {
    let srv = pages();
    let (mut r, page, _system) = tab_at(&srv.url("/"));
    for reply in [OPEN, CANCEL] {
        press(&mut r);
        go(&mut r, &page, "slack:a");
        let dialog = wait_till_asked(&mut r);
        answer(&mut r, dialog.id, reply);
        assert_eq!(r.web_contents.external_protocol_permissions(), []);
    }
    press(&mut r);
    go(&mut r, &page, "slack:a");
    wait_till_asked(&mut r);
    r.shutdown();
}

/// Not of a site that anybody on the way may speak for; nor of a sandboxed
/// frame, which is asked about even where its site isn't.
#[test]
fn some_pages_are_asked_about_each_time() {
    let srv = pages();
    let (mut r, page, _system) = tab_at_host(&srv, "team.example", "/");
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    assert_eq!(
        dialog.origin,
        Some(origin(&at_host(&srv, "team.example", "/")))
    );
    assert!(!dialog.can_be_remembered);
    // An embedder that says so all the same.
    answer(&mut r, dialog.id, ALWAYS);
    press(&mut r);
    go(&mut r, &page, "slack:b");
    wait_till_asked(&mut r);
    r.shutdown();

    let (mut r, page, _system) = tab_at(&srv.url("/"));
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    answer(&mut r, dialog.id, ALWAYS);
    let two = srv.url("/two");
    let frame = iframe(&mut r, &page, SandboxFlags::ORIGIN, Some(&two));
    press(&mut r);
    navigate(&mut r, frame, frame, "slack:b", How::default());
    let dialog = wait_till_asked(&mut r);
    assert_eq!(dialog.origin, Some(origin(&two)));
    assert!(!dialog.can_be_remembered);
    r.shutdown();
}

/// The sites whose permissions a page has to do with: its frames', and one
/// that isn't in it but had a program open a URL on it.
#[test]
fn a_page_has_the_permissions_of_the_sites_in_it() {
    let srv = pages();
    let [top, framed, elsewhere, nowhere] = ["top", "framed", "elsewhere", "nowhere"].map(|name| {
        let host = format!("{name}.site.localhost");
        at_host(&srv, &host, "/")
    });
    let (mut r, page, system) = tab_at_host(&srv, "elsewhere.site.localhost", "/");
    let settings = r.web_contents.content_settings().clone();
    for url in [&top, &framed, &elsewhere, &nowhere] {
        assert!(settings.set_external_protocol_allowed(&permission(url, "slack"), true));
    }
    let from_elsewhere = r.web_contents.initiator_state(page.frame);
    let page = r.commit(&top, TIMEOUT).expect("commits");
    let of =
        |urls: &[&String]| -> Vec<_> { urls.iter().map(|url| permission(url, "slack")).collect() };
    assert_eq!(r.web_contents.external_protocol_permissions(), of(&[&top]));
    let frame = iframe(&mut r, &page, SandboxFlags::NONE, Some(&framed));
    let in_page = of(&[&framed, &top]);
    assert_eq!(r.web_contents.external_protocol_permissions(), in_page);

    // The embedder hears of it, though nobody is asked.
    let asks = begin(
        LocalFrameToken([0xAB; 16]),
        page.frame,
        "slack:a",
        How::default(),
    );
    r.send(asks);
    let [parked] = <[_; 1]>::try_from(r.web_contents.take_initiated_elsewhere()).expect("parked");
    r.web_contents
        .begin_initiated_elsewhere(&mut r.hosts, parked, from_elsewhere);
    assert_eq!(system.wait_till_opened(&mut r, 1), ["slack:a"]);
    let with_elsewhere = of(&[&elsewhere, &framed, &top]);
    assert!(r.wait_for(TIMEOUT, |r| r.external_protocol_permissions
        == with_elsewhere));

    // Another page has nothing to do with either.
    r.send(RendererHostMsg::DidDetachFrame {
        frame: FrameToken::Local(frame),
    });
    let page = r.commit(&top, TIMEOUT).expect("commits");
    assert_eq!(r.web_contents.external_protocol_permissions(), of(&[&top]));
    // Nor has a page that has gone, though it had a program open one.
    go_unasked(&mut r, &page, &system, "slack:b", 2);
    assert_eq!(r.web_contents.external_protocol_permissions(), of(&[&top]));
    r.gone();
    assert_eq!(r.web_contents.external_protocol_permissions(), []);
    r.shutdown();
}

/// The system may take its time; what it says of a request that another took
/// the place of is nothing.
#[test]
fn a_later_request_takes_the_place_of_one_looked_up() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    system.hold("nobodys:a");
    system.hold("slack:b");
    go(&mut r, &page, "nobodys:a");
    press(&mut r);
    go(&mut r, &page, "slack:b");
    system.release("nobodys:a");
    wait_till_looked_up(&mut r, 1);
    assert_eq!(console(&r), []);
    system.release("slack:b");
    let dialog = wait_till_asked(&mut r);
    answer(&mut r, dialog.id, OPEN);
    assert_eq!(asked(&r), None);
    assert_eq!(system.wait_till_opened(&mut r, 1), ["slack:b"]);
    r.shutdown();
}

#[test]
fn a_sandboxed_frame_needs_leave_to() {
    const CUSTOM: SandboxFlags = SandboxFlags::TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS;
    const BY_USER: SandboxFlags = SandboxFlags::TOP_NAVIGATION_BY_USER_ACTIVATION;
    let srv = pages();
    let cases = [
        (SandboxFlags::NONE, false, true),
        (CUSTOM | BY_USER, false, false),
        (CUSTOM | BY_USER, true, false),
        (CUSTOM, false, false),
        (CUSTOM, true, true),
        (BY_USER, false, true),
        (SandboxFlags::ALL, true, false),
    ];
    // Whoever asks: itself, or its parent, which sets its `src`.
    let by_whom = |case| [(case, false), (case, true)];
    for ((sandbox, gesture, may), by_parent) in cases.into_iter().flat_map(by_whom) {
        let (mut r, page, system) = tab_at(&srv.url("/"));
        let frame = iframe(&mut r, &page, sandbox, None);
        let how = How {
            gesture,
            form: false,
        };
        let initiator = if by_parent { page.frame } else { frame };
        navigate(&mut r, initiator, frame, "slack:a", how);
        if may {
            wait_till_asked(&mut r);
            assert_eq!(console(&r), []);
        } else {
            let [(at, Error, text)] = console(&r)[..] else {
                panic!("{:?}", console(&r));
            };
            assert_eq!(at, page.frame, "the page's console");
            assert!(
                text.starts_with("Navigation to external protocol blocked by sandbox, because"),
                "{text}"
            );
            assert_eq!(system.looked_up(), [""; 0]);
            // Which doesn't keep the page itself from it.
            go(&mut r, &page, "slack:a");
            wait_till_asked(&mut r);
        }
        r.shutdown();
    }
}

#[test]
fn a_pages_policies_are_asked_first() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/no-frames"));
    let frame = iframe(&mut r, &page, SandboxFlags::NONE, None);
    navigate(&mut r, page.frame, frame, "slack:a", How::default());
    assert_eq!(system.looked_up(), [""; 0]);
    // It is of frames alone.
    go(&mut r, &page, "slack:b");
    wait_till_asked(&mut r);
    r.shutdown();

    let (mut r, page, system) = tab_at(&srv.url("/no-forms"));
    let form = How {
        gesture: false,
        form: true,
    };
    navigate(&mut r, page.frame, page.frame, "mailto:a", form);
    assert_eq!(system.looked_up(), [""; 0]);
    go(&mut r, &page, "mailto:b");
    assert_eq!(system.wait_till_opened(&mut r, 1), ["mailto:b"]);
    r.shutdown();
}

#[test]
fn the_question_names_the_site_that_asks() {
    let srv = pages();
    let site = Some(origin(&srv.url("/")));
    // One with an origin of its own is named by where it was loaded from.
    for (sandbox, url, names) in [
        (SandboxFlags::NONE, Some("/two"), site.clone()),
        (SandboxFlags::ORIGIN, Some("/two"), site),
        (SandboxFlags::ORIGIN, None, None),
    ] {
        let (mut r, page, _system) = tab_at(&srv.url("/"));
        let url = url.map(|url| srv.url(url));
        let frame = iframe(&mut r, &page, sandbox, url.as_deref());
        navigate(&mut r, frame, frame, "slack:a", How::default());
        assert_eq!(wait_till_asked(&mut r).origin, names, "{url:?}");
        r.shutdown();
    }
    let (mut r, page, _system) = tab_at("about:blank");
    go(&mut r, &page, "slack:a");
    assert_eq!(wait_till_asked(&mut r).origin, None);
    r.shutdown();
}

#[test]
fn nobody_is_asked_for_a_page_that_has_gone() {
    let srv = pages();
    type Goes = fn(&mut FakeRenderer, &TestServer);
    let to_another_page: Goes = |r, srv| {
        r.commit(&srv.url("/two"), TIMEOUT).expect("commits");
    };
    let to_another_site: Goes = |r, _| {
        r.commit("about:blank", TIMEOUT).expect("commits");
    };
    let crashes: Goes = |r, _| r.gone();
    type Asks = fn(&mut FakeRenderer, &Committed, &str);
    // Another tab's page has not gone where this one's has: it is asked for
    // on the tab as long as that shows the site it did.
    for (asks, goes, is_asked) in [
        (go as Asks, to_another_page, false),
        (go, to_another_site, false),
        (go, crashes, false),
        (go_from_elsewhere, to_another_page, true),
        (go_from_elsewhere, to_another_site, false),
        (go_from_elsewhere, crashes, false),
    ] {
        let (mut r, page, system) = tab_at(&srv.url("/"));
        system.hold("slack:a");
        asks(&mut r, &page, "slack:a");
        goes(&mut r, &srv);
        system.release("slack:a");
        wait_till_looked_up(&mut r, 1);
        assert_eq!(asked(&r).is_some(), is_asked);
        assert_eq!(console(&r), []);
        r.shutdown();
    }
}

#[test]
fn a_page_of_another_tab_asks_on_the_one_it_navigates() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    go_from_elsewhere(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    assert_eq!(dialog.origin, Some(origin(&srv.url("/"))));
    answer(&mut r, dialog.id, OPEN);
    assert_eq!(system.wait_till_opened(&mut r, 1), ["slack:a"]);
    assert_eq!(console(&r), [(page.frame, Info, LAUNCHED)]);
    r.shutdown();
}

#[test]
fn a_question_stays_while_the_page_is_of_its_site() {
    let srv = pages();
    let (mut r, page, system) = tab_at(&srv.url("/"));
    go(&mut r, &page, "slack:a");
    let dialog = wait_till_asked(&mut r);
    r.commit(&srv.url("/two"), TIMEOUT).expect("commits");
    assert_eq!(asked(&r), Some(&dialog));
    r.commit("about:blank", TIMEOUT).expect("commits");
    assert_eq!(asked(&r), None);
    answer(&mut r, dialog.id, OPEN);

    let page = r.commit(&srv.url("/"), TIMEOUT).expect("commits");
    press(&mut r);
    go(&mut r, &page, "slack:b");
    let dialog = wait_till_asked(&mut r);
    r.gone();
    assert_eq!(asked(&r), None);
    answer(&mut r, dialog.id, OPEN);
    assert_eq!(system.opened(), [""; 0]);
    r.shutdown();
}

#[test]
fn the_page_is_covered_by_the_question() {
    let srv = pages();
    let (mut r, page, _system) = tab_at(&srv.url("/"));
    r.web_contents.resize(gfx::Size::new(400, 300), 1.0);
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 1,
        frame: page.frame,
    });
    assert!(r.web_contents.is_fullscreen());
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
    go(&mut r, &page, "slack:a");
    assert!(r.web_contents.is_fullscreen(), "not before it shows");
    wait_till_asked(&mut r);
    assert!(!r.web_contents.is_fullscreen());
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
