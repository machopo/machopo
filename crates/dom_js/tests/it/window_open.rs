//! `window.open()`, `window.opener`, `window.name`, per-local-root testharness
//! isolation, initial `about:blank` title syncing, and child-frame layout
//! replay before a layout attaches.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom::{FrameNavigation, NodeId};
use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FetchOrigin, FrameClient, FrameId,
    FrameLayout, LoadSink, LocalFrameToken, LocalRootHostBundle, NewWindow, NewWindowAsked,
    OpenedPage, ScriptEngine,
};
use dom_js::V8Engine;
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};
use protocol::sandbox::SandboxFlags;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedOpen {
    opener: LocalFrameToken,
    url: String,
    name: String,
    user_gesture: bool,
    noopener: bool,
    form_submission: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct RecordedNav {
    frame: Option<LocalFrameToken>,
    initiator: Option<LocalFrameToken>,
    navigation: FrameNavigation,
}

#[derive(Clone, Copy)]
enum OpenMode {
    Allow,
    Block,
    Ignore,
}

struct NullLoadSink;

impl LoadSink for NullLoadSink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn start_image_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_script_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &dom::ScriptRequest,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

#[derive(Clone)]
struct WindowOpener {
    mode: Rc<Cell<OpenMode>>,
    opens: Rc<RefCell<Vec<RecordedOpen>>>,
    navigations: Rc<RefCell<Vec<RecordedNav>>>,
    opened_tokens: Rc<RefCell<Vec<LocalFrameToken>>>,
    titles: Rc<RefCell<Vec<String>>>,
    /// Whether each child frame made was script's.
    by_script: Rc<RefCell<Vec<bool>>>,
}

impl WindowOpener {
    fn new(mode: OpenMode) -> Self {
        Self {
            mode: Rc::new(Cell::new(mode)),
            opens: Rc::default(),
            navigations: Rc::default(),
            opened_tokens: Rc::default(),
            titles: Rc::default(),
            by_script: Rc::default(),
        }
    }

    fn set_mode(&self, mode: OpenMode) {
        self.mode.set(mode);
    }

    fn take_opens(&self) -> Vec<RecordedOpen> {
        std::mem::take(&mut *self.opens.borrow_mut())
    }

    fn take_navigations(&self) -> Vec<RecordedNav> {
        std::mem::take(&mut *self.navigations.borrow_mut())
    }

    fn take_titles(&self) -> Vec<String> {
        std::mem::take(&mut *self.titles.borrow_mut())
    }

    fn opened_tokens(&self) -> Vec<LocalFrameToken> {
        self.opened_tokens.borrow().clone()
    }
}

impl FrameClient for WindowOpener {
    fn title_changed(&mut self, title: &str) {
        self.titles.borrow_mut().push(title.to_owned());
    }

    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        self.by_script.borrow_mut().push(made.created_by_script);
    }

    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}

    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        self.navigations.borrow_mut().push(RecordedNav {
            frame: asked.frame,
            initiator: asked.initiator,
            navigation: asked.navigation.clone(),
        });
        None
    }

    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn create_new_window(&mut self, asked: &NewWindowAsked<'_>) -> NewWindow {
        self.opens.borrow_mut().push(RecordedOpen {
            opener: asked.opener,
            url: asked.url.to_owned(),
            name: asked.name.to_owned(),
            user_gesture: asked.user_gesture,
            noopener: asked.noopener,
            form_submission: asked.form_submission,
        });
        match self.mode.get() {
            OpenMode::Block => NewWindow::Blocked,
            OpenMode::Ignore => NewWindow::Ignored,
            OpenMode::Allow if asked.noopener => NewWindow::Ignored,
            OpenMode::Allow => {
                let local_token = dom_api::new_frame_token();
                let devtools_token = DevToolsFrameToken(local_token.0);
                self.opened_tokens.borrow_mut().push(local_token);
                NewWindow::Opened(Box::new(OpenedPage {
                    local_token,
                    devtools_token,
                    hosts: LocalRootHostBundle {
                        frame_client: Some(Box::new(self.clone())),
                        load_sink: Some(Box::new(NullLoadSink)),
                        input_monitor: None,
                    },
                    initial_loader: Some(99),
                    focused: true,
                    hidden: false,
                }))
            }
        }
    }
}

/// A workers' host that numbers its workers from 1 and keeps the ones it
/// was told to terminate.
#[derive(Clone, Default)]
struct EndedWorkers {
    started: Rc<Cell<u64>>,
    ended: Rc<RefCell<Vec<u64>>>,
}

impl dom_api::WorkerHost for EndedWorkers {
    fn start_worker(&self, _: dom_api::WorkerStart) -> u64 {
        let id = self
            .started
            .get()
            .checked_add(1)
            .expect("a test's few workers");
        self.started.set(id);
        id
    }

    fn refuse_worker(&self) -> u64 {
        unreachable!("no policy refuses a worker here")
    }

    fn post_to_worker(&self, _: u64, _: dom::SerializedMessage) {}

    fn terminate_worker(&self, id: u64) {
        self.ended.borrow_mut().push(id);
    }
}

fn setup(url: &str, mode: OpenMode) -> (V8Engine, FrameId, LocalFrameToken, WindowOpener) {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    let client = WindowOpener::new(mode);
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    engine
        .create_window(root, url, Instant::now())
        .expect("window created");
    (engine, root, token, client)
}

fn run(engine: &mut V8Engine, frame: FrameId, url: &str, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url,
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

fn eval_in(engine: &mut V8Engine, root: FrameId, url: &str, expr: &str) -> String {
    run(
        engine,
        root,
        url,
        &format!("testRunner.reportHarnessResults(String({expr}))"),
    );
    engine
        .local_root(root)
        .unwrap()
        .take_harness_results()
        .expect("reported")
}

#[test]
fn window_open_features_tokenizer_handles_noopener_noreferrer_and_booleans() {
    let (mut engine, root, _, client) = setup("https://example.test/page", OpenMode::Allow);
    let cases = [
        ("", false, "object"),
        ("width=400,height=300", false, "object"),
        ("noopener", true, "null"),
        ("NOOPENER", true, "null"),
        ("noreferrer", true, "null"),
        ("width=400,noopener=1", true, "null"),
        ("noopener=yes", true, "null"),
        ("noopener=0", false, "object"),
        ("noopener=no", false, "object"),
        ("noopener=0,noreferrer=1", true, "null"),
    ];
    for (features, expected_noopener, expected_return) in cases {
        let got = eval_in(
            &mut engine,
            root,
            "https://example.test/page",
            &format!(
                "(() => {{ const w = window.open('/sub', '', '{features}'); return w === null ? 'null' : typeof w; }})()"
            ),
        );
        assert_eq!(got, expected_return, "features={features:?}");
        let opens = client.take_opens();
        assert_eq!(opens.len(), 1, "features={features:?}");
        assert_eq!(
            opens[0].noopener, expected_noopener,
            "features={features:?}"
        );
        let _ = client.take_navigations();
    }
}

/// A new window's initial `about:blank` has its opener's cross-origin
/// isolated capability, and `SharedArrayBuffer` with it alone.
#[test]
fn a_new_windows_initial_about_blank_has_its_openers_capability() {
    for isolated in [true, false] {
        let url = "https://example.test/dir/page";
        let (mut engine, root, _, _) = setup(url, OpenMode::Allow);
        engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                isolated,
                dom_api::is_url_potentially_trustworthy(url),
                true,
                None,
            )
            .expect("the opener's window");
        let result = eval_in(
            &mut engine,
            root,
            url,
            "(() => { const w = window.open(); \
             return [w.crossOriginIsolated, typeof w.SharedArrayBuffer].join('|'); })()",
        );
        let expected = if isolated {
            "true|function"
        } else {
            "false|undefined"
        };
        assert_eq!(result, expected);
    }
}

