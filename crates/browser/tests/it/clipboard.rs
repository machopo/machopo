//! The browser's side of `navigator.clipboard`: what it lets a renderer do
//! that sends `WriteClipboardText` and `ReadClipboardText` whatever its page's
//! user did, and who gets the answer;
//! `BadMessageReason::InvalidClipboardRequest` on a forged token.

use browser::{
    BadMessageReason, ClipboardRead, ClipboardReadAnswer, ContentsEvent, HostMappingRules,
    NetworkContextParams, PermissionName, PermissionState, Profile, StoragePartition,
};
use gfx::{RectF, Size};
use net::test_server::{Route, TestServer};
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::permissions_policy::WireContainerPolicy;
use protocol::renderer::{
    ClipboardPayload, ClipboardReadResult, MAX_CLIPBOARD_TOTAL_BYTES, RendererHostMsg, RendererMsg,
};
use protocol::sandbox::SandboxFlags;
use protocol::{LocalFrameToken, Unverified};
use url::Url;

use crate::fake_renderer::FakeRenderer;
use crate::navigation::{TIMEOUT, server};

fn localhost_partition() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse("MAP *.localhost 127.0.0.1")
                .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts")
}

/// A tab with a page of `a.localhost`'s, its renderer the test.
struct Page {
    renderer: FakeRenderer,
    frame: LocalFrameToken,
    server: TestServer,
    next_request: u64,
}

/// What the browser said to a read.
#[derive(Debug, PartialEq)]
enum Read {
    /// It asked the embedder.
    Asked(ClipboardRead),
    Refused,
}

impl Page {
    /// In a tab that is shown and has the focus.
    fn new() -> Self {
        let server = server(&[
            ("/page", Route::ok("text/html", "<p>hi</p>")),
            ("/other", Route::ok("text/html", "<p>there</p>")),
            (
                "/reads",
                Route::ok("text/html", "<p>hi</p>")
                    .with_header("Permissions-Policy", "clipboard-write=()"),
            ),
            (
                "/writes",
                Route::ok("text/html", "<p>hi</p>")
                    .with_header("Permissions-Policy", "clipboard-read=()"),
            ),
        ]);
        let mut renderer = FakeRenderer::new(localhost_partition());
        renderer.web_contents.resize(Size::new(640, 480), 1.0);
        renderer.web_contents.set_focus(true);
        let frame = renderer
            .commit(&server.url_for_host("a.localhost", "/page"), TIMEOUT)
            .expect("commits")
            .frame;
        Self {
            renderer,
            frame,
            server,
            next_request: 1,
        }
    }

    fn input(&mut self, event: InputEvent) {
        self.renderer.web_contents.forward_input_event(event);
        self.renderer.settle();
    }

    fn click(&mut self) {
        self.input(InputEvent::mouse_down(
            10.0,
            10.0,
            MouseButton::Left,
            Modifiers::NONE,
        ));
    }

    fn press(&mut self, key: &str) {
        self.input(InputEvent::Key(protocol::input::KeyboardEvent {
            down: true,
            key: key.to_owned(),
            code: key.to_owned(),
            key_code: 0,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers: Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: false,
        }));
    }

    fn request(&mut self) -> u64 {
        let request = self.next_request;
        self.next_request += 1;
        request
    }

    /// The renderer says the page writes `payload`: the text the embedder is
    /// to write, or none if the browser refused.
    fn write(&mut self, activated: bool, payload: ClipboardPayload) -> Option<String> {
        let request_id = self.request();
        self.renderer.send(RendererHostMsg::WriteClipboardText {
            request_id,
            frame: self.frame,
            has_user_activation: activated,
            payload,
        });
        match self.renderer.clipboard_events.pop() {
            Some(ContentsEvent::WriteClipboardText {
                request,
                origin,
                text,
            }) => {
                assert_eq!(origin, self.origin());
                assert_eq!(self.written(request_id), None, "not yet");
                self.renderer
                    .web_contents
                    .clipboard_text_written(request, true);
                self.renderer.settle();
                assert_eq!(self.written(request_id), Some(true));
                Some(text)
            }
            None => {
                assert_eq!(self.written(request_id), Some(false));
                None
            }
            Some(other) => panic!("{other:?}"),
        }
    }

