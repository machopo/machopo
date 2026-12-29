//! `navigator.clipboard`: whose documents have it, what each of its two
//! operations is refused with before anything is asked, what the browser is
//! asked, and what a promise comes to by its answer.

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::{FrameClient, LocalFrameToken, ScriptEngine};
use gfx::RectF;
use protocol::renderer::{ClipboardPayload, ClipboardReadResult, MAX_CLIPBOARD_TOTAL_BYTES};
use site::permissions_policy::{PermissionsPolicy, parse_header_value};

use crate::history::Page;

/// What was asked of the browser, and whether the user had just done
/// something in the page.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Write {
        request_id: u64,
        frame: LocalFrameToken,
        activated: bool,
        text: String,
    },
    Read {
        request_id: u64,
        frame: LocalFrameToken,
        activated: bool,
        focused: Option<RectF>,
    },
}

type AskedAll = Rc<RefCell<Vec<Asked>>>;

struct Client(AskedAll);

impl FrameClient for Client {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn write_clipboard_text(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        activated: bool,
        payload: ClipboardPayload,
    ) -> bool {
        self.0.borrow_mut().push(Asked::Write {
            request_id,
            frame,
            activated,
            text: payload.into_utf8().expect("text"),
        });
        true
    }

    fn read_clipboard_text(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        activated: bool,
        focused: Option<RectF>,
    ) -> bool {
        self.0.borrow_mut().push(Asked::Read {
            request_id,
            frame,
            activated,
            focused,
        });
        true
    }
}

/// `log`, and `told`, which logs what a promise comes to.
const HELPERS: &str = "globalThis.log = []; \
    globalThis.told = (what, promise) => promise.then(v => log.push(what + ' ' + typeof v + ' ' + v), \
        e => log.push(what + ' ' + e.name + ': ' + e.message)); 0";

/// A page of `url`'s that has the focus, and what it asks the browser.
fn page(url: &str) -> (Page, AskedAll) {
    let mut page = Page::new(url);
    let asked = AskedAll::default();
    page.engine
        .set_frame_client(Box::new(Client(asked.clone())));
    page.engine.set_page_focused(true);
    page.eval(HELPERS);
    (page, asked)
}

/// What was logged since the last time.
fn log(page: &mut Page) -> String {
    page.eval("log.splice(0).join('; ')")
}

fn activate(page: &mut Page) {
    let document = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let document = cx.node_by_id(document).expect("top document");
        let window = cx.window_of(document).expect("top window");
        cx.notify_activation(window);
    });
}

#[test]
fn a_secure_window_has_it() {
    let (mut page, _) = page("https://a.test/");
    assert_eq!(
        page.eval(
            "const own = Object.getOwnPropertyDescriptor(Navigator.prototype, 'clipboard'); \
             [navigator.clipboard === navigator.clipboard, String(navigator.clipboard), \
              navigator.clipboard instanceof EventTarget, typeof own.get, own.set, own.enumerable, \
              Object.getOwnPropertyNames(Clipboard.prototype).join('/'), \
              navigator.clipboard.readText.length, navigator.clipboard.writeText.length].join()"
        ),
        "true,[object Clipboard],true,function,,true,readText/writeText/constructor,0,1"
    );
    assert_eq!(
        page.eval("try { new Clipboard } catch (e) { e.message }"),
        "Illegal constructor"
    );
    // Events reach it, as any event target.
    assert_eq!(
        page.eval(
            "let heard = 0; navigator.clipboard.addEventListener('x', e => { heard += e.target === navigator.clipboard; }); \
             navigator.clipboard.dispatchEvent(new Event('x')); heard"
        ),
        "1"
    );
    let mut insecure = Page::new("http://a.test/");
    assert_eq!(
        insecure.eval("['clipboard' in navigator, typeof Clipboard].join()"),
        "false,undefined"
    );
}