/// A window script opens is of its new page: visible as the host made
/// it, where a document of no page is hidden.
#[test]
fn an_opened_windows_document_is_of_its_new_page() {
    let url = "https://example.test/dir/page";
    let (mut engine, root, _, _) = setup(url, OpenMode::Allow);
    assert_eq!(
        eval_in(
            &mut engine,
            root,
            url,
            "(() => { const w = window.open(); \
             return [w.document.visibilityState, w.document.hidden].join('|'); })()",
        ),
        "visible|false"
    );
}

/// A name is looked for among the pages of the opener's browsing context
/// group alone: a window of that name in a page that isn't related is not
/// found, and a new one is asked for.
#[test]
fn a_named_window_of_an_unrelated_page_is_not_found() {
    let url = "https://example.test/opener";
    let (mut engine, opener_root, _, client) = setup(url, OpenMode::Allow);
    // Another page, not opened from this one, its window named.
    let other_page = engine.create_page();
    let other_token = dom_api::new_frame_token();
    let other_root =
        engine.create_local_root(other_page, other_token, DevToolsFrameToken(other_token.0));
    engine
        .create_window(other_root, "https://example.test/other", Instant::now())
        .expect("window created");
    run(
        &mut engine,
        other_root,
        "https://example.test/other",
        "window.name = 'lonely';",
    );
    let doc = engine.local_root(opener_root).unwrap().document().unwrap();
    engine.dom_mut().mutate(|cx| {
        let w = cx.window_of(doc.get(cx.gc)).expect("window");
        cx.notify_activation(w);
    });
    run(
        &mut engine,
        opener_root,
        url,
        "window.open('/next', 'lonely');",
    );
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1, "not found: a new window is asked for");
    assert_eq!(opens[0].name, "lonely");
}

#[test]
fn window_open_rejects_invalid_url_with_syntax_error_without_calling_host() {
    let (mut engine, root, _, client) = setup("https://example.test/page", OpenMode::Allow);
    let err = eval_in(
        &mut engine,
        root,
        "https://example.test/page",
        "(() => { try { window.open('http://[::1'); return 'ok'; } catch (e) { return e.name; } })()",
    );
    assert_eq!(err, "SyntaxError");
    assert!(client.take_opens().is_empty());
}

#[test]
fn window_open_about_blank_stays_in_place_with_quirks_skeleton_and_same_origin() {
    let (mut engine, root, opener_token, client) =
        setup("https://example.test/dir/page", OpenMode::Allow);
    for call in [
        "window.open()",
        "window.open('')",
        "window.open('about:blank')",
        "window.open('about:blank?q=1#frag')",
    ] {
        let result = eval_in(
            &mut engine,
            root,
            "https://example.test/dir/page",
            &format!(
                "(() => {{ \
                 const w = {call}; \
                 w.document.body.textContent = 'hello'; \
                 return [w.opener === window, w.document.compatMode, w.document.documentElement.tagName, !!w.document.head, w.document.body.textContent, w.location.href].join('|'); \
                 }})()"
            ),
        );
        assert_eq!(
            result, "true|BackCompat|HTML|true|hello|about:blank",
            "{call}"
        );
        let opens = client.take_opens();
        assert_eq!(opens.len(), 1);
        assert_eq!(opens[0].opener, opener_token);
        assert!(
            client.take_navigations().is_empty(),
            "{call} must stay in place without sending BeginNavigation"
        );
    }
}

#[test]
fn window_open_with_url_sends_navigation_initiated_by_opener() {
    let (mut engine, root, opener_token, client) =
        setup("https://example.test/dir/page", OpenMode::Allow);
    let name = eval_in(
        &mut engine,
        root,
        "https://example.test/dir/page",
        "(() => { const w = window.open('next.html', 'popup_name'); return w.name; })()",
    );
    assert_eq!(name, "popup_name");
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].url, "https://example.test/dir/next.html");
    assert_eq!(opens[0].name, "popup_name");
    let opened_token = *client.opened_tokens().last().unwrap();
    let navs = client.take_navigations();
    assert_eq!(
        navs,
        vec![RecordedNav {
            frame: Some(opened_token),
            initiator: Some(opener_token),
            navigation: FrameNavigation::To {
                url: "https://example.test/dir/next.html".to_owned(),
                replace: false,
                form_submission: false,
            },
        }]
    );
}

/// A new window to a `javascript:` URL its opener's policy refuses stays
/// at its initial `about:blank`: no navigation is asked for.
#[test]
fn window_open_to_a_javascript_url_its_openers_policy_refuses_goes_nowhere() {
    let (mut engine, root, _, client) = setup("https://example.test/dir/page", OpenMode::Allow);
    run(
        &mut engine,
        root,
        "https://example.test/dir/page",
        "var h = document.appendChild(document.createElement('html'))            .appendChild(document.createElement('head'));          var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy';          m.content = \"script-src 'none'\"; h.appendChild(m);          window.open('javascript:1'); window.open('next.html');",
    );
    let navs = client.take_navigations();
    assert_eq!(navs.len(), 1, "{navs:?}");
    assert!(matches!(
        &navs[0].navigation,
        FrameNavigation::To { url, .. } if url == "https://example.test/dir/next.html"
    ));
}

/// `document.open()` called with three arguments is `window.open()` of
/// the document's window (the argument count picks it, an `undefined`
/// one too); with fewer it opens the document. A document that isn't
/// fully active (it has no window, or its frame is gone) throws.
#[test]
fn document_open_with_three_arguments_is_window_open() {
    let url = "https://example.test/dir/page";
    let (mut engine, root, opener_token, client) = setup(url, OpenMode::Allow);
    let result = eval_in(
        &mut engine,
        root,
        url,
        "(() => { document.appendChild(document.createElement('html')); \
         const w = document.open('next.html', 'popup_name', ''); \
         return [w === document, w.name, w.opener === window, document.lastChild.localName].join('|'); })()",
    );
    assert_eq!(result, "false|popup_name|true|html");
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].opener, opener_token);
    assert_eq!(opens[0].url, "https://example.test/dir/next.html");
    assert_eq!(opens[0].name, "popup_name");
    assert!(!opens[0].noopener);
    assert!(!opens[0].form_submission, "script's, not a form's");

    let result = eval_in(
        &mut engine,
        root,
        url,
        "String(document.open('next.html', 'quiet', 'noopener'))",
    );
    assert_eq!(result, "null");
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].name, "quiet");
    assert!(opens[0].noopener);

    let result = eval_in(
        &mut engine,
        root,
        url,
        "document.open('next.html', 'third', undefined) !== document",
    );
    assert_eq!(result, "true");
    assert_eq!(client.take_opens().len(), 1);

    // No window, and a frame gone: nothing is asked of the host.
    let result = eval_in(
        &mut engine,
        root,
        url,
        "(() => { const name = (doc) => { try { doc.open('next.html', '', ''); return 'ok'; } \
           catch (e) { return e.name; } }; \
         const parsed = new DOMParser().parseFromString('', 'text/html'); \
         const f = document.documentElement.appendChild(document.createElement('iframe')); \
         const gone = f.contentDocument; f.remove(); \
         return [name(parsed), name(gone)].join('|'); })()",
    );
    assert_eq!(result, "InvalidAccessError|InvalidAccessError");
    assert!(client.take_opens().is_empty());

    // Two arguments open the document.
    let result = eval_in(
        &mut engine,
        root,
        url,
        "(() => { const d = document.open('next.html', 'replace'); \
         return [d === document, String(document.lastChild)].join('|'); })()",
    );
    assert_eq!(result, "true|null");
    assert!(client.take_opens().is_empty());
}