    fn write_text(&mut self, activated: bool) -> bool {
        let text = self.write(activated, ClipboardPayload::from_utf8_capped("text"));
        assert!(text.as_deref().is_none_or(|text| text == "text"));
        text.is_some()
    }

    /// What the renderer heard became of its write `request`.
    fn written(&self, request: u64) -> Option<bool> {
        self.renderer.heard.iter().find_map(|msg| match msg {
            RendererMsg::ClipboardTextWritten {
                request_id,
                frame,
                written,
            } if *request_id == request => {
                assert_eq!(*frame, self.frame);
                Some(*written)
            }
            _ => None,
        })
    }

    /// The renderer says the page reads, `focused` having the focus: which
    /// request it is, and what the browser did.
    fn read_beside(&mut self, activated: bool, focused: Option<RectF>) -> (u64, Read) {
        let request_id = self.request();
        self.renderer.send(RendererHostMsg::ReadClipboardText {
            request_id,
            frame: self.frame,
            has_user_activation: activated,
            focused: focused.map(Unverified::new),
        });
        let read = match self.renderer.clipboard_events.pop() {
            Some(ContentsEvent::ReadClipboardText(read)) => {
                assert_eq!(read.origin, self.origin());
                assert_eq!(self.answer(request_id), None, "not yet");
                Read::Asked(read)
            }
            None => {
                assert_eq!(self.answer(request_id), Some(ClipboardReadResult::Denied));
                Read::Refused
            }
            Some(other) => panic!("{other:?}"),
        };
        (request_id, read)
    }

    fn read(&mut self, activated: bool) -> (u64, Read) {
        self.read_beside(activated, None)
    }

    /// A read the browser asks the embedder for.
    fn asked(&mut self) -> (u64, ClipboardRead) {
        match self.read(true) {
            (request, Read::Asked(read)) => (request, read),
            (_, Read::Refused) => panic!("refused"),
        }
    }

    /// What the renderer heard its read `request` found.
    fn answer(&self, request: u64) -> Option<ClipboardReadResult> {
        self.renderer.heard.iter().find_map(|msg| match msg {
            RendererMsg::ClipboardText {
                request_id,
                frame,
                result,
            } if *request_id == request => {
                assert_eq!(*frame, self.frame);
                Some(result.clone())
            }
            _ => None,
        })
    }

    fn give(&mut self, read: &ClipboardRead, answer: ClipboardReadAnswer) {
        self.renderer
            .web_contents
            .answer_clipboard_read(read.id, answer);
        self.renderer.settle();
    }

    fn origin(&self) -> url::Origin {
        Url::parse(&self.server.url_for_host("a.localhost", "/"))
            .expect("a URL")
            .origin()
    }

    fn set(&mut self, name: PermissionName, state: PermissionState) {
        let origin = self.origin();
        self.renderer
            .web_contents
            .content_settings()
            .override_permission(name, &origin, state);
    }

    fn dismissed(&mut self) -> bool {
        match self.renderer.clipboard_events.pop() {
            Some(ContentsEvent::ClipboardReadDismissed) => true,
            None => false,
            Some(other) => panic!("{other:?}"),
        }
    }

    fn shutdown(self) {
        self.renderer.shutdown();
    }
}

fn text(text: &str) -> ClipboardReadResult {
    ClipboardReadResult::Text(ClipboardPayload::from_utf8_capped(text))
}

#[test]
fn a_renderer_s_word_that_the_user_did_something_is_not_enough() {
    let mut page = Page::new();
    assert!(!page.write_text(true), "nobody touched the page");
    assert_eq!(page.read(true).1, Read::Refused);

    // Nor is what isn't meant for a page: the pointer passing, Escape.
    page.input(InputEvent::mouse_move(5.0, 5.0));
    page.press("Escape");
    assert!(!page.write_text(true));
    assert_eq!(page.read(true).1, Read::Refused);

    page.click();
    assert!(!page.write_text(false), "nor is the browser's own");
    assert_eq!(page.read(false).1, Read::Refused);
    assert!(page.write_text(true));
    let (request, read) = page.asked();
    assert!(!read.granted);
    assert_eq!(read.anchor, None, "where the pointer is");
    page.give(&read, ClipboardReadAnswer::Text("theirs".into()));
    assert_eq!(page.answer(request), Some(text("theirs")));
    assert!(page.renderer.refused.is_empty());
    page.shutdown();
}

