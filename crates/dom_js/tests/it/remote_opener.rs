//! A window's `opener` across processes: the proxy of the frame that opened
//! a popup whose document is here, the proxy a main frame leaves behind as
//! its document goes to another process, and the one it takes the place of
//! as its document comes to this one.

use std::time::Instant;

use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameId, FrameReplicationState, FrameToken,
    LocalFrameToken, PageId, RemoteFrameInit, RemoteFrameToken, ReplicatedOrigin, SandboxFlags,
    ScriptEngine,
};
use dom_js::V8Engine;

fn eval(engine: &mut V8Engine, frame: FrameId, expr: &str) -> String {
    let source = format!(
        "testRunner.reportHarnessResults((() => {{ try {{ return String({expr}) }} catch (e) {{ return 'threw ' + e.name }} }})())"
    );
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source: &source,
            url: "https://b.test/frame",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
        },
    );
    engine.perform_microtask_checkpoint();
    engine.take_harness_results().expect("reported")
}

fn replication(name: &str, host: &str) -> FrameReplicationState {
    FrameReplicationState {
        name: name.to_owned(),
        origin: ReplicatedOrigin::Tuple {
            scheme: "https".to_owned(),
            host: host.to_owned(),
            port: 443,
        },
        sandbox: SandboxFlags::NONE,
    }
}

fn init(page: PageId, token: RemoteFrameToken, name: &str) -> RemoteFrameInit {
    RemoteFrameInit {
        token,
        devtools_token: DevToolsFrameToken(token.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: replication(name, "a.test"),
    }
}

/// A main frame of a page of its own, its document at `url` committed:
/// its local root and its token.
fn main_frame(
    engine: &mut V8Engine,
    url: &str,
    opener: Option<FrameToken>,
    replaces: Option<RemoteFrameToken>,
) -> (FrameId, LocalFrameToken, PageId) {
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, replication("", "b.test"), replaces);
    if opener.is_some() {
        engine.set_frame_opener(FrameToken::Local(token), opener);
    }
    engine
        .create_window(root, url, Instant::now())
        .expect("a window");
    (root, token, page)
}

const OPENER: RemoteFrameToken = RemoteFrameToken([0x40; 16]);
const GRAND: RemoteFrameToken = RemoteFrameToken([0x50; 16]);

#[test]
fn a_popups_opener_is_the_proxy_of_the_frame_that_opened_it() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    engine.create_remote_frame(init(page, OPENER, "opener"));
    let (popup, token, _) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Remote(OPENER)),
        None,
    );
    assert_eq!(eval(&mut engine, popup, "opener !== null"), "true");
    assert_eq!(eval(&mut engine, popup, "opener === opener"), "true");
    assert_eq!(eval(&mut engine, popup, "opener !== window"), "true");
    assert_eq!(eval(&mut engine, popup, "opener.closed"), "false");
    assert_eq!(eval(&mut engine, popup, "opener.top === opener"), "true");
    assert_eq!(
        eval(&mut engine, popup, "opener.document"),
        "threw SecurityError"
    );
    // The proxy's own opener, as the browser tells of it.
    assert_eq!(eval(&mut engine, popup, "opener.opener"), "null");
    engine.create_remote_frame(init(page, GRAND, "grand"));
    engine.set_frame_opener(FrameToken::Remote(OPENER), Some(FrameToken::Remote(GRAND)));
    assert_eq!(
        eval(
            &mut engine,
            popup,
            "opener.opener !== null && opener.opener !== opener && opener.opener === opener.opener"
        ),
        "true"
    );
    // A frame of this process that opened it: its own window.
    engine.set_frame_opener(FrameToken::Remote(OPENER), Some(FrameToken::Local(token)));
    assert_eq!(eval(&mut engine, popup, "opener.opener === window"), "true");
    engine.set_frame_opener(FrameToken::Remote(OPENER), None);
    assert_eq!(eval(&mut engine, popup, "opener.opener"), "null");
    // Disowned by the browser's word, once the document has committed.
    assert_eq!(
        eval(&mut engine, popup, "(globalThis.held = opener, 0)"),
        "0"
    );
    engine.set_frame_opener(FrameToken::Local(token), None);
    assert_eq!(eval(&mut engine, popup, "opener"), "null");
    engine.set_frame_opener(FrameToken::Local(token), Some(FrameToken::Remote(OPENER)));
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    // The opener's frame is no more.
    engine.delete_remote_frame(OPENER);
    assert_eq!(eval(&mut engine, popup, "opener"), "null");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "true");
}

#[test]
fn a_main_frame_whose_document_leaves_is_the_same_window_to_what_it_opened() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let (opener, opener_token, opener_page) =
        main_frame(&mut engine, "https://b.test/opener", None, None);
    let (popup, popup_token, _) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Local(opener_token)),
        None,
    );
    assert_eq!(eval(&mut engine, opener, "(window.mark = 3, 0)"), "0");
    assert_eq!(
        eval(&mut engine, popup, "(globalThis.held = opener, held.mark)"),
        "3"
    );
    // The opener's document goes to another process: its window, to the
    // popup, is the same object, now another origin's.
    drop(engine.swap_local_root_to_remote(opener, init(opener_page, OPENER, "")));
    assert!(!engine.has_local_root(opener));
    assert!(engine.remote_frame_info(OPENER).is_some());
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "false");
    assert_eq!(eval(&mut engine, popup, "held.mark"), "threw SecurityError");
    assert_eq!(
        eval(&mut engine, popup, "held.document"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, popup, "held.top === held"), "true");
    // And comes back: a local root that takes the proxy's place.
    let (back, ..) = main_frame(&mut engine, "https://b.test/back", None, Some(OPENER));
    assert!(engine.remote_frame_info(OPENER).is_none());
    assert_eq!(eval(&mut engine, back, "(window.mark = 9, 0)"), "0");
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    assert_eq!(eval(&mut engine, popup, "held.mark"), "9");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "false");
    let _ = popup_token;
}

#[test]
fn a_popup_whose_document_leaves_is_the_same_window_to_its_opener() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let (opener, opener_token, _) = main_frame(&mut engine, "https://b.test/opener", None, None);
    let (popup, popup_token, popup_page) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Local(opener_token)),
        None,
    );
    // The opener holds the popup's window (as `window.open` gives it).
    assert_eq!(
        eval(
            &mut engine,
            popup,
            "(opener.popup = window, window.mark = 5, 0)"
        ),
        "0"
    );
    assert_eq!(eval(&mut engine, opener, "popup.mark"), "5");
    let mut gone = init(popup_page, GRAND, "");
    gone.replication = replication("named", "c.test");
    drop(engine.swap_local_root_to_remote(popup, gone));
    engine.set_frame_opener(
        FrameToken::Remote(GRAND),
        Some(FrameToken::Local(opener_token)),
    );
    assert_eq!(eval(&mut engine, opener, "popup.closed"), "false");
    assert_eq!(
        eval(&mut engine, opener, "popup.mark"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, opener, "popup.opener === window"), "true");
    assert_eq!(eval(&mut engine, opener, "popup.length"), "0");
    // The popup closes: the browser deletes its proxy.
    engine.delete_remote_frame(GRAND);
    assert_eq!(eval(&mut engine, opener, "popup.closed"), "true");
    assert_eq!(eval(&mut engine, opener, "popup.opener"), "null");
    let _ = popup_token;
}
