//! End-to-end XML document navigation, `<?xml-stylesheet?>` loading and script
//! blocking, `ProcessingInstruction.sheet` / `StyleSheet.ownerNode`, fatal
//! `<parsererror>`, `XMLSerializer`, and XML fragment APIs (`innerHTML`,
//! `outerHTML`, `insertAdjacentHTML`, `Range.createContextualFragment`,
//! `getHTML` / `setHTMLUnsafe`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dom_api::document_loader::{
    ParseOutcome, ParseRun, parse, run_deferred_scripts, run_dom_task, script_fetched,
    sheet_fetched,
};
use dom_api::subresource::{SubresourceResponse, SubresourceResult};
use dom_api::{ClassicScript, EngineSettings, FetchOrigin, FrameId, LoadSink, ScriptEngine};

const URL: &str = "https://example.test/doc.xhtml";

#[derive(Debug, Clone)]
struct RecordedSheet {
    id: u64,
    url: String,
}

#[derive(Debug, Clone)]
struct RecordedScript {
    id: u64,
    url: String,
    cors: Option<dom::ScriptCors>,
    module: Option<dom::ModuleType>,
}

#[derive(Default, Clone)]
struct XmlSink {
    next: Rc<Cell<u64>>,
    sheets: Rc<RefCell<Vec<RecordedSheet>>>,
    scripts: Rc<RefCell<Vec<RecordedScript>>>,
}

impl XmlSink {
    fn alloc(&self) -> u64 {
        let id = self.next.get() + 1;
        self.next.set(id);
        id
    }

    fn take_sheets(&self) -> Vec<RecordedSheet> {
        self.sheets.take()
    }

    fn take_scripts(&self) -> Vec<RecordedScript> {
        self.scripts.take()
    }
}

impl LoadSink for XmlSink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn start_script_fetch(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        request: &dom::ScriptRequest,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.scripts.borrow_mut().push(RecordedScript {
            id,
            url: request.url.clone(),
            cors: request.cors,
            module: request.module,
        });
        Some(id)
    }

    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: dom::NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        let id = self.alloc();
        self.sheets.borrow_mut().push(RecordedSheet {
            id,
            url: url.to_owned(),
        });
        Some(id)
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

struct XmlPage {
    // Dropped before `engine` so GC roots do not outlive the DOM heap.
    _document: dom::NodeRoot,
    engine: Option<Box<dyn ScriptEngine>>,
    frame: FrameId,
    tokens: dom::TaskTokens,
    sink: XmlSink,
}

impl XmlPage {
    fn new(mime_type: &str) -> Self {
        let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
        let tokens = dom::TaskTokens::new();
        engine.dom_mut().set_task_waker(tokens.waker());
        let page = engine.create_page();
        let local = dom_api::new_frame_token();
        let frame = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
        let document = engine
            .create_window(frame, URL, Instant::now())
            .expect("window");
        let sink = XmlSink::default();
        engine
            .local_root(frame)
            .expect("local root")
            .bind_hosts(dom_api::LocalRootHostBundle {
                load_sink: Some(Box::new(sink.clone())),
                ..Default::default()
            });
        engine
            .dom_mut()
            .mutate(|cx| cx.set_document_content_type(document.get(cx.gc), mime_type));
        let loader = dom_api::DocumentLoader::new(
            engine.dom_mut(),
            &document,
            false,
            mime_type,
            Some("utf-8"),
            b"",
            true,
            None,
        );
        engine.set_document_loader(frame, loader);
        Self {
            _document: document,
            engine: Some(engine),
            frame,
            tokens,
            sink,
        }
    }

    fn engine(&mut self) -> &mut dyn ScriptEngine {
        self.engine.as_deref_mut().expect("engine")
    }

    fn body(&mut self, markup: &str, last: bool) {
        let frame = self.frame;
        let loader = self.engine().document_loader(frame).expect("loader");
        loader.body_data(markup.as_bytes(), last);
        if last {
            loader.body_ended(false);
        }
    }

    fn parse(&mut self) -> ParseOutcome {
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        loop {
            let engine = self.engine.take().expect("engine");
            let (outcome, engine) = parse(engine, self.frame, &run);
            self.engine = Some(engine);
            if outcome != ParseOutcome::Yielded {
                return outcome;
            }
        }
    }