#[test]
fn a_page_the_user_isn_t_in_may_not() {
    let mut page = Page::new();
    page.click();
    page.renderer.web_contents.set_focus(false);
    assert!(!page.write_text(true), "the address field has the keys");
    assert_eq!(page.read(true).1, Read::Refused);

    page.renderer.web_contents.set_focus(true);
    assert!(page.write_text(true));
    page.renderer.web_contents.was_hidden();
    assert!(!page.write_text(true), "another tab is shown");
    assert_eq!(page.read(true).1, Read::Refused);

    page.renderer.web_contents.was_shown();
    assert!(page.write_text(true));
    page.shutdown();
}

/// Chrome's `http:` pages have no `navigator.clipboard`: a renderer that says
/// one wants it is refused.
#[test]
fn a_page_that_isn_t_a_secure_context_may_not() {
    let srv = server(&[("/page", Route::ok("text/html", "<p>hi</p>"))]);
    let partition = StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
                .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts");
    let mut renderer = FakeRenderer::new(partition);
    renderer.web_contents.resize(Size::new(640, 480), 1.0);
    renderer.web_contents.set_focus(true);
    let frame = renderer
        .commit(&srv.url_for_host("a.test", "/page"), TIMEOUT)
        .expect("commits")
        .frame;
    renderer
        .web_contents
        .forward_input_event(InputEvent::mouse_down(
            10.0,
            10.0,
            MouseButton::Left,
            Modifiers::NONE,
        ));
    renderer.send(RendererHostMsg::WriteClipboardText {
        request_id: 1,
        frame,
        has_user_activation: true,
        payload: ClipboardPayload::from_utf8_capped("text"),
    });
    renderer.send(RendererHostMsg::ReadClipboardText {
        request_id: 2,
        frame,
        has_user_activation: true,
        focused: None,
    });
    assert!(renderer.clipboard_events.is_empty());
    renderer.shutdown();
}

/// The page of an iframe has it while that has the focus, and so has the one
/// around it.
#[test]
fn of_a_page_s_frames_the_ones_with_the_focus_may() {
    let mut page = Page::new();
    let main = page.frame;
    let child = LocalFrameToken([0xC1; 16]);
    page.renderer.send(RendererHostMsg::DidCreateChildFrame {
        parent: main,
        frame: child,
        name: protocol::BoundedFrameName::new(),
        created_by_script: true,
        sandbox: SandboxFlags::NONE,
        container_policy: WireContainerPolicy::empty(),
    });
    page.click();
    assert!(page.write_text(true));
    page.frame = child;
    assert!(!page.write_text(true), "the page around it has the focus");
    assert_eq!(page.read(true).1, Read::Refused);

    page.renderer
        .send(RendererHostMsg::DidFocusFrame { frame: child });
    assert!(page.write_text(true));
    page.frame = main;
    assert!(page.write_text(true));

    // One question at a time, and it goes with the frame it is of.
    page.frame = child;
    let (request, read) = page.asked();
    page.frame = main;
    assert_eq!(page.read(true).1, Read::Refused);
    page.renderer.send(RendererHostMsg::DidDetachFrame {
        frame: protocol::FrameToken::Local(child),
    });
    assert!(page.dismissed());
    page.give(&read, ClipboardReadAnswer::Text("the child's".into()));
    page.frame = child;
    assert_eq!(page.answer(request), None);
    page.frame = main;
    let (_, read) = page.asked();
    page.give(&read, ClipboardReadAnswer::Denied);
    assert!(page.renderer.refused.is_empty());
    page.shutdown();
}

