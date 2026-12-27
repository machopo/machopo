//! `alert()`, `confirm()` and `prompt()`: what the host is asked, what
//! script gets of the answer, and when the host isn't asked.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameClient, FrameId, LocalFrameToken,
    ScriptEngine,
};
use dom_js::V8Engine;
use protocol::renderer::{JavaScriptDialog, JavaScriptDialogReply, JavaScriptDialogType};
use protocol::sandbox::SandboxFlags;

const URL: &str = "https://example.test/page";

/// A host that answers each dialog with the next of `replies` (canceled
/// once there is none), keeping what it was asked.
#[derive(Clone, Default)]
struct Dialogs {
    asked: Rc<RefCell<Vec<(LocalFrameToken, JavaScriptDialog)>>>,
    replies: Rc<RefCell<VecDeque<JavaScriptDialogReply>>>,
}

impl Dialogs {
    fn reply(&self, reply: JavaScriptDialogReply) {
        self.replies.borrow_mut().push_back(reply);
    }

    fn accept(&self, user_input: &str) {
        self.reply(JavaScriptDialogReply::Accepted {
            user_input: protocol::bounded_dialog_text(user_input),
        });
    }

    /// Each dialog since the last ask, as `kind:message` (`prompt`'s
    /// `:default` after).
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.borrow_mut())
            .into_iter()
            .map(|(_, dialog)| {
                let message = dialog.message.as_str();
                match &dialog.kind {
                    JavaScriptDialogType::Alert => format!("alert:{message}"),
                    JavaScriptDialogType::Confirm => format!("confirm:{message}"),
                    JavaScriptDialogType::Prompt { default_value } => {
                        format!("prompt:{message}:{}", default_value.as_str())
                    }
                }
            })
            .collect()
    }
}

impl FrameClient for Dialogs {
    fn title_changed(&mut self, _: &str) {}
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: dom::NodeId) {}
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

    fn run_modal_dialog(
        &mut self,
        frame: LocalFrameToken,
        dialog: JavaScriptDialog,
    ) -> JavaScriptDialogReply {
        self.asked.borrow_mut().push((frame, dialog));
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or(JavaScriptDialogReply::Canceled)
    }
}

/// An engine with one local root, its host `Dialogs`, sandboxed with
/// `sandbox`.
fn page(sandbox: SandboxFlags) -> (V8Engine, FrameId, LocalFrameToken, Dialogs) {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    let dialogs = Dialogs::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(dialogs.clone())),
            ..Default::default()
        });
    engine
        .create_sandboxed_window(root, URL, Instant::now(), sandbox, false, true, true, None)
        .unwrap();
    (engine, root, token, dialogs)
}

fn run(engine: &mut V8Engine, frame: FrameId, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url: URL,
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.perform_microtask_checkpoint();
}

fn eval(engine: &mut V8Engine, root: FrameId, expr: &str) -> String {
    run(
        engine,
        root,
        &format!("testRunner.reportHarnessResults(String({expr}))"),
    );
    engine
        .local_root(root)
        .unwrap()
        .take_harness_results()
        .expect("reported")
}

/// The console's messages, as `Source Level line: text`.
fn notes(engine: &mut V8Engine) -> Vec<String> {
    engine
        .dom_mut()
        .take_console_notes()
        .into_iter()
        .map(|note| {
            format!(
                "{:?} {:?} {:?}: {}",
                note.source, note.level, note.line, note.text
            )
        })
        .collect()
}