#[test]
fn window_open_consumes_transient_user_activation_unless_blocked() {
    let (mut engine, root, _, client) = setup("https://example.test/page", OpenMode::Block);
    let doc = engine.local_root(root).unwrap().document().unwrap();
    let activate = |engine: &mut V8Engine| {
        engine.dom_mut().mutate(|cx| {
            let win = cx.window_of(doc.get(cx.gc)).unwrap();
            cx.notify_activation(win);
        });
    };

    activate(&mut engine);
    let active_after_block = eval_in(
        &mut engine,
        root,
        "https://example.test/page",
        "(() => { const w = window.open(''); return `${w === null}|${navigator.userActivation.isActive}`; })()",
    );
    assert_eq!(active_after_block, "true|true");
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert!(opens[0].user_gesture);

    client.set_mode(OpenMode::Allow);
    let active_after_open = eval_in(
        &mut engine,
        root,
        "https://example.test/page",
        "(() => { const w = window.open(''); return `${w !== null}|${navigator.userActivation.isActive}`; })()",
    );
    assert_eq!(active_after_open, "true|false");

    activate(&mut engine);
    client.set_mode(OpenMode::Ignore);
    let active_after_ignore = eval_in(
        &mut engine,
        root,
        "https://example.test/page",
        "(() => { const w = window.open('/x', '', 'noopener'); return `${w === null}|${navigator.userActivation.isActive}`; })()",
    );
    assert_eq!(active_after_ignore, "true|false");
}

#[test]
fn window_opener_preserves_and_retargets_across_navigations_and_null_disowns() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener1", OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener1",
        "globalThis.pop = window.open(''); globalThis.tag = 'opener-1';",
    );
    let popup_token = client.opened_tokens()[0];
    let popup_root = engine.frame_of_token(popup_token).expect("popup frame");

    assert_eq!(
        eval_in(&mut engine, popup_root, "about:blank", "window.opener.tag"),
        "opener-1"
    );

    // Navigating popup preserves `opener`.
    engine
        .create_window(popup_root, "https://example.test/pop1", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop1",
            "window.opener.tag"
        ),
        "opener-1"
    );

    // Navigating opener retargets popup's `opener` to the opener's new Window.
    engine
        .create_window(opener_root, "https://example.test/opener2", Instant::now())
        .unwrap();
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener2",
        "globalThis.tag = 'opener-2';",
    );
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop1",
            "window.opener.tag"
        ),
        "opener-2"
    );
    // `dom::Window.opener` itself is retargeted to `opener2`'s `Window` rather
    // than pinning `opener1`'s discarded `Window` behind the reused global proxy.
    let opener2_doc = engine.local_root(opener_root).unwrap().document().unwrap();
    let popup_doc = engine.local_root(popup_root).unwrap().document().unwrap();
    engine.dom_mut().read(|cx| {
        let expected = cx.window_of(opener2_doc.get(cx.gc)).unwrap();
        let actual = cx
            .window_opener(cx.window_of(popup_doc.get(cx.gc)).unwrap())
            .expect("popup still has an opener");
        assert!(
            actual.ptr_eq(expected.into()),
            "popup's dom::Window.opener must point to the navigated opener Window"
        );
    });

    // Assigning a non-null value shadows `opener` on the current window via
    // `[Replaceable]` without disowning the browsing context's opener.
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop1",
            "(() => { window.opener = 42; return window.opener; })()"
        ),
        "42"
    );
    engine
        .create_window(popup_root, "https://example.test/pop2", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop2",
            "window.opener.tag"
        ),
        "opener-2"
    );

    // Assigning `null` disowns `opener` permanently (HTML §7.2.2), surviving
    // subsequent navigations.
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop2",
            "(() => { window.opener = null; return window.opener === null; })()"
        ),
        "true"
    );
    engine
        .create_window(popup_root, "https://example.test/pop3", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/pop3",
            "window.opener === null"
        ),
        "true"
    );
}

/// A new window's initial `about:blank` has the base URL of the document
/// that asked for it, as it was then: the entry realm's for
/// `window.open()` (not `this`'s), a link's document's. As Chrome, only
/// for no URL, `about:blank` or `about:srcdoc`: one that is to navigate
/// elsewhere has its own meanwhile, `about:blank`.
#[test]
fn a_new_windows_initial_about_blank_has_its_creators_base_url() {
    let opener_url = "https://example.test/dir/opener";
    let (mut engine, opener_root, _, client) = setup(opener_url, OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        opener_url,
        "document.append(document.createElement('html')); \
         globalThis.a = window.open(); globalThis.b = window.open('about:blank#x'); \
         globalThis.c = window.open('later'); globalThis.e = window.open('about:srcdoc'); \
         const base = document.createElement('base'); base.href = 'https://changed.test/'; \
         document.documentElement.append(base);",
    );
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            opener_url,
            "[a, b, c, e, window].map(w => w.document.baseURI).join(' ')"
        ),
        "https://example.test/dir/opener https://example.test/dir/opener about:blank \
         https://example.test/dir/opener https://changed.test/"
    );
    // What resolves against it in the popup does so as the opener's did.
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            opener_url,
            "(() => { const l = a.document.createElement('a'); l.href = 'x'; return l.href; })()"
        ),
        "https://example.test/dir/x"
    );

    // A child frame's script opening a window of its parent's: the
    // child's base URL, the entry realm's.
    run(
        &mut engine,
        opener_root,
        opener_url,
        "const f = document.createElement('iframe'); document.documentElement.append(f); \
         const b = f.contentDocument.createElement('base'); b.href = 'https://other.test/'; \
         f.contentDocument.documentElement.append(b);",
    );
    let child = engine.child_frames(opener_root)[0];
    run(
        &mut engine,
        child,
        "about:blank",
        "globalThis.d = parent.open('');",
    );
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            opener_url,
            "frames[0].d.document.baseURI + ' ' + (frames[0].d.opener === window)"
        ),
        "https://other.test/ true"
    );

    // A link's new window: its document's.
    run(
        &mut engine,
        opener_root,
        opener_url,
        "const l = document.createElement('a'); l.href = 'about:blank'; l.target = '_blank'; \
         l.rel = 'opener'; document.documentElement.append(l); l.click();",
    );
    let opened = client.opened_tokens();
    assert_eq!(opened.len(), 6);
    let linked = engine.frame_of_token(opened[5]).expect("the link's window");
    assert_eq!(
        eval_in(&mut engine, linked, "about:blank", "document.baseURI"),
        "https://changed.test/"
    );
}