#[test]
fn what_is_no_text_is_refused_before_anything_else() {
    let (mut page, asked) = page("https://a.test/");
    page.engine.set_page_focused(false);
    page.eval(
        "told('none', navigator.clipboard.writeText()); \
         told('symbol', navigator.clipboard.writeText(Symbol())); \
         told('throws', navigator.clipboard.writeText({ toString() { throw new RangeError('boo'); } })); \
         told('another', Clipboard.prototype.readText.call(new EventTarget)); 0",
    );
    assert_eq!(
        log(&mut page),
        "none TypeError: Failed to execute 'writeText': 1 argument required, but only 0 present.; \
         symbol TypeError: Cannot convert a Symbol value to a string; \
         throws RangeError: boo; \
         another TypeError: Illegal invocation"
    );
    assert_eq!(asked.borrow().len(), 0);
}

#[test]
fn a_page_without_the_focus_asks_nothing() {
    let (mut page, asked) = page("https://a.test/");
    activate(&mut page);
    page.engine.set_page_focused(false);
    page.eval(
        "told('read', navigator.clipboard.readText()); told('write', navigator.clipboard.writeText('a')); 0",
    );
    assert_eq!(
        log(&mut page),
        "read NotAllowedError: Failed to execute 'readText' on 'Clipboard': Document is not focused.; \
         write NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Document is not focused."
    );
    // Nor does a frame the focus isn't in, or whose document went.
    page.engine.set_page_focused(true);
    page.eval(
        "globalThis.frame = document.body.appendChild(document.createElement('iframe')); \
         globalThis.its = frame.contentWindow.navigator.clipboard; \
         told('frame', its.readText()); 0",
    );
    assert_eq!(
        log(&mut page),
        "frame NotAllowedError: Failed to execute 'readText' on 'Clipboard': Document is not focused."
    );
    page.eval("frame.contentWindow.focus(); told('focused', its.readText()); 0");
    assert_eq!(asked.borrow().len(), 1);
    page.eval("frame.remove(); told('gone', its.readText()); told('gone', its.writeText('a')); 0");
    assert_eq!(
        log(&mut page),
        "gone NotAllowedError: Failed to execute 'readText' on 'Clipboard': Document is not focused.; \
         gone NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Document is not focused."
    );
    assert_eq!(asked.borrow().len(), 1);
}

#[test]
fn a_document_s_policy_refuses_each_by_its_own_name() {
    const BY_POLICY: &str = "The Clipboard API has been blocked because of a permissions policy \
        applied to the current document.";
    for (header, refused, kept) in [
        ("clipboard-read=()", "readText", "writeText"),
        ("clipboard-write=()", "writeText", "readText"),
    ] {
        let (mut page, asked) = page("https://a.test/");
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let policy = PermissionsPolicy::create_from_parent(
            None,
            &[],
            parse_header_value(header, &origin),
            origin,
        );
        let document = page.engine.documents_in_tree_order()[0];
        page.engine.dom_mut().mutate(|cx| {
            let document = cx.node_by_id(document).expect("top document");
            cx.set_document_permissions_policy(document, policy);
        });
        page.eval(&format!(
            "told('refused', navigator.clipboard.{refused}('a')); told('kept', navigator.clipboard.{kept}('a')); 0"
        ));
        assert_eq!(
            log(&mut page),
            format!(
                "refused NotAllowedError: Failed to execute '{refused}' on 'Clipboard': {BY_POLICY}"
            )
        );
        assert_eq!(asked.borrow().len(), 1, "{header}");
    }
}

#[test]
fn a_write_is_told_once_the_browser_has_answered() {
    let (mut page, asked) = page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval("told('one', navigator.clipboard.writeText('a\\u{1F600}\\uD800b')); 0");
    activate(&mut page);
    page.eval("told('two', navigator.clipboard.writeText(null)); 0");
    let frame = page.engine.main_token();
    assert_eq!(
        *asked.borrow(),
        [
            Asked::Write {
                request_id: 1,
                frame,
                activated: false,
                text: "a\u{1F600}\u{FFFD}b".to_owned(),
            },
            Asked::Write {
                request_id: 2,
                frame,
                activated: true,
                text: "null".to_owned(),
            },
        ]
    );
    assert_eq!(log(&mut page), "", "the browser's to answer");

    page.engine
        .handle_clipboard_text_written(root, 2, frame, true);
    assert_eq!(log(&mut page), "two undefined undefined");
    page.engine
        .handle_clipboard_text_written(root, 1, frame, false);
    assert_eq!(
        log(&mut page),
        "one NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied."
    );
    // Once each, and none that wasn't asked for.
    for request_id in [1, 2, 3] {
        page.engine
            .handle_clipboard_text_written(root, request_id, frame, true);
    }
    assert_eq!(log(&mut page), "");
}