/// Each asks its host, of the frame whose window it is, and gives script
/// what the user answered.
#[test]
fn each_asks_and_returns_the_answer() {
    let (mut engine, root, token, dialogs) = page(SandboxFlags::NONE);
    dialogs.accept("");
    dialogs.accept("");
    dialogs.accept("me");
    assert_eq!(eval(&mut engine, root, "alert('saved')"), "undefined");
    assert_eq!(eval(&mut engine, root, "confirm('sure?')"), "true");
    assert_eq!(eval(&mut engine, root, "prompt('who?', 'you')"), "me");
    assert!(
        dialogs
            .asked
            .borrow()
            .iter()
            .all(|(frame, _)| *frame == token)
    );
    assert_eq!(
        dialogs.take(),
        ["alert:saved", "confirm:sure?", "prompt:who?:you"]
    );
    // Canceled.
    assert_eq!(eval(&mut engine, root, "alert('saved')"), "undefined");
    assert_eq!(eval(&mut engine, root, "confirm('sure?')"), "false");
    assert_eq!(
        eval(&mut engine, root, "prompt('who?', 'you') === null"),
        "true"
    );
    // OK with nothing entered isn't Cancel.
    dialogs.accept("");
    assert_eq!(eval(&mut engine, root, "prompt('who?') === ''"), "true");
    assert_eq!(notes(&mut engine), Vec::<String>::new());
}

/// WebIDL's arguments: `alert()` is a form of its own (`alert(undefined)`
/// says "undefined"), the others' are optional, empty if undefined.
#[test]
fn the_arguments_are_webidls() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::NONE);
    run(
        &mut engine,
        root,
        "alert(); alert(undefined); alert(null); alert({ toString: () => 'object' });
         confirm(); confirm(undefined); confirm(null);
         prompt(); prompt(undefined, undefined); prompt(null, null); prompt('a', 7);",
    );
    assert_eq!(
        dialogs.take(),
        [
            "alert:",
            "alert:undefined",
            "alert:null",
            "alert:object",
            "confirm:",
            "confirm:",
            "confirm:null",
            "prompt::",
            "prompt::",
            "prompt:null:null",
            "prompt:a:7",
        ]
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "[alert.length, confirm.length, prompt.length]"
        ),
        "0,0,0"
    );
    // An argument that throws asks nothing.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(() => { try { alert({ toString() { throw 'no'; } }); } catch (e) { return e; } })()"
        ),
        "no"
    );
    assert_eq!(dialogs.take(), Vec::<String>::new());
}

/// A page may say more than any dialog shows: what is past the limit is cut
/// off, of `prompt()`'s default too, never inside a character.
#[test]
fn what_is_past_the_limit_is_cut_off() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::NONE);
    run(
        &mut engine,
        root,
        "alert('x'.repeat(20000)); prompt('m'.repeat(10240), 'y'.repeat(10239) + '\u{1F600}');",
    );
    let asked = std::mem::take(&mut *dialogs.asked.borrow_mut());
    let [(_, alert), (_, prompt)] = asked.as_slice() else {
        panic!("two dialogs: {asked:?}");
    };
    assert_eq!(alert.message.as_str(), "x".repeat(10240));
    assert_eq!(prompt.message.as_str(), "m".repeat(10240));
    let JavaScriptDialogType::Prompt { default_value } = &prompt.kind else {
        panic!("a prompt: {prompt:?}");
    };
    assert_eq!(default_value.as_str(), "y".repeat(10239));
}

/// Sandboxed without `allow-modals`, a document opens none, and the console
/// is told, at the line that asked.
#[test]
fn a_document_sandboxed_without_allow_modals_opens_none() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::MODALS);
    dialogs.accept("no");
    assert_eq!(
        eval(
            &mut engine,
            root,
            "[alert('a'), confirm('b'), prompt('c') === null]"
        ),
        ",false,true"
    );
    assert_eq!(dialogs.take(), Vec::<String>::new());
    let ignored = |name| {
        format!(
            "Security Error Some(0): Ignored call to '{name}()'. The document is sandboxed, \
             and the 'allow-modals' keyword is not set."
        )
    };
    assert_eq!(
        notes(&mut engine),
        [ignored("alert"), ignored("confirm"), ignored("prompt")]
    );
}

/// A child frame of `root`, its document `url`'s, sandboxed as its iframe
/// was made: the frame, and in `root`'s script `f` its iframe.
fn child(engine: &mut V8Engine, root: FrameId) -> FrameId {
    run(
        engine,
        root,
        "var log = [];
         if (!document.documentElement) document.append(document.createElement('html'));
         var f = document.documentElement.appendChild(document.createElement('iframe'));",
    );
    let frame = *engine.child_frames(root).last().expect("made");
    engine
        .create_window(frame, "https://example.test/child", Instant::now())
        .expect("its frame");
    frame
}