/// A popup's first document of its opener's origin keeps the window its
/// initial `about:blank` had (HTML: an initial `about:blank` navigated to
/// a document of its origin keeps its window): what its opener put on it
/// (a property, `onload`) is still there, and the opener's handle is it;
/// the initial document's child frames go. A later document, one of
/// another origin, and `about:blank` get windows of their own.
#[test]
fn a_popups_first_document_of_its_openers_origin_keeps_its_window() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    let workers = EndedWorkers::default();
    engine.bind_thread_hosts(dom_api::MainThreadHostBundle {
        common: dom_api::CommonThreadHosts {
            worker_host: Some(Box::new(workers.clone())),
            ..Default::default()
        },
        ..Default::default()
    });
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "globalThis.pop = window.open(''); pop.mark = 'kept'; pop.onload = () => {}; \
         pop.document.body.appendChild(pop.document.createElement('iframe')); \
         new Worker('opener.js'); new pop.Worker('https://example.test/popup.js'); \
         new pop.frames[0].Worker('https://example.test/child.js');",
    );
    assert_eq!(workers.started.get(), 3);
    let popup_root = engine
        .frame_of_token(client.opened_tokens()[0])
        .expect("popup frame");
    assert_eq!(engine.child_frames(popup_root).len(), 1);
    let inner = engine.child_frames(popup_root)[0];
    assert!(engine.all_frames().contains(&inner));
    let first = "https://example.test/first";
    engine
        .create_window(popup_root, first, Instant::now())
        .unwrap();
    // The frames of the document before go with it, and its workers and
    // theirs end, as they do when a window isn't kept; the opener's run on.
    assert!(engine.child_frames(popup_root).is_empty());
    assert!(!engine.all_frames().contains(&inner));
    let mut ended = workers.ended.borrow().clone();
    ended.sort_unstable();
    assert_eq!(ended, [2, 3]);
    assert_eq!(
        eval_in(&mut engine, popup_root, first, "window.length"),
        "0"
    );
    assert_eq!(
        eval_in(&mut engine, popup_root, first, "window.mark"),
        "kept"
    );
    assert_eq!(
        eval_in(&mut engine, popup_root, first, "typeof window.onload"),
        "function"
    );
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            first,
            "window.opener.pop === window"
        ),
        "true"
    );
    assert_eq!(
        eval_in(&mut engine, popup_root, first, "document.URL"),
        first
    );
    let second = "https://example.test/second";
    engine
        .create_window(popup_root, second, Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(&mut engine, popup_root, second, "typeof window.mark"),
        "undefined"
    );

    for (index, url) in [(1, "https://other.test/"), (2, "about:blank")] {
        run(
            &mut engine,
            opener_root,
            "https://example.test/opener",
            "window.open('').mark = 'kept';",
        );
        let root = engine
            .frame_of_token(client.opened_tokens()[index])
            .expect("popup frame");
        engine.create_window(root, url, Instant::now()).unwrap();
        assert_eq!(
            eval_in(&mut engine, root, url, "typeof window.mark"),
            "undefined",
            "{url}"
        );
    }

    // An `about:blank` its opener navigated it to is of its opener's
    // origin, as its host commits it: its window stays.
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "window.open('').mark = 'kept';",
    );
    let root = engine
        .frame_of_token(client.opened_tokens()[3])
        .expect("popup frame");
    let opener_document = engine
        .local_root(opener_root)
        .unwrap()
        .document()
        .expect("the opener's document");
    engine
        .create_sandboxed_window(
            root,
            "about:blank",
            Instant::now(),
            SandboxFlags::NONE,
            false,
            true,
            true,
            Some(&opener_document),
        )
        .unwrap();
    assert_eq!(
        eval_in(&mut engine, root, "about:blank", "window.mark"),
        "kept"
    );
}

#[test]
fn window_name_persists_across_top_and_child_navigations_and_notifies_host() {
    let (mut engine, root, token, client) = setup("https://example.test/p1", OpenMode::Allow);
    assert_eq!(
        eval_in(&mut engine, root, "https://example.test/p1", "window.name"),
        ""
    );
    run(
        &mut engine,
        root,
        "https://example.test/p1",
        "window.name = 'main-win';",
    );
    assert_eq!(
        client.take_navigations(),
        vec![RecordedNav {
            frame: Some(token),
            initiator: Some(token),
            navigation: FrameNavigation::Name("main-win".to_owned()),
        }]
    );

    // Preserved across top-level navigation.
    engine
        .create_window(root, "https://example.test/p2", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(&mut engine, root, "https://example.test/p2", "window.name"),
        "main-win"
    );

    // Child iframe inherits its `name` attribute, persists across double
    // navigation, and reports `FrameNavigation::Name` when mutated.
    run(
        &mut engine,
        root,
        "https://example.test/p2",
        "const html = document.createElement('html'); \
         const body = document.createElement('body'); \
         const f = document.createElement('iframe'); \
         f.setAttribute('name', 'child-init'); \
         body.appendChild(f); html.appendChild(body); document.appendChild(html); \
         globalThis.frame = f;",
    );
    assert_eq!(
        eval_in(
            &mut engine,
            root,
            "https://example.test/p2",
            "frame.contentWindow.name"
        ),
        "child-init"
    );
    let child = engine.child_frames(root)[0];
    let child_token = engine.frame_token(child).expect("child token");
    engine
        .create_window(child, "https://example.test/c1", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            root,
            "https://example.test/p2",
            "frame.contentWindow.name"
        ),
        "child-init"
    );
    let _ = client.take_navigations();
    run(
        &mut engine,
        root,
        "https://example.test/p2",
        "frame.contentWindow.name = 'child-renamed';",
    );
    assert_eq!(
        client.take_navigations(),
        vec![RecordedNav {
            frame: Some(child_token),
            initiator: Some(child_token),
            navigation: FrameNavigation::Name("child-renamed".to_owned()),
        }]
    );
    engine
        .create_window(child, "https://example.test/c2", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            root,
            "https://example.test/p2",
            "frame.contentWindow.name"
        ),
        "child-renamed"
    );

    // `set_frame_name` seeds a fresh local root (process swap).
    let page2 = engine.create_page();
    let tok2 = dom_api::new_frame_token();
    let root2 = engine.create_local_root(page2, tok2, DevToolsFrameToken(tok2.0));
    engine
        .create_window(root2, "https://other.test/", Instant::now())
        .unwrap();
    engine.set_frame_name(root2, "swapped");
    assert_eq!(
        eval_in(&mut engine, root2, "https://other.test/", "window.name"),
        "swapped"
    );
}

#[test]
fn sandbox_without_allow_popups_blocks_window_open_without_calling_host() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    let client = WindowOpener::new(OpenMode::Allow);
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    engine
        .create_sandboxed_window(
            root,
            "https://example.test/sand",
            Instant::now(),
            SandboxFlags::POPUPS,
            false,
            true,
            true,
            None,
        )
        .unwrap();
    let got = eval_in(
        &mut engine,
        root,
        "https://example.test/sand",
        "window.open('https://example.test/next') === null",
    );
    assert_eq!(got, "true");
    assert!(client.take_opens().is_empty());
    let notes = engine.dom_mut().take_console_notes();
    assert!(notes.iter().any(|n| n.text.contains("allow-popups")));
}