#[test]
fn a_read_is_told_what_the_browser_answers() {
    let (mut page, asked) = page("https://a.test/");
    let root = page.engine.top_frame();
    let frame = page.engine.main_token();
    page.eval(
        "for (const what of ['text', 'empty', 'denied', 'system']) told(what, navigator.clipboard.readText()); 0",
    );
    assert_eq!(
        asked.borrow()[0],
        Asked::Read {
            request_id: 1,
            frame,
            activated: false,
            focused: None,
        }
    );
    assert_eq!(asked.borrow().len(), 4);
    let text = |text: &str| ClipboardReadResult::Text(ClipboardPayload::from_utf8_capped(text));
    // An answer to a write isn't one to a read.
    page.engine
        .handle_clipboard_text_written(root, 1, frame, true);
    assert_eq!(log(&mut page), "");
    for (request_id, result) in [
        (4, ClipboardReadResult::DeniedBySystem),
        (3, ClipboardReadResult::Denied),
        (2, text("")),
        (1, text("d\u{e9}j\u{e0} \u{1F600}")),
    ] {
        page.engine
            .handle_clipboard_text(root, request_id, frame, result);
    }
    assert_eq!(
        log(&mut page),
        "system NotAllowedError: Failed to execute 'readText' on 'Clipboard': Permission denied by system.; \
         denied NotAllowedError: Failed to execute 'readText' on 'Clipboard': Read permission denied.; \
         empty string ; \
         text string d\u{e9}j\u{e0} \u{1F600}"
    );
    page.engine
        .handle_clipboard_text(root, 1, frame, text("again"));
    assert_eq!(log(&mut page), "");
}

/// The page takes what it wrote to be there: not a part of it.
#[test]
fn a_text_that_is_too_long_is_refused_whole() {
    let (mut page, asked) = page("https://a.test/");
    page.eval(&format!(
        "told('longest', navigator.clipboard.writeText('x'.repeat({MAX_CLIPBOARD_TOTAL_BYTES}))); \
         told('longer', navigator.clipboard.writeText('x'.repeat({MAX_CLIPBOARD_TOTAL_BYTES} + 1))); 0"
    ));
    assert_eq!(
        log(&mut page),
        "longer NotAllowedError: Failed to execute 'writeText' on 'Clipboard': The text is too long."
    );
    let asked = asked.borrow();
    let [Asked::Write { text, .. }] = &asked[..] else {
        panic!("one is asked");
    };
    assert_eq!(text.len(), MAX_CLIPBOARD_TOTAL_BYTES);
}

#[test]
fn a_removed_frame_s_requests_are_never_told() {
    let (mut page, asked) = page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval(
        "globalThis.frame = document.body.appendChild(document.createElement('iframe')); \
         frame.contentWindow.focus(); \
         told('read', frame.contentWindow.navigator.clipboard.readText()); 0",
    );
    let Asked::Read {
        request_id, frame, ..
    } = asked.borrow()[0]
    else {
        panic!("a read");
    };
    let main = page.engine.main_token();
    assert_ne!(frame, main);
    // Nor by what another frame is told.
    page.engine
        .handle_clipboard_text(root, request_id, main, ClipboardReadResult::Denied);
    assert_eq!(log(&mut page), "");
    page.eval("frame.remove(); 0");
    page.engine
        .handle_clipboard_text(root, request_id, frame, ClipboardReadResult::Denied);
    assert_eq!(log(&mut page), "");
}

/// Where no browser is.
#[test]
fn with_nobody_to_ask_they_are_refused() {
    let mut page = Page::new("https://a.test/");
    page.engine.set_page_focused(true);
    page.eval(HELPERS);
    page.eval(
        "told('read', navigator.clipboard.readText()); told('write', navigator.clipboard.writeText('a')); 0",
    );
    assert_eq!(
        log(&mut page),
        "read NotAllowedError: Failed to execute 'readText' on 'Clipboard': Read permission denied.; \
         write NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied."
    );
}
