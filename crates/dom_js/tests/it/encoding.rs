//! HTML `encoding-parse a URL` call sites (`<a>`, URL reflections, `<base>`,
//! `Location`, remote `Location`, `window.open`, `Worker`, `SharedWorker`) and
//! entry points that must remain UTF-8 (`URL`, `a.search` setter, `Request`,
//! `Response.redirect`, `history.pushState`/`replaceState`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use dom::NodeId;
use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameClient, NewWindow, NewWindowAsked,
    ScriptEngine, SharedWorkerStart, WorkerHost, WorkerStart,
};

use crate::history::{Page, to};
use crate::remote_message::{TOP, eval, subframe};

fn enc(label: &str) -> &'static dom::Encoding {
    dom::Encoding::for_label(label.as_bytes()).expect("known encoding label")
}

#[derive(Default)]
struct RecordingClient {
    opens: Rc<RefCell<Vec<String>>>,
}

impl FrameClient for RecordingClient {
    fn title_changed(&mut self, _: &str) {}
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}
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
    fn create_new_window(&mut self, asked: &NewWindowAsked<'_>) -> NewWindow {
        self.opens.borrow_mut().push(asked.url.to_owned());
        NewWindow::Ignored
    }
}

#[derive(Default)]
struct RecordingWorkers {
    dedicated: RefCell<Vec<String>>,
    shared: RefCell<Vec<String>>,
}

struct WorkersHost(Rc<RecordingWorkers>);

impl WorkerHost for WorkersHost {
    fn start_worker(&self, start: WorkerStart) -> u64 {
        let mut list = self.0.dedicated.borrow_mut();
        list.push(start.url.to_string());
        u64::try_from(list.len()).unwrap()
    }
    fn start_shared_worker(&self, start: SharedWorkerStart) -> Option<u64> {
        let mut list = self.0.shared.borrow_mut();
        list.push(start.url.to_string());
        Some(u64::try_from(list.len()).unwrap())
    }
    fn post_to_worker(&self, _: u64, _: dom::SerializedMessage) {}
    fn terminate_worker(&self, _: u64) {}
}

fn set_top_encoding(engine: &mut crate::TestEngine, encoding: &'static dom::Encoding) {
    let top = engine.top_frame();
    let doc = engine.local_root_document(top).expect("top document");
    engine.dom_mut().mutate(|cx| {
        cx.set_document_encoding(doc.get(cx.gc), encoding);
    });
}

#[test]
fn links_reflections_and_utf8_only_apis_under_legacy_encoding() {
    let mut page = Page::new("https://example.test/dir/page.html");
    set_top_encoding(&mut page.engine, enc("windows-1252"));

    // `<a>`, `<img src>`, and `<base href>` use document encoding for query,
    // while fragment stays UTF-8.
    assert_eq!(
        page.eval(
            "var a = document.createElement('a'); a.href = 'next?q=é#é'; \
             var img = document.createElement('img'); img.setAttribute('src', 'p.png?x=†'); \
             var base = document.createElement('base'); base.setAttribute('href', 'https://example.test/sub/?b=é'); \
             document.body.prepend(base); \
             [a.search, a.hash, img.src, document.baseURI].join('|')"
        ),
        "?q=%E9|#%C3%A9|https://example.test/sub/p.png?x=%86|https://example.test/sub/?b=%E9"
    );

    // `a.search` setter, `new URL`, `new Request`, `Response.redirect`, and
    // `history.pushState`/`replaceState` must remain UTF-8 per spec.
    assert_eq!(
        page.eval(
            "var a = document.createElement('a'); a.href = 'https://example.test/p'; a.search = 'q=é'; \
             var u = new URL('?q=é', 'https://example.test/p'); \
             var req = new Request('api?q=é'); \
             var red = Response.redirect('r?q=é', 302).headers.get('location'); \
             history.pushState(null, '', 'pushed?q=é'); var pushed = location.href; \
             history.replaceState(null, '', 'replaced?q=é'); var replaced = location.href; \
             [a.search, u.search, req.url, red, pushed, replaced].join('|')"
        ),
        "?q=%C3%A9|?q=%C3%A9|https://example.test/sub/api?q=%C3%A9|https://example.test/sub/r?q=%C3%A9|https://example.test/sub/pushed?q=%C3%A9|https://example.test/sub/replaced?q=%C3%A9"
    );

    // `UTF-16LE` document uses UTF-8 output encoding.
    set_top_encoding(&mut page.engine, enc("utf-16le"));
    assert_eq!(
        page.eval(
            "var a = document.createElement('a'); a.href = 'https://example.test/?q=†'; a.search"
        ),
        "?q=%E2%80%A0"
    );

    // `Big5` unmappable scalar becomes percent-encoded decimal entity.
    set_top_encoding(&mut page.engine, enc("big5"));
    assert_eq!(
        page.eval(
            "var a = document.createElement('a'); a.href = 'https://example.test/?q=†#†'; a.search + '|' + a.hash"
        ),
        "?q=%26%238224%3B|#%E2%80%A0"
    );
}