#[test]
fn local_root_take_harness_results_isolates_siblings() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const w = window.open(''); \
         testRunner.reportHarnessResults('from-opener'); \
         w.testRunner.reportHarnessResults('from-popup');",
    );
    let popup_token = client.opened_tokens()[0];
    let popup_root = engine.frame_of_token(popup_token).expect("popup frame");

    assert_eq!(
        engine
            .local_root(popup_root)
            .unwrap()
            .take_harness_results(),
        Some("from-popup".to_owned())
    );
    assert_eq!(
        engine
            .local_root(popup_root)
            .unwrap()
            .take_harness_results(),
        None
    );
    assert_eq!(
        engine
            .local_root(opener_root)
            .unwrap()
            .take_harness_results(),
        Some("from-opener".to_owned())
    );
}

/// What a local root's test reported and nobody asked for goes with it.
#[test]
fn a_local_root_destroyed_takes_its_harness_results_with_it() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const w = window.open(''); \
         w.testRunner.reportHarnessResults('from-popup'); \
         testRunner.reportHarnessResults('from-opener');",
    );
    let popup_root = engine
        .frame_of_token(client.opened_tokens()[0])
        .expect("popup frame");
    drop(engine.destroy_local_root(popup_root));
    assert_eq!(
        engine.take_harness_results(),
        Some("from-opener".to_owned())
    );
    assert_eq!(engine.take_harness_results(), None);
}

struct RecordingLayout {
    children: Rc<RefCell<Vec<FrameId>>>,
}

impl FrameLayout for RecordingLayout {
    fn shows(&mut self, _: NodeId) -> bool {
        true
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: NodeId) -> Option<ElementBox> {
        None
    }
    fn client_rects(&self, _: NodeId) -> Vec<RectF> {
        Vec::new()
    }
    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(800.0, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(800.0, 600.0),
        }
    }
    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }
    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        None
    }
    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        None
    }
    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        Vec::new()
    }
    fn child_frame_created(
        &mut self,
        frame: FrameId,
        _: NodeId,
        _: NodeId,
        _: dom::NodeRoot,
        _: NodeId,
    ) {
        self.children.borrow_mut().push(frame);
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[test]
fn initial_about_blank_replays_child_iframes_on_layout_attach_and_syncs_title() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "globalThis.pop = window.open(''); \
         pop.document.title = 'Initial Pop'; \
         const f = pop.document.createElement('iframe'); \
         pop.document.body.appendChild(f);",
    );
    let popup_token = client.opened_tokens()[0];
    let popup_root = engine.frame_of_token(popup_token).expect("popup frame");
    let expected_child = engine.child_frames(popup_root)[0];

    // Attaching layout replays the child iframe created during `window.open`'s task.
    let replayed = Rc::new(RefCell::new(Vec::new()));
    engine
        .local_root(popup_root)
        .unwrap()
        .set_layout(Box::new(RecordingLayout {
            children: Rc::clone(&replayed),
        }));
    assert_eq!(*replayed.borrow(), vec![expected_child]);

    // `tell_title` reports title changes on initial `about:blank` without a `DocumentLoader`.
    engine.local_root(popup_root).unwrap().tell_title();
    assert_eq!(client.take_titles(), vec!["Initial Pop".to_owned()]);
    engine.local_root(popup_root).unwrap().tell_title();
    assert!(client.take_titles().is_empty());

    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "pop.document.title = '';",
    );
    engine.local_root(popup_root).unwrap().tell_title();
    assert_eq!(client.take_titles(), vec![String::new()]);
}

#[test]
fn window_close_and_closed_follow_script_closable_rules() {
    let (mut engine, opener_root, opener_token, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    let opener_page = engine.page_of(opener_root).expect("opener page");

    // 1. Child iframe cannot close itself and produces no warning.
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const html = document.createElement('html'); \
         const body = document.createElement('body'); \
         const f = document.createElement('iframe'); \
         body.appendChild(f); html.appendChild(body); document.appendChild(html); \
         f.contentWindow.close();",
    );
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            "https://example.test/opener",
            "document.querySelector('iframe').contentWindow.closed"
        ),
        "false"
    );
    assert!(
        !client
            .take_navigations()
            .iter()
            .any(|n| matches!(n.navigation, FrameNavigation::Close)),
        "iframe.close() must not emit FrameNavigation::Close"
    );
    assert!(
        engine.dom_mut().take_console_notes().is_empty(),
        "iframe.close() must stay silent"
    );

    // 2. Non-script-opened window with history.length > 1 refuses close() with a warning.
    engine.set_session_history(
        opener_page,
        dom::SessionHistory {
            index: 1,
            length: 2,
        },
    );
    let closed = eval_in(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "(() => { window.close(); return window.closed; })()",
    );
    assert_eq!(closed, "false");
    assert!(client.take_navigations().is_empty());
    let notes = engine.dom_mut().take_console_notes();
    assert!(
        notes
            .iter()
            .any(|n| n.text.contains("Scripts may close only the windows")),
        "expected script-closable warning, got {notes:?}"
    );

    // 3. Script-opened window may close even with history.length > 1; closed flips
    // immediately, repeated close() sends Close only once, and name targeting
    // skips the closing window immediately.
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "globalThis.pop = window.open('', 'greatname');",
    );
    let popup_token = client.opened_tokens()[0];
    let popup_root = engine.frame_of_token(popup_token).expect("popup frame");
    let popup_page = engine.page_of(popup_root).expect("popup page");
    engine.set_session_history(
        popup_page,
        dom::SessionHistory {
            index: 2,
            length: 3,
        },
    );
    let _ = client.take_navigations();

    let state = eval_in(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "(() => { \
            const before = pop.closed; \
            pop.close(); \
            const after = pop.closed; \
            pop.close(); \
            const next = window.open('', 'greatname'); \
            return `${before}|${after}|${next !== pop}`; \
         })()",
    );
    assert_eq!(state, "false|true|true");
    assert_eq!(
        client.take_navigations(),
        vec![RecordedNav {
            frame: Some(popup_token),
            initiator: Some(popup_token),
            navigation: FrameNavigation::Close,
        }]
    );

    // Navigating a closing browsing context preserves `window.closed === true`.
    engine
        .create_window(popup_root, "https://example.test/after", Instant::now())
        .unwrap();
    assert_eq!(
        eval_in(
            &mut engine,
            popup_root,
            "https://example.test/after",
            "window.closed"
        ),
        "true"
    );

    // 4. Non-script-opened window with history.length == 1 is script-closable.
    engine.set_session_history(
        opener_page,
        dom::SessionHistory {
            index: 0,
            length: 1,
        },
    );
    let _ = client.take_navigations();
    let closed = eval_in(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "(() => { window.close(); window.close(); return window.closed; })()",
    );
    assert_eq!(closed, "true");
    assert_eq!(
        client.take_navigations(),
        vec![RecordedNav {
            frame: Some(opener_token),
            initiator: Some(opener_token),
            navigation: FrameNavigation::Close,
        }]
    );
}