    fn send_sheets(&mut self) {
        let frame = self.frame;
        if let Some(mut lr) = self.engine().local_root(frame) {
            lr.send_sheet_fetches();
        }
    }

    fn send_scripts(&mut self) {
        let frame = self.frame;
        if let Some(mut lr) = self.engine().local_root(frame) {
            lr.send_script_fetches();
        }
    }

    fn deliver_script(&mut self, request_id: u64, url: &str, js: &str) {
        let frame = self.frame;
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            url,
            status: 200,
            mime_type: "text/javascript",
            charset: None,
            nosniff: false,
            opaque: false,
            referrer_policy: None,
            body: js.as_bytes(),
            fresh_until: None,
        });
        let engine = self.engine.take().expect("engine");
        let (handled, engine) = script_fetched(
            engine,
            request_id,
            &result,
            Some((frame, encoding_rs::UTF_8)),
            &run,
        );
        self.engine = Some(engine);
        assert!(handled, "script {request_id} should be handled");
        self.run_tasks();
    }

    fn deliver_sheet(&mut self, request_id: u64, url: &str, css: &str) {
        let frame = self.frame;
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        let result: SubresourceResult<'_> = Ok(SubresourceResponse {
            url,
            status: 200,
            mime_type: "text/css",
            charset: None,
            nosniff: false,
            opaque: false,
            referrer_policy: None,
            body: css.as_bytes(),
            fresh_until: None,
        });
        let engine = self.engine.take().expect("engine");
        let (handled, _, engine) = sheet_fetched(
            engine,
            request_id,
            &result,
            Some((frame, encoding_rs::UTF_8)),
            false,
            &run,
        );
        self.engine = Some(engine);
        assert!(handled, "sheet {request_id} should be handled");
        self.run_tasks();
    }

    fn run_tasks(&mut self) {
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        loop {
            let due = self.tokens.take_due();
            if due.is_empty() {
                return;
            }
            for number in due {
                let engine = self.engine.take().expect("engine");
                let (_, engine) = run_dom_task(engine, number, &run);
                self.engine = Some(engine);
            }
        }
    }

    fn eval(&mut self, source: &str) -> String {
        let frame = self.frame;
        self.engine().run_classic_script(
            frame,
            &ClassicScript {
                source: &format!("testRunner.reportHarnessResults(String({source}));"),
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
        self.engine().take_harness_results().expect("reported")
    }
}

/// Navigated XML MIME types create non-HTML `Document`s (not `XMLDocument`),
/// preserve case-sensitive element creation, and do not wrap SVG/XML in `<pre>`.
#[test]
fn xml_navigation_documents_are_non_html_documents_across_mime_types() {
    for (mime, body, expected_root_ns, expected_local, expected_create_ns) in [
        (
            "application/xhtml+xml",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>ok</p></body></html>",
            "http://www.w3.org/1999/xhtml",
            "html",
            "http://www.w3.org/1999/xhtml",
        ),
        (
            "image/svg+xml",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"50\"><rect/></svg>",
            "http://www.w3.org/2000/svg",
            "svg",
            "null",
        ),
        (
            "application/xml",
            "<?xml version=\"1.0\"?><Data><Item/></Data>",
            "null",
            "Data",
            "null",
        ),
        ("text/xml", "<Feed><Entry/></Feed>", "null", "Feed", "null"),
    ] {
        let mut page = XmlPage::new(mime);
        page.body(body, true);
        assert_eq!(page.parse(), ParseOutcome::Parsed, "{mime}");
        assert_eq!(
            page.eval(
                "[document instanceof Document, document instanceof XMLDocument, \
                  document.contentType, String(document.documentElement.namespaceURI), \
                  document.documentElement.localName, \
                  document.rootElement === (document.documentElement.namespaceURI === 'http://www.w3.org/2000/svg' ? document.documentElement : null), \
                  document.createElement('Foo').tagName, \
                  String(document.createElement('Foo').namespaceURI)].join('|')"
            ),
            format!(
                "true|false|{mime}|{expected_root_ns}|{expected_local}|true|Foo|{expected_create_ns}"
            ),
            "{mime}"
        );
    }
}

/// A fatal XML well-formedness error during navigation stops parsing and
/// inserts a Blink/Gecko-compatible `<parsererror>` block.
#[test]
fn xml_navigation_fatal_error_inserts_parsererror_element() {
    let mut page = XmlPage::new("application/xml");
    page.body("<root><good>ok</good><broken></root>", true);
    assert_eq!(page.parse(), ParseOutcome::Parsed);
    assert_eq!(
        page.eval(
            "(() => { \
               const pe = document.getElementsByTagNameNS(\
                 'http://www.mozilla.org/newlayout/xml/parsererror.xml', 'parsererror')[0]; \
               return [!!pe, pe && pe.parentNode === document.documentElement, \
                       document.documentElement.localName, \
                       document.getElementsByTagName('good').length].join('|'); \
             })()"
        ),
        "true|true|root|1"
    );

    // An error before any root element makes `<parsererror>` the documentElement.
    let mut empty = XmlPage::new("text/xml");
    empty.body("not xml", true);
    assert_eq!(empty.parse(), ParseOutcome::Parsed);
    assert_eq!(
        empty.eval(
            "[document.documentElement.localName, document.documentElement.namespaceURI].join('|')"
        ),
        "parsererror|http://www.mozilla.org/newlayout/xml/parsererror.xml"
    );
}

/// Prolog `<?xml-stylesheet type="text/css" href="..."?>` fetches its
/// stylesheet, blocks parser scripts until loaded, exposes `pi.sheet` and
/// `document.styleSheets[0].ownerNode === pi`, and ignores post-root or
/// non-CSS processing instructions.
#[test]
fn xml_stylesheet_pi_loads_blocks_parser_script_and_exposes_link_style() {
    let mut page = XmlPage::new("application/xhtml+xml");
    page.body(
        "<?xml version=\"1.0\"?>\
         <?xml-stylesheet type=\"text/css\" href=\"theme.css\" title=\"Main\" media=\"screen\"?>\
         <?xml-stylesheet type=\"text/xsl\" href=\"ignored.xsl\"?>\
         <html xmlns=\"http://www.w3.org/1999/xhtml\">\
         <body>\
         <script>var ran = document.styleSheets.length + ':' + document.styleSheets[0].cssRules.length;</script>\
         <p id=\"p\">hello</p>\
         </body></html>\
         <?xml-stylesheet type=\"text/css\" href=\"after-root.css\"?>",
        true,
    );
    // Parser stops at `<script>` because `theme.css` is still loading.
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    let sheets = page.sink.take_sheets();
    assert_eq!(sheets.len(), 1, "only prolog CSS PI should be requested");
    assert_eq!(sheets[0].url, "https://example.test/theme.css");
    assert_eq!(page.eval("typeof ran"), "undefined");

    // Delivering `theme.css` unblocks the parser script and completes parsing.
    page.deliver_sheet(sheets[0].id, &sheets[0].url, "p { color: green; }");
    assert_eq!(page.eval("ran"), "1:1");
    assert_eq!(
        page.eval(
            "(() => { \
               const pi = document.firstChild; \
               const s = document.styleSheets[0]; \
               return [pi.target, pi.sheet === s, s.ownerNode === pi, \
                       s.title, s.media.mediaText, s.cssRules[0].cssText, \
                       document.styleSheets.length].join('|'); \
             })()"
        ),
        "xml-stylesheet|true|true|Main|screen|p { color: green; }|1"
    );

    // Post-root PI is never fetched even after another sheet flush.
    page.send_sheets();
    assert!(page.sink.take_sheets().is_empty());
}

/// `XMLSerializer` and XML fragment APIs (`innerHTML`, `outerHTML`,
/// `insertAdjacentHTML`, `Range.createContextualFragment`, `getHTML`,
/// `setHTMLUnsafe`) obey XML well-formedness and namespace inheritance.
#[test]
fn xml_serializer_and_xml_fragment_apis_work_end_to_end() {
    let mut page = XmlPage::new("application/xhtml+xml");
    page.body(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:svg=\"http://www.w3.org/2000/svg\">\
         <body><div id=\"box\"><span/></div></body></html>",
        true,
    );
    assert_eq!(page.parse(), ParseOutcome::Parsed);

    // XMLSerializer serializes elements, fragments, CDATA, PI, and Attr.
    assert_eq!(
        page.eval(
            "(() => { \
               const s = new XMLSerializer(); \
               const box = document.getElementById('box'); \
               const attr = document.createAttribute('k'); attr.value = 'v'; \
               return [s.serializeToString(box), s.serializeToString(attr)].join('|'); \
             })()"
        ),
        "<div xmlns=\"http://www.w3.org/1999/xhtml\" id=\"box\"><span></span></div>|"
    );

    // XML `innerHTML` inherits in-scope namespaces (`svg:`) and throws
    // `SyntaxError` on ill-formed XML and `InvalidStateError` on `--` comment.
    assert_eq!(
        page.eval(
            "(() => { \
               const box = document.getElementById('box'); \
               box.innerHTML = '<p>a</p><svg:rect width=\"5\"/>'; \
               const nsOk = box.firstChild.namespaceURI === 'http://www.w3.org/1999/xhtml' \
                 && box.lastChild.namespaceURI === 'http://www.w3.org/2000/svg'; \
               let syn = 'none'; \
               try { box.innerHTML = '<unclosed>'; } catch (e) { syn = e.name; } \
               box.appendChild(document.createComment('bad--comment')); \
               let inv = 'none'; \
               try { void box.innerHTML; } catch (e) { inv = e.name; } \
               box.lastChild.remove(); \
               return [nsOk, syn, inv, box.innerHTML].join('|'); \
             })()"
        ),
        "true|SyntaxError|InvalidStateError|<p xmlns=\"http://www.w3.org/1999/xhtml\">a</p><svg:rect xmlns:svg=\"http://www.w3.org/2000/svg\" width=\"5\"/>"
    );

    // XML `outerHTML`, `insertAdjacentHTML`, `Range.createContextualFragment`,
    // and HTML-always `setHTMLUnsafe` / `getHTML`.
    assert_eq!(
        page.eval(
            "(() => { \
               const box = document.getElementById('box'); \
               box.insertAdjacentHTML('beforeend', '<svg:circle/>'); \
               const r = document.createRange(); \
               r.selectNodeContents(box); \
               const frag = r.createContextualFragment('<html><body><em>cf</em></body></html>'); \
               const cfOk = frag.firstChild.localName === 'em' \
                 && frag.firstChild.namespaceURI === 'http://www.w3.org/1999/xhtml'; \
               box.appendChild(frag); \
               const outBefore = box.lastChild.outerHTML; \
               box.lastChild.outerHTML = '<strong>rep</strong>'; \
               const htmlUnsafe = document.createElement('div'); \
               htmlUnsafe.setHTMLUnsafe('<p>unclosed'); \
               return [cfOk, outBefore, box.lastChild.localName, htmlUnsafe.getHTML()].join('|'); \
             })()"
        ),
        "true|<em xmlns=\"http://www.w3.org/1999/xhtml\">cf</em>|strong|<p>unclosed</p>"
    );
}

/// Standalone `image/svg+xml` document: `SVGScriptElement` IDL (`type`,
/// `crossOrigin`, `[SameObject]` `href` with `xlink:href` fallback, no HTML
/// `src`/`async`/`defer`/`text`), classic + module execution, `currentScript`,
/// ignoring `language` and `src`, rejecting `importmap`, and `href` winning
/// over `xlink:href`.
#[test]
fn svg_script_element_runs_in_standalone_svg_document() {
    let mut page = XmlPage::new("image/svg+xml");
    page.body(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\">\
         <script id=\"s1\">var log = []; log.push('inline:' + (document.currentScript.id === 's1') + ':' + (document.currentScript instanceof SVGScriptElement));</script>\
         <script type=\"javascript\">log.push('bad-type');</script>\
         <script language=\"bogus\">log.push('lang-ignored');</script>\
         <script type=\"importmap\">{\"imports\":{\"x\":\"https://example.test/x.js\"}}</script>\
         <script id=\"s_src\" src=\"ignored.js\"></script>\
         <script id=\"s_href\" href=\"a.js\" xlink:href=\"ignored_xlink.js\" crossorigin=\"use-credentials\"/>\
         <script id=\"s_xlink\" xlink:href=\"b.js\"/>\
         <script id=\"s_mod\" type=\"module\" href=\"mod.js\"/>\
         <rect id=\"tail\"/>\
         </svg>",
        true,
    );

    // Blocks on `s_href` (`a.js`) before parsing `<rect id="tail"/>`.
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    assert_eq!(page.eval("document.getElementById('tail')"), "null");
    assert_eq!(page.eval("log.join('|')"), "inline:true:true|lang-ignored");

    let s1 = page.sink.take_scripts();
    assert_eq!(s1.len(), 1);
    assert_eq!(s1[0].url, "https://example.test/a.js");
    assert_eq!(s1[0].cors, Some(dom::ScriptCors::UseCredentials));
    assert_eq!(s1[0].module, None);

    page.deliver_script(
        s1[0].id,
        &s1[0].url,
        "log.push('ext-a:' + document.currentScript.id);",
    );
    // Delivering `a.js` automatically resumed parsing up to `b.js`.

    let s2 = page.sink.take_scripts();
    assert_eq!(s2.len(), 1);
    assert_eq!(s2[0].url, "https://example.test/b.js");
    page.deliver_script(
        s2[0].id,
        &s2[0].url,
        "log.push('ext-b:' + document.currentScript.id);",
    );
    assert_eq!(page.eval("!!document.getElementById('tail')"), "true");

    // Deferred SVG module script (`mod.js`) queued during parse.
    let s3 = page.sink.take_scripts();
    assert_eq!(s3.len(), 1);
    assert_eq!(s3[0].url, "https://example.test/mod.js");
    assert_eq!(s3[0].module, Some(dom::ModuleType::JavaScript));
    page.deliver_script(
        s3[0].id,
        &s3[0].url,
        "window.log.push('mod:' + String(document.currentScript));",
    );
    let frame = page.frame;
    while run_deferred_scripts(page.engine(), frame) {}

    assert_eq!(
        page.eval("log.join('|')"),
        "inline:true:true|lang-ignored|ext-a:s_href|ext-b:s_xlink|mod:null"
    );

    // Verify `SVGScriptElement` IDL surface and `[SameObject]` `SVGAnimatedString`.
    assert_eq!(
        page.eval(
            "(() => { \
               const sh = document.getElementById('s_href'); \
               const sx = document.getElementById('s_xlink'); \
               const sameObj = sh.href === sh.href && sh.href instanceof SVGAnimatedString; \
               const vals = [sh.href.baseVal, sh.href.animVal, sx.href.baseVal, sh.crossOrigin, sh.type]; \
               sh.type = 'text/javascript'; \
               sh.crossOrigin = 'anonymous'; \
               sx.href.baseVal = 'override.js'; \
               const noHtmlProps = !('src' in sh) && !('async' in sh) && !('defer' in sh) && !('text' in sh); \
               return [sameObj, ...vals, sh.type, sh.crossOrigin, sx.href.baseVal, sx.getAttribute('href'), noHtmlProps].join('|'); \
             })()"
        ),
        "true|a.js|a.js|b.js|use-credentials||text/javascript|anonymous|override.js|override.js|true"
    );
}

/// HTML documents execute embedded `<svg><script>` synchronously at parse
/// time (both `</script>` and self-closing `<script/>`), skip malformed
/// `<svg><script><g></script>`, execute dynamic and Shadow DOM SVG scripts
/// (including setting `href` / `xlink:href` / `href.baseVal` while connected),
/// never execute cloned fragment-parsed SVG scripts, and enforce CSP.
#[test]
fn svg_script_in_html_parser_dynamic_shadow_clone_and_csp() {
    let mut page = XmlPage::new("text/html");
    page.body(
        "<!DOCTYPE html><body>\
         <script>var log = [];</script>\
         <svg>\
           <script id=\"inline\">log.push('inline:' + !!document.getElementById('after') + ':' + document.currentScript.id);</script>\
           <script id=\"selfclose\" href=\"sc.js\"/>\
           <script id=\"broken\"><g>log.push('never-broken');</script>\
         </svg>\
         <p id=\"after\"></p>\
         </body>",
        true,
    );

    // Parser pauses at self-closing `<script href="sc.js"/>` BEFORE `<p id="after">`.
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    assert_eq!(page.eval("document.getElementById('after')"), "null");
    assert_eq!(page.eval("log.join('|')"), "inline:false:inline");

    let fetched = page.sink.take_scripts();
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].url, "https://example.test/sc.js");
    page.deliver_script(
        fetched[0].id,
        &fetched[0].url,
        "log.push('sc:' + !!document.getElementById('after'));",
    );
    assert_eq!(page.eval("log.join('|')"), "inline:false:inline|sc:false");
    assert_eq!(page.eval("!!document.getElementById('after')"), "true");

    // Dynamic inline, Shadow DOM, `href.baseVal`, `xlink:href`, and
    // fragment-parsed clone (must NOT execute).
    assert_eq!(
        page.eval(
            "(() => { \
               const NS = 'http://www.w3.org/2000/svg'; \
               const XLINK = 'http://www.w3.org/1999/xlink'; \
               const s1 = document.createElementNS(NS, 'script'); \
               s1.textContent = 'log.push(\"dyn-inline:\" + (document.currentScript === window._s1))'; \
               window._s1 = s1; \
               document.body.appendChild(s1); \
               const host = document.createElement('div'); \
               document.body.appendChild(host); \
               const sr = host.attachShadow({ mode: 'open' }); \
               const s2 = document.createElementNS(NS, 'script'); \
               s2.textContent = 'log.push(\"shadow:\" + String(document.currentScript))'; \
               sr.appendChild(s2); \
               const c = document.createElement('div'); \
               c.innerHTML = '<svg><script>log.push(\"frag-never\")<\\/script></svg>'; \
               document.body.appendChild(c.querySelector('script').cloneNode(true)); \
               const s3 = document.createElementNS(NS, 'script'); \
               document.body.appendChild(s3); \
               s3.href.baseVal = 'dyn-href.js'; \
               const s4 = document.createElementNS(NS, 'script'); \
               document.body.appendChild(s4); \
               s4.setAttributeNS(XLINK, 'xlink:href', 'dyn-xlink.js'); \
               return log.join('|'); \
             })()"
        ),
        "inline:false:inline|sc:false|dyn-inline:true|shadow:null"
    );

    page.send_scripts();
    let dyn_scripts = page.sink.take_scripts();
    assert_eq!(dyn_scripts.len(), 2);
    assert_eq!(dyn_scripts[0].url, "https://example.test/dyn-href.js");
    assert_eq!(dyn_scripts[1].url, "https://example.test/dyn-xlink.js");
    page.deliver_script(
        dyn_scripts[0].id,
        &dyn_scripts[0].url,
        "log.push('ran-href');",
    );
    page.deliver_script(
        dyn_scripts[1].id,
        &dyn_scripts[1].url,
        "log.push('ran-xlink');",
    );
    assert_eq!(
        page.eval("log.join('|')"),
        "inline:false:inline|sc:false|dyn-inline:true|shadow:null|ran-href|ran-xlink"
    );

    // CSP `script-src-elem 'nonce-ok'` blocks un-nonced SVG `<script>` and
    // allows nonced SVG `<script>`.
    let mut csp_page = XmlPage::new("image/svg+xml");
    let own = site::csp::SelfSource::of_url(&url::Url::parse(URL).unwrap());
    let policies: std::sync::Arc<[site::csp::Policy]> = [site::csp::Policy::parse(
        "script-src-elem 'nonce-ok'",
        site::csp::Disposition::Enforce,
        site::csp::Delivery::Header,
        &own,
    )]
    .into();
    let doc_root = csp_page._document.clone();
    csp_page.engine().dom_mut().mutate(|cx| {
        cx.set_document_content_security_policies(doc_root.get(cx.gc), policies);
    });
    csp_page.body(
        "<svg xmlns=\"http://www.w3.org/2000/svg\">\
         <script>window.blocked = true;</script>\
         <script nonce=\"ok\">window.allowed = true;</script>\
         </svg>",
        true,
    );
    assert_eq!(csp_page.parse(), ParseOutcome::Parsed);
    assert_eq!(
        csp_page.eval("[window.blocked, window.allowed].join('|')"),
        "|true"
    );
}
