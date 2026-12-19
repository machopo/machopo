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
    fn refuse_worker(&self) -> u64 {
        unreachable!("no policy refuses a worker here")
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
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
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
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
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
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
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

#[test]
fn text_decoder_labels_bom_streaming_fatal_and_allow_shared() {
    let mut page = Page::new("https://example.test/");
    // Constructor defaults, ASCII whitespace trimming, lowercase name, and option flags.
    assert_eq!(
        page.eval(
            "const d0 = new TextDecoder(); \
             const d1 = new TextDecoder(undefined, null); \
             const d2 = new TextDecoder('  Shift_JIS\\t\\n\\f\\r ', { fatal: true, ignoreBOM: true }); \
             [TextDecoder.length, d0.decode.length, d0.encoding, d0.fatal, d0.ignoreBOM, \
              d1.encoding, d2.encoding, d2.fatal, d2.ignoreBOM].join('|')"
        ),
        "0|0|utf-8|false|false|utf-8|shift_jis|true|true"
    );

    // Invalid labels, non-WHATWG whitespace (VT / NBSP), `null`, and replacement encodings throw RangeError.
    assert_eq!(
        page.eval(
            "const bad = ['bogus', null, '\\x0Butf-8', '\\u00A0utf-8', 'replacement', \
              'csiso2022kr', 'hz-gb-2312', 'iso-2022-cn', 'iso-2022-cn-ext', 'iso-2022-kr']; \
             bad.map(l => { try { new TextDecoder(l); return 'ok'; } catch (e) { return e.name; } }).every(n => n === 'RangeError')"
        ),
        "true"
    );

    // Optional input (`undefined` vs `null`), BOM stripping, split BOM, `ignoreBOM`, streaming flush.
    assert_eq!(
        page.eval(
            "const d = new TextDecoder(); \
             const rNull = (() => { try { d.decode(null); return 'ok'; } catch (e) { return e.name; } })(); \
             const doubleBom = d.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF])); \
             const s1 = d.decode(new Uint8Array([0xEF, 0xBB]), { stream: true }); \
             const s2 = d.decode(new Uint8Array([0xBF, 0x61]), { stream: true }); \
             const s3 = d.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x62])); \
             const afterFlush = d.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x63])); \
             const keep = new TextDecoder('utf-8', { ignoreBOM: true }).decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x7A])); \
             const cut1 = d.decode(new Uint8Array([0xE4, 0xB8]), { stream: true }); \
             const cut2 = d.decode(new Uint8Array([0xAD])); \
             const trunc1 = d.decode(new Uint8Array([0xC2]), { stream: true }); \
             const trunc2 = d.decode(undefined); \
             [d.decode(), d.decode(undefined, null), rNull, doubleBom === '\\uFEFF', \
              s1, s2, s3 === '\\uFEFFb', afterFlush, keep === '\\uFEFFz', cut1 + cut2, trunc1, trunc2 === '\\uFFFD'].join('|')"
        ),
        "||TypeError|true||a|true|c|true|中||true"
    );

    // Fatal decoding throws TypeError and resets state after `stream: false`.
    assert_eq!(
        page.eval(
            "const fd = new TextDecoder('utf-8', { fatal: true }); \
             const e1 = (() => { try { fd.decode(new Uint8Array([0xC0])); return 'ok'; } catch (e) { return e.name; } })(); \
             const e2 = (() => { try { fd.decode(new Uint8Array([0xE4, 0xB8]), { stream: true }); fd.decode(); return 'ok'; } catch (e) { return e.name; } })(); \
             const okAfter = fd.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x4F, 0x4B])); \
             const sb = new TextDecoder('iso-8859-3', { fatal: true }); \
             const e3 = (() => { try { sb.decode(new Uint8Array([0xA5])); return 'ok'; } catch (e) { return e.name; } })(); \
             const u16 = new TextDecoder('utf-16le', { fatal: true }); \
             const e4 = (() => { try { u16.decode(new Uint8Array([0x00])); return 'ok'; } catch (e) { return e.name; } })(); \
             [e1, e2, okAfter, e3, e4].join('|')"
        ),
        "TypeError|TypeError|OK|TypeError|TypeError"
    );

    // Views with byteOffset, detached fixed AB, and AllowShared (without AllowResizable).
    let mut coi_engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = coi_engine.top_frame();
    coi_engine
        .create_sandboxed_window(
            top,
            "https://example.test/",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            true,
            true,
            false,
            None,
        )
        .expect("coi window");
    let mut coi = Page::of(coi_engine);
    assert_eq!(
        coi.eval(
            "const d = new TextDecoder('utf-8'); \
             const errName = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } }; \
             const sab = new SharedArrayBuffer(6); \
             new Uint8Array(sab).set([0x00, 0x68, 0x69, 0x21, 0x00, 0x00]); \
             const sabView = new DataView(sab, 1, 3); \
             const ab = new ArrayBuffer(4); ab.transfer(); \
             const rab = new ArrayBuffer(4, { maxByteLength: 16 }); \
             const drab = new ArrayBuffer(4, { maxByteLength: 16 }); const drabV = new Uint8Array(drab); drab.transfer(); \
             const gsab = new SharedArrayBuffer(4, { maxByteLength: 16 }); \
             [d.decode(sab).length, d.decode(sabView), d.decode(ab), \
              errName(() => d.decode(rab)), errName(() => d.decode(new Uint8Array(rab))), \
              errName(() => d.decode(drabV)), errName(() => d.decode(gsab)), \
              errName(() => d.decode(new Uint8Array(gsab)))].join('|')"
        ),
        "6|hi!||TypeError|TypeError|TypeError|TypeError|TypeError"
    );

    // Bytes are copied after `options` conversion: detaching or mutating `input`
    // inside the `stream` getter must be observed, while invalid `input` throws
    // before `options` is read.
    assert_eq!(
        coi.eval(
            "const d = new TextDecoder('utf-8'); \
             const mk = () => { const ab = new ArrayBuffer(3); new Uint8Array(ab).set([0x41, 0x42, 0x43]); return ab; }; \
             const liveAb = mk(); \
             const ab1 = mk(); \
             const rAb = d.decode(ab1, { get stream() { ab1.transfer(); return false; } }); \
             const ab2 = mk(); const u8 = new Uint8Array(ab2); \
             const rU8 = d.decode(u8, { get stream() { ab2.transfer(); return false; } }); \
             const ab3 = mk(); const dv = new DataView(ab3, 1, 2); \
             const rDv = d.decode(dv, { get stream() { ab3.transfer(); return false; } }); \
             const ab4 = mk(); const mut = new Uint8Array(ab4); \
             const rMut = d.decode(mut, { get stream() { mut[0] = 0x5A; return false; } }); \
             let touched = false; \
             const rOrder = (() => { try { d.decode(123, { get stream() { touched = true; return false; } }); return 'ok'; } catch (e) { return e.name; } })(); \
             [d.decode(liveAb), rAb, rU8, rDv, rMut, rOrder, touched].join('|')"
        ),
        "ABC||||ZBC|TypeError|false"
    );
}

#[test]
fn text_encoder_encode_and_encode_into_including_sab() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            "https://example.test/",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            true,
            true,
            false,
            None,
        )
        .expect("coi window");
    let mut page = Page::of(engine);

    assert_eq!(
        page.eval(
            "const enc = new TextEncoder(); \
             const a = enc.encode('a'); const b = enc.encode('a'); \
             const lone = Array.from(enc.encode('\\uDC00\\uD800')); \
             const pair = Array.from(enc.encode('\\u{1D306}')); \
             [TextEncoder.length, enc.encode.length, enc.encodeInto.length, enc.encoding, \
              enc.encode().length, enc.encode(undefined).length, \
              Array.from(enc.encode(null)).join(','), a !== b, a instanceof Uint8Array, \
              lone.join(','), pair.join(',')].join('|')"
        ),
        "0|0|2|utf-8|0|0|110,117,108,108|true|true|239,191,189,239,191,189|240,157,140,134"
    );

    // `encodeInto`: offsets, filler preservation, astral cutoff, lone surrogates, SAB atomic write,
    // detached view, arg-0 detach side-effect, prototype setter bypass, and strict type/flag checks.
    assert_eq!(
        page.eval(
            "const enc = new TextEncoder(); \
             const errName = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } }; \
             const small = new Uint8Array(4); \
             const rSmall = enc.encodeInto('\\u{1D306}', small); \
             const cut = new Uint8Array(3); cut.fill(0xAA); \
             const rCut = enc.encodeInto('\\u{1D306}A', cut); \
             const sab = new SharedArrayBuffer(16); \
             const full = new Uint8Array(sab); full.fill(0x80); \
             const slice = new Uint8Array(sab, 3, 10); \
             const rSab = enc.encodeInto('\\uD834A\\uDF06A\\u00A5Hi', slice); \
             const sabCheck = full[2] === 0x80 && full[13] === 0x80 && \
               Array.from(slice).join(',') === '239,191,189,65,239,191,189,65,194,165'; \
             const detAb = new ArrayBuffer(8); const detView = new Uint8Array(detAb); detAb.transfer(); \
             const rDet = enc.encodeInto('abc', detView); \
             const sideAb = new ArrayBuffer(8); const sideView = new Uint8Array(sideAb); \
             const rSide = enc.encodeInto({ toString() { sideAb.transfer(); return 'abc'; } }, sideView); \
             let setterHit = false; \
             Object.defineProperty(Object.prototype, 'read', { configurable: true, set() { setterHit = true; } }); \
             const rProto = enc.encodeInto('x', new Uint8Array(1)); \
             delete Object.prototype.read; \
             const rab = new ArrayBuffer(8, { maxByteLength: 32 }); \
             const drab = new ArrayBuffer(8, { maxByteLength: 32 }); const drabV = new Uint8Array(drab); drab.transfer(); \
             const gsab = new SharedArrayBuffer(8, { maxByteLength: 32 }); \
             [rSmall.read, rSmall.written, Array.from(small).join(','), \
              rCut.read, rCut.written, cut[0], \
              rSab.read, rSab.written, sabCheck, \
              rDet.read, rDet.written, rSide.read, rSide.written, setterHit, rProto.read, \
              errName(() => enc.encodeInto('a', new Uint8ClampedArray(4))), \
              errName(() => enc.encodeInto('a', new Int8Array(sab))), \
              errName(() => enc.encodeInto('a', new DataView(sab))), \
              errName(() => enc.encodeInto('a', sab)), \
              errName(() => enc.encodeInto('a', new ArrayBuffer(4))), \
              errName(() => enc.encodeInto('a', new Uint8Array(rab))), \
              errName(() => enc.encodeInto('a', drabV)), \
              errName(() => enc.encodeInto('a', new Uint8Array(gsab))), \
              errName(() => enc.encodeInto('a'))].join('|')"
        ),
        "2|4|240,157,140,134|0|0|170|5|10|true|0|0|0|0|false|1|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError"
    );
}