#[test]
fn destroy_local_root_marks_closed_and_clears_surviving_openers() {
    let (mut engine, opener_root, _, client) =
        setup("https://example.test/opener", OpenMode::Allow);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "globalThis.pop1 = window.open(''); globalThis.pop2 = window.open('');",
    );
    let pop1_token = client.opened_tokens()[0];
    let pop2_token = client.opened_tokens()[1];
    let pop1_root = engine.frame_of_token(pop1_token).expect("pop1 frame");
    let pop2_root = engine.frame_of_token(pop2_token).expect("pop2 frame");

    // Destroying pop1 marks it closed and clears its opener GC edge.
    let pop1_doc = engine.local_root(pop1_root).unwrap().document().unwrap();
    engine.destroy_local_root(pop1_root);
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            "https://example.test/opener",
            "`${pop1.closed}|${pop1.opener === null}`"
        ),
        "true|true"
    );
    let pop1_opener_cleared = engine.dom_mut().read(|cx| {
        cx.window_of(pop1_doc.get(cx.gc))
            .is_some_and(|w| cx.window_opener(w).is_none())
    });
    assert!(
        pop1_opener_cleared,
        "destroyed window's opener edge must be cleared"
    );

    // Destroying opener clears `window_opener` on surviving pop2 directly in DOM.
    let pop2_doc = engine.local_root(pop2_root).unwrap().document().unwrap();
    engine.destroy_local_root(opener_root);
    assert_eq!(
        eval_in(
            &mut engine,
            pop2_root,
            "about:blank",
            "window.opener === null"
        ),
        "true"
    );
    let pop2_opener_cleared = engine.dom_mut().read(|cx| {
        cx.window_of(pop2_doc.get(cx.gc))
            .is_some_and(|w| cx.window_opener(w).is_none())
    });
    assert!(
        pop2_opener_cleared,
        "surviving popup's opener GC edge must be cleared when opener closes"
    );

    // Child iframe opening a popup, then iframe removed: popup's opener GC edge is cleared.
    let (mut engine, main_root, _, client) = setup("https://example.test/main", OpenMode::Allow);
    run(
        &mut engine,
        main_root,
        "https://example.test/main",
        "const html = document.createElement('html'); \
         const body = document.createElement('body'); \
         const f = document.createElement('iframe'); \
         body.appendChild(f); html.appendChild(body); document.appendChild(html); \
         globalThis.fromChild = f.contentWindow.open(''); \
         f.remove();",
    );
    let from_child_root = engine
        .frame_of_token(client.opened_tokens()[0])
        .expect("popup frame");
    let from_child_doc = engine
        .local_root(from_child_root)
        .unwrap()
        .document()
        .unwrap();
    let child_opener_cleared = engine.dom_mut().read(|cx| {
        cx.window_of(from_child_doc.get(cx.gc))
            .is_some_and(|w| cx.window_opener(w).is_none())
    });
    assert!(
        child_opener_cleared,
        "removing an opener iframe must clear the popup's opener GC edge"
    );
}

#[test]
fn hyperlink_target_lookup_rel_opener_and_special_noopener_targets() {
    let (mut engine, opener_root, opener_token, client) =
        setup("https://example.test/opener", OpenMode::Allow);

    let activate = |engine: &mut V8Engine, root: FrameId| {
        let doc = engine.local_root(root).unwrap().document().unwrap();
        engine.dom_mut().mutate(|cx| {
            let w = cx.window_of(doc.get(cx.gc)).expect("window");
            cx.notify_activation(w);
        });
    };

    // 1. `<a target="_blank">` implies noopener=true, empty name, consumes activation.
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const html = document.createElement('html'); \
         const body = document.createElement('body'); \
         html.appendChild(body); document.appendChild(html);",
    );
    activate(&mut engine, opener_root);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const a = document.createElement('a'); \
         a.href = '/p1'; a.target = '_blank'; \
         document.body.appendChild(a); a.click();",
    );
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].url, "https://example.test/p1");
    assert_eq!(opens[0].name, "");
    assert!(opens[0].user_gesture);
    assert!(opens[0].noopener);
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            "https://example.test/opener",
            "navigator.userActivation.isActive"
        ),
        "false"
    );

    // 2. `<a target="_blank" rel="opener">` clears noopener and creates a same-process window.
    activate(&mut engine, opener_root);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const a2 = document.createElement('a'); \
         a2.href = '/p2'; a2.target = '_blank'; a2.rel = 'opener'; \
         document.body.appendChild(a2); a2.click();",
    );
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert!(!opens[0].noopener);
    assert_eq!(opens[0].name, "");
    let p2_token = client.opened_tokens()[0];
    assert!(
        client.take_navigations().iter().any(|n| n.frame == Some(p2_token)
            && n.initiator == Some(opener_token)
            && matches!(&n.navigation, FrameNavigation::To { url, .. } if url == "https://example.test/p2"))
    );

    // 3. `rel="opener noopener"` and `rel="noreferrer opener"` keep noopener=true.
    for rel in ["opener noopener", "noreferrer opener"] {
        activate(&mut engine, opener_root);
        run(
            &mut engine,
            opener_root,
            "https://example.test/opener",
            &format!(
                "{{ const ax = document.createElement('a'); \
                 ax.href = '/p3'; ax.target = '_blank'; ax.rel = '{rel}'; \
                 document.body.appendChild(ax); ax.click(); }}"
            ),
        );
        let opens = client.take_opens();
        assert_eq!(opens.len(), 1, "rel={rel}");
        assert!(opens[0].noopener, "rel={rel} must force noopener");
    }

    // 4. `<a target="panel">` opens a named same-process window, and a second click reuses it
    // via `related_top_documents` without calling CreateNewWindow.
    activate(&mut engine, opener_root);
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const a5 = document.createElement('a'); \
         a5.href = '/p5'; a5.target = 'panel'; \
         document.body.appendChild(a5); a5.click();",
    );
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].name, "panel");
    assert!(!opens[0].noopener);
    let panel_token = client.opened_tokens()[1];
    let panel_root = engine.frame_of_token(panel_token).expect("panel frame");
    let _ = client.take_navigations();

    // Second click on target='panel' (even without activation) reuses the existing tab.
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const a6 = document.createElement('a'); \
         a6.href = '/p6'; a6.target = 'panel'; \
         document.body.appendChild(a6); a6.click();",
    );
    assert!(
        client.take_opens().is_empty(),
        "must reuse existing named window"
    );
    assert!(
        client.take_navigations().iter().any(|n| n.frame == Some(panel_token)
            && n.initiator == Some(opener_token)
            && matches!(&n.navigation, FrameNavigation::To { url, .. } if url == "https://example.test/p6"))
    );

    // 5. Named child iframe inside the related tab is also found by `<a target="panel-child">`.
    run(
        &mut engine,
        panel_root,
        "about:blank",
        "const f = document.createElement('iframe'); \
         f.name = 'panel-child'; document.body.appendChild(f);",
    );
    let child_frame = engine.child_frames(panel_root)[0];
    let child_token = engine.frame_token(child_frame).expect("child token");
    let _ = client.take_navigations();
    run(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "const a7 = document.createElement('a'); \
         a7.href = '/p7'; a7.target = 'panel-child'; \
         document.body.appendChild(a7); a7.click();",
    );
    assert!(client.take_opens().is_empty());
    assert!(
        client.take_navigations().iter().any(|n| n.frame == Some(child_token)
            && n.initiator == Some(opener_token)
            && matches!(&n.navigation, FrameNavigation::To { url, .. } if url == "https://example.test/p7"))
    );

    // 6. `window.open` with `noopener` targeting special keywords returns the window,
    // while targeting an existing named window still navigates it and returns null.
    let special = eval_in(
        &mut engine,
        opener_root,
        "https://example.test/opener",
        "`${window.open('', '_self', 'noopener') === window}|\
          ${window.open('', '_top', 'noopener') === window}|\
          ${window.open('/p8', 'panel', 'noopener') === null}`",
    );
    assert_eq!(special, "true|true|true");
    assert!(client.take_opens().is_empty());
    assert!(
        client.take_navigations().iter().any(|n| n.frame == Some(panel_token)
            && matches!(&n.navigation, FrameNavigation::To { url, .. } if url == "https://example.test/p8"))
    );
}