/// Whatever its renderer or automation says.
#[test]
fn a_document_s_policy_refuses_each_by_its_own_name() {
    let mut page = Page::new();
    for (path, reads, writes) in [("/reads", true, false), ("/writes", false, true)] {
        let url = page.server.url_for_host("a.localhost", path);
        page.frame = page.renderer.commit(&url, TIMEOUT).expect("commits").frame;
        page.click();
        assert_eq!(page.write_text(true), writes, "{path}");
        let (_, read) = page.read(true);
        assert_eq!(read != Read::Refused, reads, "{path}");
        if let Read::Asked(read) = read {
            page.give(&read, ClipboardReadAnswer::Denied);
        }
        for name in [
            PermissionName::ClipboardRead,
            PermissionName::ClipboardWrite,
        ] {
            page.set(name, PermissionState::Granted);
        }
        assert_eq!(page.write_text(true), writes, "{path}");
        let (_, read) = page.read(true);
        assert_eq!(read != Read::Refused, reads, "{path}");
        if let Read::Asked(read) = read {
            page.give(&read, ClipboardReadAnswer::Denied);
        }
    }
    page.shutdown();
}

#[test]
fn what_automation_says_goes_before_what_the_user_did() {
    let mut page = Page::new();
    page.set(PermissionName::ClipboardWrite, PermissionState::Granted);
    page.set(PermissionName::ClipboardRead, PermissionState::Granted);
    assert!(page.write_text(false));
    let (_, read) = page.read(false);
    let Read::Asked(read) = read else {
        panic!("refused");
    };
    assert!(read.granted, "the user isn't asked");
    page.give(&read, ClipboardReadAnswer::Denied);

    page.click();
    page.set(PermissionName::ClipboardWrite, PermissionState::Denied);
    page.set(PermissionName::ClipboardRead, PermissionState::Denied);
    assert!(!page.write_text(true));
    assert_eq!(page.read(true).1, Read::Refused);

    page.set(PermissionName::ClipboardWrite, PermissionState::Prompt);
    page.set(PermissionName::ClipboardRead, PermissionState::Prompt);
    assert!(page.write_text(true));
    let (_, read) = page.asked();
    assert!(!read.granted);
    page.shutdown();
}

#[test]
fn a_document_s_reads_share_one_answer() {
    let mut page = Page::new();
    page.click();
    let (first, read) = page.asked();
    let waiting: Vec<u64> = (1..8)
        .map(|_| {
            let request_id = page.request();
            page.renderer.send(RendererHostMsg::ReadClipboardText {
                request_id,
                frame: page.frame,
                has_user_activation: true,
                focused: None,
            });
            assert!(page.renderer.clipboard_events.is_empty(), "asked once");
            assert_eq!(page.answer(request_id), None);
            request_id
        })
        .collect();
    // Each is sent the whole text: no more than eight wait.
    assert_eq!(page.read(true).1, Read::Refused);

    page.give(&read, ClipboardReadAnswer::Text("once".into()));
    for request in std::iter::once(first).chain(waiting) {
        assert_eq!(page.answer(request), Some(text("once")), "{request}");
    }
    // An answer is one only.
    page.renderer.heard.clear();
    page.give(&read, ClipboardReadAnswer::Text("twice".into()));
    assert!(page.renderer.heard.is_empty());

    let (request, another) = page.asked();
    assert_ne!(another.id, read.id);
    page.give(&read, ClipboardReadAnswer::Text("the first's".into()));
    assert_eq!(page.answer(request), None);
    page.give(&another, ClipboardReadAnswer::DeniedBySystem);
    assert_eq!(
        page.answer(request),
        Some(ClipboardReadResult::DeniedBySystem)
    );
    page.shutdown();
}

#[test]
fn a_read_ends_as_the_user_turns_elsewhere() {
    type Turn = fn(&mut Page);
    let turns: [(&str, Turn); 2] = [
        ("focus", |page| page.renderer.web_contents.set_focus(false)),
        ("hidden", |page| page.renderer.web_contents.was_hidden()),
    ];
    for (name, turn) in turns {
        let mut page = Page::new();
        page.click();
        let (request, read) = page.asked();
        turn(&mut page);
        page.renderer.settle();
        assert!(page.dismissed(), "{name}");
        assert_eq!(
            page.answer(request),
            Some(ClipboardReadResult::Denied),
            "{name}"
        );
        page.renderer.heard.clear();
        page.give(&read, ClipboardReadAnswer::Text("late".into()));
        assert_eq!(page.answer(request), None, "{name}");
        page.shutdown();
    }
}

