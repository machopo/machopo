//! `navigator.clipboard` in a window: a page's writes reach the clipboard, and
//! its reads are answered at once, by the menu, or not at all.

use std::time::{Duration, Instant};

use browser::ExternalProtocolHandler;
use net::test_server::{Route, TestServer};
use protocol::TabId;
use protocol::input::{MouseButton, ScrollDelta};
use shell::external_protocols::PretendApplications;
use shell::keyboard::KeyInput;
use winit::keyboard::{Key, NamedKey};

use crate::clipboard::{ClipboardHarness, TIMEOUT};

const HOUR: Duration = Duration::from_secs(3600);

/// A page whose `button` reads the clipboard, and which logs what comes of it
/// and what else it hears.
const PAGE: &str = "<!DOCTYPE html><title>-</title><style>* { margin: 0; } \
    button { display: block; position: absolute; left: 50px; width: 100px; height: 20px; }</style>\
    <button id=read style='top: 60px'>Read</button>\
    <button id=write style='top: 100px'>Write</button>\
    <select id=select style='position: absolute; left: 50px; top: 140px; width: 100px; height: 20px'><option>a<option>b</select>\
    <script>\
    var log = [];\
    const told = (what, promise) => promise.then(v => log.push(what + ' ' + v), e => log.push(what + ' ' + e.message.split(': ')[1]));\
    read.onclick = () => told('read', navigator.clipboard.readText());\
    write.onclick = () => told('write', navigator.clipboard.writeText('the page\\'s'));\
    onmousedown = e => log.push('down ' + e.clientX + ' ' + e.clientY);\
    onkeydown = e => log.push('key ' + e.key);\
    </script>";

struct Window {
    h: ClipboardHarness,
    /// Where the page is in the window.
    page: gfx::PointF,
    _server: TestServer,
}

impl Window {
    fn new() -> Self {
        let server = TestServer::start([("/".to_owned(), Route::ok("text/html", PAGE))].into())
            .expect("a server");
        let mut h = ClipboardHarness::new(cfg!(target_os = "macos"));
        h.load(&server.url("/"));
        let bounds = h.view.web_view_bounds(TabId(0)).expect("shown");
        Self {
            h,
            page: gfx::PointF::new(bounds.x, bounds.y),
            _server: server,
        }
    }

    /// The pointer goes to (x, y) of the page.
    fn point(&mut self, x: f32, y: f32) {
        let at = gfx::PointF::new(self.page.x + x, self.page.y + y);
        self.h.view.pointer_moved(at);
    }

    fn press(&mut self) {
        self.h.view.mouse_input(MouseButton::Left, true);
        self.h.view.mouse_input(MouseButton::Left, false);
        self.settle();
    }

    fn click(&mut self, x: f32, y: f32) {
        self.point(x, y);
        self.press();
    }

    /// Until the page has dealt with every input.
    fn settle(&mut self) {
        self.until(|h| h.view.web_contents().input_in_flight() == 0);
    }