#[test]
fn location_navigation_uses_entry_document_encoding() {
    let mut page = Page::new("https://example.test/dir/page.html");
    page.load();
    set_top_encoding(&mut page.engine, enc("windows-1252"));

    page.eval("location.href = 'one?q=é#é'");
    page.eval("location.assign('two?q=†#†')");
    page.eval("location.replace('three?q=é')");
    assert_eq!(
        page.navigations(),
        vec![
            to("https://example.test/dir/one?q=%E9#%C3%A9", false),
            to("https://example.test/dir/two?q=%86#%E2%80%A0", false),
            to("https://example.test/dir/three?q=%E9", true),
        ]
    );
}

#[test]
fn cross_frame_window_open_and_location_use_entry_encoding() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let parent_doc = engine
        .create_window(top, "https://example.test/parent/p.html", Instant::now())
        .expect("parent window");
    engine.document_ready(top, dom_api::DocumentReadiness::Loaded);
    engine.dom_mut().mutate(|cx| {
        cx.set_document_encoding(parent_doc.get(cx.gc), enc("windows-1252"));
    });

    let opens = Rc::new(RefCell::new(Vec::new()));
    let navs = Rc::new(RefCell::new(Vec::new()));
    struct BothClient {
        opens: Rc<RefCell<Vec<String>>>,
        navs: Rc<RefCell<Vec<String>>>,
    }
    impl FrameClient for BothClient {
        fn title_changed(&mut self, _: &str) {}
        fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
        fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}
        fn frame_detached(&mut self, _: dom_api::FrameToken) {}
        fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
            if let dom::FrameNavigation::To { url, .. } = &asked.navigation {
                self.navs.borrow_mut().push(url.clone());
            }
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
            self.opens.borrow_mut().push(asked.url.to_owned());
            NewWindow::Ignored
        }
    }
    engine.set_frame_client(Box::new(BothClient {
        opens: opens.clone(),
        navs: navs.clone(),
    }));

    engine.run_classic_script(
        top,
        &ClassicScript {
            source: "document.appendChild(document.createElement('html'))\
                     .appendChild(document.createElement('body'))\
                     .appendChild(document.createElement('iframe'));",
            url: "https://example.test/parent/p.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
        },
    );
    let child = crate::child_frames(&mut engine)[0];
    let child_doc = engine
        .create_window(child, "https://example.test/child/c.html", Instant::now())
        .expect("child window");
    // Explicitly keep the target child document in UTF-8 while the entry parent
    // document is windows-1252.
    engine.dom_mut().mutate(|cx| {
        cx.set_document_encoding(child_doc.get(cx.gc), enc("utf-8"));
    });

    engine.run_classic_script(
        top,
        &ClassicScript {
            source: "const cw = document.querySelector('iframe').contentWindow; \
                     cw.location.assign('loc?q=é#é'); \
                     cw.open('pop?q=é#é', '_blank', 'noopener');",
            url: "https://example.test/parent/p.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
        },
    );

    assert_eq!(
        &*navs.borrow(),
        &["https://example.test/parent/loc?q=%E9#%C3%A9"]
    );
    assert_eq!(
        &*opens.borrow(),
        &["https://example.test/parent/pop?q=%E9#%C3%A9"]
    );
}

#[test]
fn remote_location_navigation_uses_entry_document_encoding() {
    let (mut engine, root, token, router) = subframe();
    let doc = engine.local_root_document(root).expect("subframe document");
    engine.dom_mut().mutate(|cx| {
        cx.set_document_encoding(doc.get(cx.gc), enc("windows-1252"));
    });
    assert_eq!(
        eval(&mut engine, root, "(parent.location = '/next?q=é#é', 'ok')"),
        "ok"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(parent.location.replace('/rep?q=†'), 'ok')"
        ),
        "ok"
    );
    assert_eq!(
        std::mem::take(&mut *router.1.borrow_mut()),
        [
            (
                TOP,
                token,
                "https://b.test/next?q=%E9#%C3%A9".to_owned(),
                false
            ),
            (TOP, token, "https://b.test/rep?q=%86".to_owned(), true),
        ]
    );
}

#[test]
fn window_open_and_workers_use_document_encoding() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let doc = engine
        .create_window(top, "https://example.test/dir/page.html", Instant::now())
        .expect("window");
    engine.dom_mut().mutate(|cx| {
        cx.set_document_encoding(doc.get(cx.gc), enc("windows-1252"));
    });

    let opens = Rc::new(RefCell::new(Vec::new()));
    engine.set_frame_client(Box::new(RecordingClient {
        opens: opens.clone(),
    }));
    let workers = Rc::new(RecordingWorkers::default());
    engine.set_worker_host(Box::new(WorkersHost(workers.clone())));

    engine.run_classic_script(
        top,
        &ClassicScript {
            source: "window.open('popup?q=é#é', '_blank', 'noopener'); \
                     new Worker('w.js?q=é#é'); \
                     new SharedWorker('sw.js?q=†#†', 'n');",
            url: "https://example.test/dir/page.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
        },
    );

    assert_eq!(
        &*opens.borrow(),
        &["https://example.test/dir/popup?q=%E9#%C3%A9"]
    );
    assert_eq!(
        &*workers.dedicated.borrow(),
        &["https://example.test/dir/w.js?q=%E9#%C3%A9"]
    );
    assert_eq!(
        &*workers.shared.borrow(),
        &["https://example.test/dir/sw.js?q=%86#%E2%80%A0"]
    );
}