#[test]
fn a_read_ends_with_its_document() {
    let mut page = Page::new();
    page.click();
    let (request, read) = page.asked();
    let other = page.server.url_for_host("a.localhost", "/other");
    page.frame = page
        .renderer
        .commit(&other, TIMEOUT)
        .expect("commits")
        .frame;
    assert!(page.dismissed());
    page.give(&read, ClipboardReadAnswer::Text("another's".into()));
    assert!(
        !page.renderer.heard.iter().any(|msg| matches!(
            msg,
            RendererMsg::ClipboardText {
                result: ClipboardReadResult::Text(_),
                ..
            }
        )),
        "request {request} is nobody's"
    );

    let mut page = Page::new();
    page.click();
    page.asked();
    page.renderer.gone();
    assert!(page.dismissed());
    page.shutdown();
}

/// Who got here by the keyboard is asked beside what has the focus, wherever
/// its renderer says that is: within the page.
#[test]
fn a_read_by_keyboard_is_asked_beside_what_has_the_focus() {
    let mut page = Page::new();
    let button = RectF::new(40.0, 50.0, 80.0, 20.0);
    page.press("Enter");
    let anchor = |page: &mut Page, focused| {
        let (_, read) = page.read_beside(true, focused);
        let Read::Asked(read) = read else {
            panic!("refused");
        };
        page.give(&read, ClipboardReadAnswer::Denied);
        read.anchor
    };
    assert_eq!(anchor(&mut page, Some(button)), Some(button));
    assert_eq!(anchor(&mut page, None), None);
    assert_eq!(
        anchor(&mut page, Some(RectF::new(600.0, 470.0, 500.0, 500.0))),
        Some(RectF::new(600.0, 470.0, 40.0, 10.0)),
        "what of it shows"
    );
    assert_eq!(
        anchor(&mut page, Some(RectF::new(9000.0, 50.0, 80.0, 20.0))),
        Some(RectF::new(640.0, 50.0, 0.0, 20.0)),
        "no farther than the page goes"
    );
    let nowhere = RectF::new(f32::NAN, 50.0, 80.0, 20.0);
    assert_eq!(anchor(&mut page, Some(nowhere)), None);

    // A click since: where the pointer is, whatever has the focus.
    let mut page = Page::new();
    page.click();
    assert_eq!(anchor(&mut page, Some(button)), None);
    page.shutdown();
}

#[test]
fn a_text_over_the_limit_is_cut_and_bytes_that_are_no_text_end_the_renderer() {
    let mut page = Page::new();
    page.click();
    let longest = "x".repeat(MAX_CLIPBOARD_TOTAL_BYTES);
    assert_eq!(
        page.write(true, ClipboardPayload::from_utf8_capped(&longest))
            .map(|text| text.len()),
        Some(MAX_CLIPBOARD_TOTAL_BYTES)
    );
    page.renderer.send(RendererHostMsg::WriteClipboardText {
        request_id: 99,
        frame: page.frame,
        has_user_activation: true,
        payload: ClipboardPayload::Large(
            protocol::BoundedBigBuffer::try_copy_from_slice(&[0xFF, 0xFE, 0x80]).expect("short"),
        ),
    });
    assert_eq!(
        page.renderer.refused,
        [BadMessageReason::InvalidClipboardRequest]
    );
    assert!(page.renderer.clipboard_events.is_empty());
    page.shutdown();
}

#[test]
fn a_request_for_a_frame_that_isn_t_there_ends_its_renderer() {
    let elsewhere = LocalFrameToken([0xCC; 16]);
    for msg in [
        RendererHostMsg::WriteClipboardText {
            request_id: 1,
            frame: elsewhere,
            has_user_activation: true,
            payload: ClipboardPayload::from_utf8_capped("text"),
        },
        RendererHostMsg::ReadClipboardText {
            request_id: 1,
            frame: elsewhere,
            has_user_activation: true,
            focused: None,
        },
    ] {
        let mut page = Page::new();
        page.click();
        page.renderer.send(msg);
        assert_eq!(
            page.renderer.refused,
            [BadMessageReason::InvalidClipboardRequest]
        );
        assert!(page.renderer.web_contents.is_crashed());
        page.shutdown();
    }
}