/// Each window opened here is a local root with an inspector group of its
/// own, where a command that names no realm runs in its own; its child
/// frames' realms are that group's too.
#[test]
fn a_window_opened_has_an_inspector_group_of_its_own() {
    let url = "https://example.test/";
    let (mut engine, root, _, client) = setup(url, OpenMode::Allow);
    run(
        &mut engine,
        root,
        url,
        "var a = window.open(); var b = window.open(); a.who = 'a'; \
         a.document.body.appendChild(a.document.createElement('iframe'));",
    );
    let [a, b] = client.opened_tokens()[..] else {
        panic!("two windows opened");
    };
    let (root_a, root_b) = (
        engine.frame_of_token(a).unwrap(),
        engine.frame_of_token(b).unwrap(),
    );
    let mut groups = [root, root_a, root_b]
        .map(|root| engine.local_root(root).unwrap().context_group().unwrap());
    groups.sort_unstable();
    assert!(groups[0] != groups[1] && groups[1] != groups[2]);

    let messages: Rc<RefCell<Vec<serde_json::Value>>> = Rc::default();
    let sink = messages.clone();
    engine.local_root(root_a).unwrap().devtools_attach(
        "a".into(),
        Box::new(move |message, _| {
            sink.borrow_mut()
                .push(serde_json::from_str(&message).unwrap())
        }),
        None,
    );
    assert!(engine.dispatch_devtools_message(
        "a",
        &serde_json::json!({ "id": 1, "method": "Runtime.enable" }).to_string(),
    ));
    let mut own: Vec<bool> = messages
        .borrow()
        .iter()
        .filter(|message| message["method"] == "Runtime.executionContextCreated")
        .map(|message| {
            message["params"]["context"]["auxData"]["frameId"]
                == DevToolsFrameToken(a.0).to_string()
        })
        .collect();
    own.sort_unstable();
    // Its child's, of a frame of its own; then its own.
    assert_eq!(own, [false, true]);
    assert!(engine.dispatch_devtools_message(
        "a",
        &serde_json::json!({ "id": 2, "method": "Runtime.evaluate", "params": { "expression": "who" } })
            .to_string(),
    ));
    let said = messages
        .borrow()
        .iter()
        .find(|message| message["id"] == 2)
        .map(|message| message["result"]["result"]["value"].clone());
    assert_eq!(said, Some(serde_json::json!("a")));
}

/// A window opened's realm is of its opener's origin to V8 too: the
/// opener's script that calls into it is on the stack there, which V8
/// keeps from a realm of another origin, so a frame it makes there is
/// script's.
#[test]
fn a_window_openeds_realm_sees_its_openers_script_on_the_stack() {
    let url = "https://example.test/dir/page";
    let (mut engine, root, _, client) = setup(url, OpenMode::Allow);
    run(
        &mut engine,
        root,
        url,
        "const w = window.open(); \
         w.document.body.appendChild(w.document.createElement('iframe'));",
    );
    assert_eq!(*client.by_script.borrow(), [true]);
}

/// A local root the browser says script opened: its window's, which
/// script may close then.
#[test]
fn a_local_root_the_browser_says_script_opened_has_a_window_script_opened() {
    let url = "https://example.test/";
    let (mut engine, root, _, _) = setup(url, OpenMode::Allow);
    let opened = |engine: &mut V8Engine| {
        let document = engine.local_root_document(root).unwrap();
        engine.dom_mut().read(|cx| {
            cx.window_of(document.get(cx.gc))
                .is_some_and(|window| cx.window_opened_by_script(window))
        })
    };
    assert!(!opened(&mut engine));
    engine.set_opened_by_script(root);
    assert!(opened(&mut engine));
}

/// A loads' host that notes the frames gone.
struct GoneSink(Rc<RefCell<Vec<FrameId>>>);

impl LoadSink for GoneSink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, frame: FrameId) {
        self.0.borrow_mut().push(frame);
    }
}

/// A local root's new document takes the frames in the one before out as
/// an iframe's removal does: the loads' host hears of each, and the
/// inspector of its realm. So where the window stays (a popup's first
/// document) as where it doesn't.
#[test]
fn a_local_roots_new_document_takes_the_frames_before_out_as_a_removal_does() {
    let url = "https://example.test/";
    let (mut engine, root, _, client) = setup(url, OpenMode::Allow);
    // A document nothing parsed has no element yet.
    let iframe = "(document.documentElement || document.appendChild(document.createElement('html'))) \
                  .appendChild(document.createElement('iframe'));";
    run(
        &mut engine,
        root,
        url,
        "var a = window.open(); a.document.body.appendChild(a.document.createElement('iframe'));",
    );
    let popup = engine.frame_of_token(client.opened_tokens()[0]).unwrap();
    let gone: Rc<RefCell<Vec<FrameId>>> = Rc::default();
    engine
        .local_root(popup)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            load_sink: Some(Box::new(GoneSink(gone.clone()))),
            ..Default::default()
        });
    let messages: Rc<RefCell<Vec<serde_json::Value>>> = Rc::default();
    let sink = messages.clone();
    engine.local_root(popup).unwrap().devtools_attach(
        "a".into(),
        Box::new(move |message, _| {
            sink.borrow_mut()
                .push(serde_json::from_str(&message).unwrap())
        }),
        None,
    );
    assert!(engine.dispatch_devtools_message(
        "a",
        &serde_json::json!({ "id": 1, "method": "Runtime.enable" }).to_string(),
    ));
    let told = |messages: &RefCell<Vec<serde_json::Value>>| -> Vec<String> {
        messages
            .borrow_mut()
            .drain(..)
            .filter_map(|message| {
                let method = message["method"].as_str()?;
                matches!(
                    method,
                    "Runtime.executionContextDestroyed" | "Runtime.executionContextsCleared"
                )
                .then(|| method.to_owned())
            })
            .collect()
    };
    assert!(told(&messages).is_empty());

    // Its first document, of its opener's origin: its window stays.
    let child = engine.child_frames(popup)[0];
    let first = engine
        .create_window(popup, "https://example.test/popup", Instant::now())
        .expect("a window");
    assert_eq!(*gone.borrow(), [child]);
    assert_eq!(told(&messages), ["Runtime.executionContextDestroyed"]);
    assert!(engine.child_frames(popup).is_empty());

    // Its next: a new window.
    run(&mut engine, popup, "https://example.test/popup", iframe);
    let child = engine.child_frames(popup)[0];
    let second = engine
        .create_window(popup, "https://example.test/next", Instant::now())
        .expect("a window");
    assert_eq!(gone.borrow().len(), 2);
    assert_eq!(gone.borrow()[1], child);
    assert!(told(&messages).contains(&"Runtime.executionContextsCleared".to_owned()));
    assert!(engine.child_frames(popup).is_empty());
    drop((first, second));
}

/// A loads' host that notes the frame each image is asked for by.
struct ImageSink(Rc<RefCell<Vec<(FrameId, String)>>>);