    fn until(&mut self, mut done: impl FnMut(&ClipboardHarness) -> bool) {
        let start = Instant::now();
        while !done(&self.h) {
            self.h.pump_once();
            assert!(start.elapsed() < TIMEOUT, "it never came");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Clicks the page's button, and waits for the menu.
    fn asked(&mut self) {
        self.click(60.0, 70.0);
        self.until(|h| h.view.paste_menu().is_some());
        // What a time that is up does, in the event loop.
        self.h.view.tick(Instant::now());
        assert_eq!(self.log(), "down 60 70");
    }

    fn is_asked(&self) -> bool {
        self.h.view.paste_menu().is_some()
    }

    fn key(&mut self, key: NamedKey) {
        let text = (key == NamedKey::Enter).then(|| "\r".to_owned());
        let key = KeyInput::press(Key::Named(key), text);
        self.h.view.key(&key);
        self.h.view.key(&key.release());
        self.settle();
    }

    /// What the page has logged since the last time.
    fn log(&mut self) -> String {
        self.h.eval_string("log.splice(0).join('; ')")
    }

    /// What it has logged once `count` things are.
    fn log_of(&mut self, count: usize) -> String {
        let start = Instant::now();
        while self.h.eval_string("log.length") != count.to_string() {
            assert!(start.elapsed() < TIMEOUT, "{}", self.h.eval_string("log"));
        }
        self.log()
    }
}

const REFUSED: &str = "read Read permission denied.";

#[test]
fn what_the_page_writes_it_reads_back_unasked_and_another_s_it_does_not() {
    let mut w = Window::new();
    w.h.clipboard.set("another's");
    w.click(60.0, 110.0);
    assert_eq!(w.log_of(2), "down 60 110; write undefined");
    assert_eq!(w.h.clipboard.get().as_deref(), Some("the page's"));
    w.click(60.0, 70.0);
    assert_eq!(w.log_of(2), "down 60 70; read the page's");
    assert!(!w.is_asked());

    // Another program's, or another page's. Looked at, to tell: not given.
    w.h.clipboard.set("another's");
    w.asked();
    w.h.view.set_window_focused(false);
    assert!(!w.is_asked(), "the user went elsewhere");
    assert_eq!(w.log_of(1), REFUSED);
}

/// Where the system says whether what is on the clipboard has changed, that is
/// gone by: the clipboard isn't read before the user says so.
#[test]
fn a_clipboard_that_counts_its_changes_is_not_read_to_tell() {
    let mut w = Window::new();
    w.h.clipboard.count_changes();
    w.click(60.0, 110.0);
    w.click(60.0, 70.0);
    assert_eq!(
        w.log_of(4),
        "down 60 110; write undefined; down 60 70; read the page's"
    );
    let reads = w.h.clipboard.reads();
    // The same text, put there by another program.
    w.h.clipboard.set("the page's");
    w.asked();
    assert_eq!(w.h.clipboard.reads(), reads);
}

#[test]
fn the_menu_is_at_the_pointer_and_gives_the_text_once_picked() {
    let mut w = Window::new();
    w.h.view.set_paste_menu_interval(Duration::ZERO);
    w.h.clipboard.set("another's");
    w.asked();
    let menu = w.h.view.paste_menu().expect("open").rect();
    assert_eq!(
        (menu.x - w.page.x, menu.y - w.page.y),
        (60.0, 70.0),
        "where the pointer is"
    );
    assert!(w.h.view.paste_menu().is_some_and(|menu| menu.is_enabled()));
    let reads = w.h.clipboard.reads();
    w.point(65.0, 80.0);
    w.press();
    assert!(!w.is_asked());
    assert_eq!(w.log_of(1), "read another's", "the press was the menu's");
    assert_eq!(w.h.clipboard.reads(), reads + 1);

    // Each time.
    w.asked();
    w.key(NamedKey::Escape);
    assert!(!w.is_asked());
    assert_eq!(w.log_of(1), REFUSED, "nor does the page hear the key");
}

#[test]
fn a_press_elsewhere_refuses_and_is_the_page_s() {
    let mut w = Window::new();
    w.asked();
    w.click(300.0, 200.0);
    assert!(!w.is_asked());
    let log = w.log_of(2);
    assert!(
        log.contains("down 300 200") && log.contains(REFUSED),
        "{log}"
    );

    // As does a wheel; one over the menu is nobody's.
    w.asked();
    let wheel = ScrollDelta::Lines { x: 0.0, y: 1.0 };
    w.h.view.wheel(wheel);
    assert!(w.is_asked());
    w.point(300.0, 200.0);
    w.h.view.wheel(wheel);
    assert!(!w.is_asked());
    assert_eq!(w.log_of(1), REFUSED);
}

/// A page can have the user double-click, or hold Enter down, where the menu
/// comes up.
#[test]
fn what_is_done_as_it_comes_up_does_not_pick_it() {
    let mut w = Window::new();
    w.h.view.set_paste_menu_interval(HOUR);
    w.h.clipboard.set("another's");
    w.asked();
    let menu = w.h.view.paste_menu().expect("open");
    let shown = menu.enabled_at().expect("grey");
    assert!(w.h.view.next_deadline().is_some_and(|due| due <= shown));
    let reads = w.h.clipboard.reads();
    w.point(65.0, 80.0);
    w.press();
    w.key(NamedKey::Enter);
    let menu = w.h.view.paste_menu().expect("open still");
    let again = menu.enabled_at().expect("grey still");
    assert!(again > shown, "for as long again");
    assert_eq!(w.log(), "", "nor was it the page's");

    // The time is up.
    w.h.view.tick(again);
    assert!(
        w.h.view
            .paste_menu()
            .is_some_and(|menu| menu.is_highlighted())
    );
    assert_eq!(w.h.clipboard.reads(), reads);
    w.press();
    assert_eq!(w.log_of(1), "read another's");
}

/// Who got to the page's button by the keyboard is asked beside it.
#[test]
fn by_the_keyboard_it_is_beside_the_button_and_enter_picks_it() {
    let mut w = Window::new();
    w.h.view.set_paste_menu_interval(Duration::ZERO);
    w.h.clipboard.set("another's");
    w.point(300.0, 200.0);
    w.h.eval_string("read.focus()");
    w.key(NamedKey::Enter);
    w.until(|h| h.view.paste_menu().is_some());
    w.h.view.tick(Instant::now());
    let menu = w.h.view.paste_menu().expect("open");
    assert_eq!(
        (menu.rect().x - w.page.x, menu.rect().y - w.page.y),
        (50.0, 80.0),
        "below the button"
    );
    assert!(!menu.is_highlighted());
    w.key(NamedKey::ArrowDown);
    w.key(NamedKey::Enter);
    assert!(!w.is_asked());
    assert_eq!(w.log_of(2), "key Enter; read another's");
}

#[test]
fn one_of_the_menu_and_a_select_s_list_is_open() {
    let mut w = Window::new();
    w.asked();
    w.click(60.0, 150.0);
    w.until(|h| h.view.popup_menu().is_some());
    assert!(!w.is_asked());
    let log = w.log_of(2);
    assert!(log.contains(REFUSED), "{log}");
    w.key(NamedKey::Escape);
    assert!(w.h.view.popup_menu().is_none());

    // A page's script opens the menu while the list is.
    w.h.eval_string(
        "select.onmousedown = () => setTimeout(() => told('read', navigator.clipboard.readText()))",
    );
    w.click(60.0, 150.0);
    w.until(|h| h.view.paste_menu().is_some());
    assert!(w.h.view.popup_menu().is_none());

    // And the list while the menu is.
    let mut w = Window::new();
    w.asked();
    w.h.eval_string("select.showPicker()");
    w.until(|h| h.view.popup_menu().is_some());
    assert!(!w.is_asked());
    assert_eq!(w.log_of(1), REFUSED);
}

/// A page can't have what the user does to a dialog of its give it the
/// clipboard: a dialog takes the focus, so the menu goes as it comes, and
/// doesn't come over one.
#[test]
fn the_menu_is_never_over_a_dialog() {
    let mut w = Window::new();
    w.h.view.set_javascript_dialogs_override(Some(true));
    w.h.view.set_paste_menu_interval(Duration::ZERO);
    w.asked();
    w.h.eval_string("setTimeout(() => log.push('confirm ' + confirm('Go on?')))");
    w.until(|h| h.view.dialog().is_some());
    assert!(!w.is_asked());
    w.key(NamedKey::Enter);
    w.until(|h| h.view.dialog().is_none());
    let log = w.log_of(2);
    assert!(
        log.contains("confirm true") && log.contains(REFUSED),
        "{log}"
    );

    // One about another program: the page's script goes on under it.
    let applications = PretendApplications::default();
    applications.register("slack".to_owned(), "Slack".to_owned());
    let handler = ExternalProtocolHandler::new(Box::new(applications));
    w.h.view.set_external_protocol_handler_override(handler);
    w.h.eval_string("write.onclick = () => { location.href = 'slack:one'; }");
    w.click(60.0, 110.0);
    w.until(|h| h.view.dialog().is_some());
    w.h.eval_string("told('read', navigator.clipboard.readText())");
    // Though the user clicks the page beside it.
    let unfocused = "read Document is not focused.";
    assert_eq!(w.log_of(2), format!("down 60 110; {unfocused}"));
    w.click(5.0, 200.0);
    assert!(w.h.view.dialog().is_some());
    w.h.eval_string("told('read', navigator.clipboard.readText())");
    assert_eq!(w.log_of(1), unfocused);
    assert!(!w.is_asked());
}

/// Nobody is there to pick anything while automation drives the page.
#[test]
fn what_automation_grants_is_not_asked_for() {
    let mut w = Window::new();
    w.h.clipboard.set("another's");
    let origin = url::Url::parse(&w.h.eval_string("location.href"))
        .expect("a URL")
        .origin();
    w.h.view
        .web_contents()
        .content_settings()
        .override_permission(
            browser::PermissionName::ClipboardRead,
            &origin,
            browser::PermissionState::Granted,
        );
    w.click(60.0, 70.0);
    assert_eq!(w.log_of(2), "down 60 70; read another's");
    assert!(!w.is_asked());
}

#[test]
fn a_window_that_changes_under_it_refuses() {
    let mut w = Window::new();
    w.asked();
    w.h.view.resize(gfx::Size::new(500, 300), 1.0);
    assert!(!w.is_asked());
    assert_eq!(w.log_of(1), REFUSED);

    w.asked();
    w.h.eval_string("location.reload()");
    w.until(|h| h.view.paste_menu().is_none());
}

#[test]
fn a_system_that_lets_nobody_read_is_what_the_page_is_told() {
    let mut w = Window::new();
    w.click(60.0, 110.0);
    assert_eq!(w.log_of(2), "down 60 110; write undefined");
    w.h.clipboard.deny_reading();
    let reads = w.h.clipboard.reads();
    w.click(60.0, 70.0);
    assert_eq!(w.log_of(2), "down 60 70; read Permission denied by system.");
    assert_eq!(w.h.clipboard.reads(), reads, "its own neither");
}

#[test]
fn a_clipboard_that_takes_nothing_is_told() {
    let mut w = Window::new();
    w.h.clipboard.refuse_writes();
    w.click(60.0, 110.0);
    assert_eq!(w.log_of(2), "down 60 110; write Write permission denied.");
    // Nor is what is there the page's own then.
    w.h.clipboard.set("the page's");
    w.asked();
}

/// The user's copy is the page's own, as what its script writes is.
#[test]
fn what_the_user_copied_there_the_page_reads_unasked() {
    let mut w = Window::new();
    w.h.eval_string(
        "(() => { const i = document.body.appendChild(document.createElement('input')); \
          i.value = 'copied'; i.focus(); i.select(); })()",
    );
    let mods = w.h.shortcut_mods();
    let copy = |down| ClipboardHarness::key_event(down, "c", "", mods);
    w.h.send_inputs_and_wait(vec![copy(true), copy(false)]);
    assert_eq!(w.h.clipboard.get().as_deref(), Some("copied"));
    w.log();
    w.click(60.0, 70.0);
    assert_eq!(w.log_of(2), "down 60 70; read copied");
}

/// A mouse button that is down as the menu comes up is the page's: its up
/// picks nothing.
#[test]
fn a_release_of_the_page_s_press_picks_nothing() {
    let mut w = Window::new();
    w.h.view.set_paste_menu_interval(Duration::ZERO);
    w.h.eval_string("onmousedown = () => told('read', navigator.clipboard.readText())");
    w.h.eval_string("onmouseup = () => log.push('up')");
    w.point(200.0, 200.0);
    w.h.view.mouse_input(MouseButton::Left, true);
    w.until(|h| h.view.paste_menu().is_some());
    w.h.view.tick(Instant::now());
    w.point(205.0, 210.0);
    w.h.view.mouse_input(MouseButton::Left, false);
    w.settle();
    assert!(w.is_asked());
    assert_eq!(w.log_of(1), "up");
}