/// None opens from a page as a document of it is told it goes, whichever of
/// its frames asks; the console says which event it was. Before and after,
/// they do.
#[test]
fn none_opens_as_a_document_of_the_page_goes() {
    let (mut engine, root, token, dialogs) = page(SandboxFlags::NONE);
    let frame = child(&mut engine, root);
    run(
        &mut engine,
        root,
        "var w = f.contentWindow;
         w.addEventListener('pagehide', () => { w.alert('bye'); confirm(); });
         w.addEventListener('unload', () => { log.push(w.prompt('why?')); });
         w.alert('before');",
    );
    assert_ne!(
        dialogs.asked.borrow()[0].0,
        token,
        "the frame's, not its root's"
    );
    assert_eq!(dialogs.take(), ["alert:before"]);
    notes(&mut engine);
    dialogs.accept("no");
    engine.unload_document(frame);
    assert_eq!(dialogs.take(), Vec::<String>::new());
    assert_eq!(
        notes(&mut engine),
        [
            "Other Error Some(1): Blocked alert('bye') during pagehide.",
            "Other Error Some(1): Blocked confirm during pagehide.",
            "Other Error Some(2): Blocked prompt('why?') during unload.",
        ]
    );
    assert_eq!(eval(&mut engine, root, "log[0] === null"), "true");
    run(&mut engine, root, "alert('after')");
    assert_eq!(dialogs.take(), ["alert:after"]);
}

/// Another page's document going doesn't keep this one's from opening.
#[test]
fn another_page_going_blocks_nothing() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::NONE);
    let other = engine.create_page();
    let token = dom_api::new_frame_token();
    let other_root = engine.create_local_root(other, token, DevToolsFrameToken(token.0));
    let going = engine
        .create_window(other_root, URL, Instant::now())
        .expect("a window");
    engine.dom_mut().mutate(|cx| {
        cx.set_dismissal_event(going.get(cx.gc), Some(dom::names::event::PAGEHIDE));
    });
    run(&mut engine, root, "alert('here')");
    assert_eq!(dialogs.take(), ["alert:here"]);
    // Its own would be.
    let blocked = engine.dom_mut().read(|cx| {
        let frame = cx.frame(other_root.0).expect("its frame");
        cx.page_dismissal_event(cx.frame_page(frame).expect("its page"))
    });
    assert_eq!(blocked, Some(dom::names::event::PAGEHIDE));
}

/// The window of a frame that has gone opens none, and nothing is told.
#[test]
fn a_window_no_frame_shows_opens_none() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::NONE);
    child(&mut engine, root);
    run(
        &mut engine,
        root,
        "var gone = f.contentWindow; f.remove(); log.push(gone.confirm('there?'));",
    );
    dialogs.accept("");
    assert_eq!(
        eval(
            &mut engine,
            root,
            "[gone.alert('a'), gone.confirm('b'), gone.prompt('c') === null]"
        ),
        ",false,true"
    );
    assert_eq!(dialogs.take(), Vec::<String>::new());
    assert_eq!(notes(&mut engine), Vec::<String>::new());
}

/// In a microtask script waits as anywhere, and what is queued after runs
/// once the dialog is closed.
#[test]
fn a_microtask_waits_as_anywhere() {
    let (mut engine, root, _, dialogs) = page(SandboxFlags::NONE);
    dialogs.accept("");
    run(
        &mut engine,
        root,
        "var log = [];
         Promise.resolve().then(() => log.push(confirm('in a microtask')));
         Promise.resolve().then(() => log.push('after'));
         log.push('sync');",
    );
    assert_eq!(eval(&mut engine, root, "log.join()"), "sync,true,after");
    assert_eq!(dialogs.take(), ["confirm:in a microtask"]);
}