impl LoadSink for ImageSink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn start_image_fetch(
        &mut self,
        frame: FrameId,
        _: NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.0.borrow_mut().push((frame, url.to_owned()));
        Some(1)
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

/// An image of a child frame's document is asked of its local root's
/// loads' host as the child frame's, the root's own as the root's.
#[test]
fn a_child_frames_image_is_asked_for_as_its_frames() {
    let url = "https://example.test/";
    let (mut engine, root, _, _) = setup(url, OpenMode::Allow);
    let asked: Rc<RefCell<Vec<(FrameId, String)>>> = Rc::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            load_sink: Some(Box::new(ImageSink(asked.clone()))),
            ..Default::default()
        });
    run(
        &mut engine,
        root,
        url,
        "var html = document.documentElement || document.appendChild(document.createElement('html')); \
         var frame = html.appendChild(document.createElement('iframe')); \
         html.appendChild(new Image()).src = 'https://example.test/top.png'; \
         frame.contentDocument.body.appendChild(frame.contentDocument.createElement('img')).src = \
         'https://example.test/inner.png';",
    );
    engine.local_root(root).unwrap().send_image_fetches();
    let child = engine.child_frames(root)[0];
    let mut asked = asked.borrow().clone();
    asked.sort();
    assert_eq!(
        asked,
        [
            (root, "https://example.test/top.png".to_owned()),
            (child, "https://example.test/inner.png".to_owned()),
        ]
    );
}

/// A popup's document that its opener's script opens takes the opener's
/// URL, less its fragment, if that names an origin: a `file:` one, which
/// the browser couldn't tell is of the popup's origin from another page,
/// leaves the popup's as it was.
#[test]
fn a_popups_document_opened_takes_its_openers_url_if_it_names_an_origin() {
    for (opener, taken) in [
        (
            "https://example.test/opener?q#f",
            "https://example.test/opener?q",
        ),
        ("file:///d/opener.html", "about:blank"),
    ] {
        let (mut engine, root, _, _client) = setup(opener, OpenMode::Allow);
        run(
            &mut engine,
            root,
            opener,
            "globalThis.pop = window.open(''); pop.document.open(); pop.document.close();",
        );
        assert_eq!(
            eval_in(&mut engine, root, opener, "pop.document.URL"),
            taken
        );
    }
}

/// Local `sandbox_allows_navigation` and `Window.prototype.close()` enforce:
/// 1. A sandboxed opener (`SandboxFlags::NAVIGATION`) becomes its popup's
///    one permitted sandboxed navigator and can navigate and `close()` it even
///    without `allow-top-navigation` and after `popup.opener = null`.
/// 2. An unsandboxed opener does not receive `permitted_sandboxed_navigator` on
///    its popup; if the opener later becomes sandboxed (or another sandboxed
///    iframe with `allow-top-navigation` reaches that popup), it may NOT
///    navigate or `close()` that other top-level window.
/// 3. Local `window.close()` checks `sandbox_allows_navigation`: a sandboxed
///    iframe without `allow-top-navigation` cannot close its own `top`, whereas
///    one with `allow-top-navigation` can.
#[test]
fn sandboxed_local_permitted_navigator_and_window_close_checks() {
    use protocol::sandbox::SandboxFlags;

    // 1. Sandboxed top-level opener -> opens popup -> popup clears `opener = null`
    //    -> opener can still navigate and close popup via permitted_sandboxed_navigator.
    let (mut engine, opener_root, _, client) = setup("https://example.test/s", OpenMode::Allow);
    let opener_doc = engine.local_root(opener_root).unwrap().document().unwrap();
    engine.dom_mut().mutate(|cx| {
        dom_api::set_document_sandbox(
            cx,
            opener_doc.get(cx.gc),
            SandboxFlags::NAVIGATION
                | SandboxFlags::TOP_NAVIGATION
                | SandboxFlags::TOP_NAVIGATION_BY_USER_ACTIVATION,
        );
    });
    run(
        &mut engine,
        opener_root,
        "https://example.test/s",
        "globalThis.pop = window.open('');",
    );
    let pop_token = client.opened_tokens()[0];
    let pop_root = engine.frame_of_token(pop_token).expect("popup frame");
    run(
        &mut engine,
        pop_root,
        "about:blank",
        "window.opener = null;",
    );
    let _ = client.take_navigations();
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            "https://example.test/s",
            "(() => { try { pop.location.href = '/allowed'; return 'ok'; } catch (e) { return e.name; } })()"
        ),
        "ok"
    );
    assert!(
        client
            .take_navigations()
            .iter()
            .any(|n| matches!(&n.navigation, FrameNavigation::To { url, .. } if url == "https://example.test/allowed"))
    );
    assert_eq!(
        eval_in(
            &mut engine,
            opener_root,
            "https://example.test/s",
            "(() => { pop.close(); return pop.closed; })()"
        ),
        "true"
    );

    // 2. Unsandboxed opener -> opens popup -> opener later becomes sandboxed
    //    (even with `allow-top-navigation`): popup is NOT opener's own `top`
    //    and has no `permitted_sandboxed_navigator`, so both navigation and
    //    `close()` must be refused.
    let (mut engine, root2, _, client2) = setup("https://example.test/u", OpenMode::Allow);
    run(
        &mut engine,
        root2,
        "https://example.test/u",
        "globalThis.otherPop = window.open('');",
    );
    let doc2 = engine.local_root(root2).unwrap().document().unwrap();
    engine.dom_mut().mutate(|cx| {
        dom_api::set_document_sandbox(cx, doc2.get(cx.gc), SandboxFlags::NAVIGATION);
    });
    let _ = client2.take_navigations();
    assert_eq!(
        eval_in(
            &mut engine,
            root2,
            "https://example.test/u",
            "(() => { try { otherPop.location.href = '/denied'; return 'ok'; } catch (e) { return e.name; } })()"
        ),
        "SecurityError"
    );
    assert_eq!(
        eval_in(
            &mut engine,
            root2,
            "https://example.test/u",
            "(() => { otherPop.close(); return otherPop.closed; })()"
        ),
        "false"
    );
    assert!(client2.take_navigations().is_empty());

    // 3. Sandboxed iframe calling `top.close()`: refused without
    //    `allow-top-navigation`, allowed with `allow-top-navigation`.
    let (mut engine, root3, _, client3) = setup("https://example.test/t", OpenMode::Allow);
    run(
        &mut engine,
        root3,
        "https://example.test/t",
        "const html = document.createElement('html');\
         const body = document.createElement('body');\
         const f1 = document.createElement('iframe');\
         f1.sandbox = 'allow-scripts allow-same-origin';\
         const f2 = document.createElement('iframe');\
         f2.sandbox = 'allow-scripts allow-same-origin allow-top-navigation';\
         body.appendChild(f1); body.appendChild(f2); html.appendChild(body); document.appendChild(html);",
    );
    let children = engine.child_frames(root3);
    let f1 = children[0];
    let f2 = children[1];
    let _ = client3.take_navigations();
    run(&mut engine, f1, "about:blank", "top.close();");
    assert_eq!(
        eval_in(
            &mut engine,
            root3,
            "https://example.test/t",
            "window.closed"
        ),
        "false",
        "sandboxed iframe without allow-top-navigation must not close top"
    );
    assert!(client3.take_navigations().is_empty());

    run(&mut engine, f2, "about:blank", "top.close();");
    assert_eq!(
        eval_in(
            &mut engine,
            root3,
            "https://example.test/t",
            "window.closed"
        ),
        "true",
        "sandboxed iframe with allow-top-navigation may close its own top"
    );
    assert!(
        client3
            .take_navigations()
            .iter()
            .any(|n| matches!(n.navigation, FrameNavigation::Close))
    );
}
