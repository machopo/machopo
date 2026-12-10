//! `document.write()` and `writeln()` in a document its parser is
//! loading: what a script the parser stopped at writes is in the tree as
//! the call returns, before the markup after the script; a script written
//! runs in the call (it may write too, so deep), an external one makes
//! the parser wait, the rest read after it; a custom element written is
//! upgraded before the call goes on. With no insertion point it does
//! nothing; in an XML document, and while the parser constructs a custom
//! element, it throws.
//!
//! `document.open()` and `close()`: `open()` empties the document, erases
//! its listeners and gives it a parser that reads what script writes,
//! whatever parser it had; `close()` ends that parser, the document
//! interactive as it returns and the rest of its end in a task.

use std::time::{Duration, Instant};

use dom::{LoadedScript, ScriptFetch};
use dom_api::LoadSink;
use dom_api::document_loader::{ParseOutcome, ParseRun};
use dom_api::{ClassicScript, EngineSettings, ScriptEngine};

const URL: &str = "https://example.test/a/";

/// A frame's document as its host loads it: its loader given the body a
/// piece at a time, its parser run as the host's tasks run it.
struct Page {
    // Before the engine: the roots drop first.
    _document: dom::NodeRoot,
    engine: Option<Box<dyn ScriptEngine>>,
    frame: dom_api::FrameId,
    tokens: dom::TaskTokens,
}

impl Page {
    /// A new document, none of its body come yet.
    fn new() -> Self {
        Self::of_type("text/html")
    }

    /// A new document of `mime_type`, none of its body come yet.
    fn of_type(mime_type: &str) -> Self {
        let mut engine = Box::new(dom_js::V8Engine::new(EngineSettings { web_tests: true }));
        let tokens = dom::TaskTokens::new();
        engine.dom_mut().set_task_waker(tokens.waker());
        let page = engine.create_page();
        let local = dom_api::new_frame_token();
        let frame = engine.create_local_root(page, local, dom_api::DevToolsFrameToken(local.0));
        let document = engine
            .create_window(frame, URL, Instant::now())
            .expect("a window");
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
        }
    }

    /// The whole of `html` loaded: parsed as far as it goes.
    fn load(html: &str) -> Self {
        let mut page = Self::new();
        page.body(html, true);
        page.parse();
        page
    }

    fn engine(&mut self) -> &mut dyn ScriptEngine {
        self.engine.as_deref_mut().expect("the engine")
    }

    /// The body's next piece (`last`: its end).
    fn body(&mut self, html: &str, last: bool) {
        let frame = self.frame;
        let loader = self.engine().document_loader(frame).expect("its loader");
        loader.body_data(html.as_bytes(), last);
        if last {
            loader.body_ended(false);
        }
    }

    /// The parser run till it stops for something other than its budget.
    fn parse(&mut self) -> ParseOutcome {
        let run = ParseRun {
            budget: &|_| Duration::from_secs(60),
            after_script: Duration::from_secs(60),
            slice: 1 << 14,
            input_waits: &|| false,
        };
        loop {
            let engine = self.engine.take().expect("the engine");
            let (outcome, engine) = dom_api::document_loader::parse(engine, self.frame, &run);
            self.engine = Some(engine);
            if outcome != ParseOutcome::Yielded {
                return outcome;
            }
        }
    }

    /// The tasks due run, each by its number as the host's scheduler
    /// does (a parser's task runs its parser), till none is.
    fn tasks(&mut self) {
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
                let engine = self.engine.take().expect("the engine");
                let (_, engine) = dom_api::document_loader::run_dom_task(engine, number, &run);
                self.engine = Some(engine);
            }
        }
    }

    /// `source` run as a script of its own, no parser's.
    fn run(&mut self, source: &str) {
        let frame = self.frame;
        self.engine().run_classic_script(
            frame,
            &ClassicScript {
                source,
                url: URL,
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
            },
        );
    }

    /// What the expression `source` gives, as a string.
    fn eval(&mut self, source: &str) -> String {
        self.run(&format!(
            "testRunner.reportHarnessResults(String({source}));"
        ));
        self.engine().take_harness_results().expect("reported")
    }

    /// The scripts the DOM queued to fetch, taken.
    fn fetches(&mut self) -> Vec<ScriptFetch> {
        self.engine().dom_mut().take_script_fetches()
    }

    /// `fetch`'s script handed back: `source`.
    fn fetched(&mut self, fetch: &ScriptFetch, source: &str) {
        let loaded = LoadedScript {
            source: source.to_owned(),
            url: fetch.request.url.clone(),
            muted: false,
        };
        self.engine()
            .dom_mut()
            .mutate(|cx| cx.script_fetched(fetch.key, Some(loaded)));
    }

    /// The body's children, each as its id, or its tag name, or (a text
    /// node) its text quoted.
    fn body_children(&mut self) -> String {
        self.eval(
            "[...document.body.childNodes].map(n => n.nodeType === 3 ? JSON.stringify(n.data) \
             : n.id || n.localName).join(' ')",
        )
    }
}

/// What is written is parsed before the call returns, and goes before the
/// markup after the script that wrote it.
#[test]
fn what_is_written_is_parsed_in_the_call() {
    let mut page = Page::load(
        "<body><script id=s>\
         document.write('<p id=w>x</p>tail');\
         var seen = [document.getElementById('w') !== null, document.body.lastChild.data, \
                     document.getElementById('after')];\
         </script><p id=after></p>",
    );
    assert_eq!(page.eval("seen.join()"), "true,tail,");
    assert_eq!(page.body_children(), "s w \"tail\" after");
    assert_eq!(page.eval("document.readyState"), "interactive");
}

/// Its arguments are one string; `writeln` ends it with a line feed; none
/// write nothing (`writeln`: the line feed).
#[test]
fn the_arguments_are_one_string() {
    let mut page = Page::load(
        "<body><pre id=p><script>\
         document.write('<i id=', 'a', '></i>', 1, null);\
         document.write();\
         document.writeln('x', 'y');\
         document.writeln();\
         document.write('z');\
         </script></pre>",
    );
    assert_eq!(
        page.eval("JSON.stringify(document.getElementById('p').lastChild.data)"),
        "\"1nullxy\\n\\nz\""
    );
    assert_eq!(page.eval("document.getElementById('a').localName"), "i");
}

/// A script written runs as the parser reaches its end tag, in the call:
/// it sees what was written before it and not what comes after it,
/// `currentScript` it meanwhile and the writing script after; what it
/// writes goes before the rest of what its writer wrote.
#[test]
fn a_written_script_runs_in_the_call() {
    let mut page = Page::load(
        "<body><script id=outer>var log = [];\
         log.push('before');\
         document.write('<i id=x></i><script id=inner>\
           log.push(document.currentScript.id, !!document.getElementById(\"x\"), \
                    !!document.getElementById(\"y\"));\
           document.write(\"<b id=nested></b>\");\
           log.push(!!document.getElementById(\"nested\"));\
           <\\/script><i id=y></i>');\
         log.push('after', document.currentScript.id, !!document.getElementById('y'));\
         </script><p id=end></p>",
    );
    assert_eq!(
        page.eval("log.join()"),
        "before,inner,true,false,true,after,outer,true"
    );
    assert_eq!(page.body_children(), "outer x inner nested y end");
    assert_eq!(page.eval("document.currentScript"), "null");
}

/// What a written script throws is reported, and the call goes on.
#[test]
fn what_a_written_script_throws_is_reported() {
    let mut page = Page::load(
        "<body><script>var log = [];\
         onerror = message => { log.push(message); return true; };\
         document.write('<script>throw new Error(\"written\")<\\/script><i id=y></i>');\
         log.push(!!document.getElementById('y'));\
         </script>",
    );
    assert_eq!(page.eval("log.join()"), "Uncaught Error: written,true");
}

/// An external script written makes the parser wait: what follows it in
/// that call, and what the script writes after, are read once it ran, in
/// the order written, before the document's own markup; it may write
/// too, at its place.
#[test]
fn a_written_external_script_blocks_what_follows() {
    let mut page = Page::new();
    page.body(
        "<body><script id=s>var log = [];\
         const has = id => !!document.getElementById(id);\
         document.write('<i id=a></i><script id=ext src=\"x.js\"><\\/script><i id=b></i>');\
         log.push('s:' + [has('a'), has('ext'), has('b')]);\
         document.write('<i id=c></i><script>log.push(\"c:\" + has(\"c\"))<\\/script>');\
         log.push('s:' + has('c'));\
         </script><i id=d></i>",
        true,
    );
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    assert_eq!(page.eval("log.join(' ')"), "s:true,true,false s:false");
    assert_eq!(page.body_children(), "s a ext");
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 1, "the written script is fetched");
    assert_eq!(fetches[0].request.url, "https://example.test/a/x.js");
    page.fetched(
        &fetches[0],
        "log.push('x:' + [has('b'), document.currentScript.id]); document.write('<i id=e></i>'); \
         log.push('x:' + has('e'));",
    );
    assert_eq!(page.parse(), ParseOutcome::Parsed);
    assert_eq!(
        page.eval("log.join(' ')"),
        "s:true,true,false s:false x:false,ext x:true c:true"
    );
    assert_eq!(page.body_children(), "s a ext e b c script d");
}

/// A deferred script written doesn't block: it runs after parsing.
#[test]
fn a_written_deferred_script_waits_for_no_one() {
    let mut page = Page::new();
    page.body(
        "<body><script id=s>var log = [];\
         document.write('<script id=d defer src=\"d.js\"><\\/script><i id=b></i>');\
         log.push(!!document.getElementById('b'));\
         </script><i id=end></i>",
        true,
    );
    let fetches = page.fetches();
    assert!(
        fetches.is_empty(),
        "nothing asked for before the parser ran"
    );
    page.parse();
    assert_eq!(page.eval("log.join()"), "true");
    assert_eq!(page.body_children(), "s d b end");
}

/// A call nested deeper than `dom::MAX_WRITE_DEPTH` writes nothing; the
/// next from outside writes again.
#[test]
fn calls_nest_only_so_deep() {
    let mut page = Page::load(
        "<body><script>var calls = 0;\
         function again() { calls += 1; document.write('<script>again()<\\/script>'); }\
         again();\
         var written = document.querySelectorAll('script').length - 1;\
         document.write('<i id=ok></i>');\
         </script>",
    );
    let max = dom::MAX_WRITE_DEPTH;
    assert_eq!(page.eval("calls"), (max + 1).to_string());
    assert_eq!(page.eval("written"), max.to_string());
    assert_eq!(page.eval("!!document.getElementById('ok')"), "true");
}

/// With no insertion point it writes nothing: the parser waiting for its
/// body with none of its scripts running, the document parsed, or a
/// document no parser fills.
#[test]
fn nothing_is_written_with_no_insertion_point() {
    let mut page = Page::new();
    // Its scripts ran, one that wrote another: none is running now.
    page.body(
        "<body><script>document.write('<script>1<\\/script>')</script><p id=first></p>",
        false,
    );
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    page.run("document.write('<p id=waiting></p>')");
    page.body("<p id=last></p>", true);
    assert_eq!(page.parse(), ParseOutcome::Parsed);
    assert_eq!(page.body_children(), "script script first last");
    page.run(
        "document.write('<p id=parsed></p>'); \
         var other = document.implementation.createHTMLDocument(''); \
         other.write('<p id=other></p>');",
    );
    assert_eq!(page.body_children(), "script script first last");
    assert_eq!(page.eval("other.body.childNodes.length"), "0");
}

/// A deferred script, run after the parser finished, has none either.
#[test]
fn a_deferred_script_has_no_insertion_point() {
    let mut page = Page::new();
    page.body(
        "<body><script defer src=\"d.js\"></script><p id=end></p>",
        true,
    );
    page.parse();
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 1);
    page.fetched(&fetches[0], "document.write('<p id=late></p>');");
    page.parse();
    let frame = page.frame;
    while dom_api::document_loader::run_deferred_scripts(page.engine(), frame) {}
    assert_eq!(page.body_children(), "script end");
}

/// An XHTML document's throws too, in a script its parser runs: it is
/// an XML document to script.
#[test]
fn an_xhtml_document_throws() {
    let mut page = Page::of_type("application/xhtml+xml");
    page.body(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><script>\
         var thrown = 'none';\
         try { document.write('<i id=\"w\"></i>'); } catch (e) { thrown = e.name; }\
         </script></body></html>",
        true,
    );
    page.parse();
    assert_eq!(page.eval("thrown"), "InvalidStateError");
    assert_eq!(page.eval("document.getElementById('w')"), "null");
}

/// An XML document's throws an `InvalidStateError`, whatever is written.
#[test]
fn an_xml_document_throws() {
    let mut page = Page::load("<body>");
    assert_eq!(
        page.eval(
            "(() => { const names = []; \
               for (const f of [d => d.write('x'), d => d.writeln('x'), d => d.write()]) { \
                 try { f(new Document()); names.push('none'); } catch (e) { names.push(e.name); } \
               } return names.join(); })()"
        ),
        "InvalidStateError,InvalidStateError,InvalidStateError"
    );
}

/// A custom element whose name is defined, written: upgraded as the
/// parser stops, before a script written after it runs and before the
/// call returns, its callbacks called then (its attributes and children
/// already there); `document.write()` in them throws.
#[test]
fn a_written_custom_element_is_upgraded_in_the_call() {
    let mut page = Page::load(
        "<body><script>var log = [];\
         class XA extends HTMLElement {\
           static observedAttributes = ['t'];\
           constructor() { super(); log.push('constructed:' + this.id);\
             try { document.write('<i id=never></i>'); log.push('wrote'); }\
             catch (e) { log.push(e.name); } }\
           connectedCallback() { log.push('connected:' + this.id + ':' + this.childNodes.length); }\
           attributeChangedCallback(name, before, value) { log.push(name + '=' + value); }\
         }\
         customElements.define('x-a', XA);\
         document.write('<x-a id=one t=1><b></b></x-a>\
           <script>log.push(\"script:\" + (document.getElementById(\"one\") instanceof XA))<\\/script>\
           <x-a id=two></x-a><x-a id=three></x-a>');\
         log.push('returned:' + (document.getElementById('three') instanceof XA));\
         document.write('<i id=again></i>');\
         </script>",
    );
    // Those of one run of the parser in the order it inserted them.
    assert_eq!(
        page.eval("log.join(' ')"),
        "constructed:one InvalidStateError t=1 connected:one:1 script:true \
         constructed:two InvalidStateError connected:two:0 \
         constructed:three InvalidStateError connected:three:0 returned:true"
    );
    assert_eq!(page.eval("document.getElementById('never')"), "null");
    // Out of the callbacks it writes again.
    assert_eq!(page.eval("!!document.getElementById('again')"), "true");
}

/// While the parser constructs a custom element of the document's own
/// markup, `document.write()` throws, in its constructor and in the
/// reactions its attributes enqueue; after, it writes again.
#[test]
fn it_throws_while_the_parser_constructs_a_custom_element() {
    let mut page = Page::load(
        "<body><script>var log = [];\
         const attempt = from => { try { document.write('<i id=never></i>'); log.push(from + ':wrote'); }\
           catch (e) { log.push(from + ':' + e.name); } };\
         customElements.define('x-b', class extends HTMLElement {\
           static observedAttributes = ['t'];\
           constructor() { super(); attempt('constructor'); }\
           attributeChangedCallback() { attempt('attribute'); }\
         });\
         </script><x-b t=1></x-b><script>document.write('<i id=after></i>');</script>",
    );
    assert_eq!(
        page.eval("log.join(' ')"),
        "constructor:InvalidStateError attribute:InvalidStateError"
    );
    assert_eq!(page.eval("document.getElementById('never')"), "null");
    assert_eq!(page.eval("!!document.getElementById('after')"), "true");
}

/// An iframe written has its browsing context before a script written
/// after it runs.
#[test]
fn a_written_iframe_has_its_window_at_once() {
    let mut page = Page::load(
        "<body><script>var log = [];\
         document.write('<iframe id=f></iframe>\
           <script>log.push(!!document.getElementById(\"f\").contentWindow, frames.length)<\\/script>');\
         log.push(frames.length);\
         </script>",
    );
    assert_eq!(page.eval("log.join()"), "true,1,1");
}

/// The lines of what is written aren't the document's: an error in a
/// script after it is on its line of the source, and one in a written
/// script on the line the parser was stopped at, its writer's end tag's.
#[test]
fn written_lines_are_not_the_documents() {
    let mut page = Page::load(
        "<body>\n<script>var lines = [];\n\
         onerror = (message, url, line) => { lines.push(line); return true; };\n\
         document.write('\\n\\n\\n<script>throw 1<\\/script>\\n\\n');\n\
         </script>\n<script>throw 2</script>",
    );
    assert_eq!(page.eval("lines.join()"), "5,6");
}

/// A load sink that records the scripts it is asked for.
#[derive(Default, Clone)]
struct ScriptSink(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl LoadSink for ScriptSink {
    fn start_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn start_image_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: dom::NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }

    fn start_script_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: dom::NodeId,
        request: &dom::ScriptRequest,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let mut sent = self.0.borrow_mut();
        sent.push(request.url.clone());
        Some(u64::try_from(sent.len()).expect("fewer than 2^64 requests"))
    }

    fn start_sheet_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: dom::NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        let mut sent = self.0.borrow_mut();
        sent.push(url.to_owned());
        Some(u64::try_from(sent.len()).expect("fewer than 2^64 requests"))
    }

    fn register_blob_url(&self, _: dom_api::FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: dom_api::FrameId) {}
}

/// An external script written is asked for as it is prepared, in the
/// call, as one of the document's own markup is.
#[test]
fn a_written_external_script_is_asked_for_at_once() {
    let mut page = Page::new();
    let sink = ScriptSink::default();
    let frame = page.frame;
    page.engine()
        .local_root(frame)
        .expect("its local root")
        .set_load_sink(Box::new(sink.clone()));
    page.body(
        "<body><script>document.write('<script src=\"x.js\"><\\/script>');</script>",
        true,
    );
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    assert_eq!(*sink.0.borrow(), ["https://example.test/a/x.js"]);
}

/// A module script written is its document's as any the parser makes:
/// deferred, it runs once the document is parsed, after what was written
/// with it.
#[test]
fn a_written_module_script_runs_after_parsing() {
    let mut page = Page::load(
        "<body><script>var log = [];\
         document.write('<script type=module>log.push(\"module:\" + !!document.getElementById(\"end\"))<\\/script><i id=y></i>');\
         log.push('wrote:' + !!document.getElementById('y'));\
         </script><i id=end></i>",
    );
    assert_eq!(page.eval("log.join()"), "wrote:true,module:true");
}

/// A script that logs the document's readiness changes and the events of
/// its end into `log`: for after `document.open()`, which erases the
/// listeners added before it.
const LOG_THE_END: &str = "var log = []; \
    document.addEventListener('readystatechange', () => log.push(document.readyState)); \
    document.addEventListener('DOMContentLoaded', () => log.push('DOMContentLoaded')); \
    addEventListener('load', () => log.push('load'));";

/// `open()` empties the document and gives back the document, loading
/// again; what is written then is parsed in each call, a tag across two.
#[test]
fn open_empties_the_document_for_what_is_written() {
    let mut page = Page::load("<body><p id=old></p>");
    page.tasks();
    assert_eq!(page.eval("document.readyState"), "complete");
    page.run("var same = document.open() === document; var empty = document.childNodes.length;");
    assert_eq!(
        page.eval("[same, empty, document.readyState].join()"),
        "true,0,loading"
    );
    page.run("document.write('<p id=a></p><p id='); var before = document.body.childNodes.length;");
    page.run("document.write('b></p>text');");
    assert_eq!(page.eval("before"), "1");
    assert_eq!(page.body_children(), "a b \"text\"");
    assert_eq!(page.eval("document.getElementById('old')"), "null");
}

/// `close()` ends the parser `open()` made: the document is interactive
/// as it returns, and `DOMContentLoaded` and `load` come in tasks after.
/// Nothing is written after it, and closing again does nothing.
#[test]
fn close_ends_the_parser_and_the_rest_is_a_task() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run(&format!(
        "document.open(); {LOG_THE_END} document.write('<p id=a>'); document.close(); \
         var after = log.join() + ' ' + document.readyState;"
    ));
    assert_eq!(page.eval("after"), "interactive interactive");
    // The parser closed the open elements.
    assert_eq!(page.body_children(), "a");
    page.run("document.write('<p id=late></p>'); document.close();");
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "interactive,DOMContentLoaded,complete,load"
    );
    assert_eq!(page.body_children(), "a");
}

/// `close()` runs the parser to the end of what was written: a document
/// with nothing written has its `html`, `head` and `body` as it returns,
/// and a tag cut short is dropped.
#[test]
fn close_reads_to_the_end_of_what_is_written() {
    let mut page = Page::load("<body><p id=old></p>");
    page.tasks();
    page.run("document.open(); var none = document.documentElement; document.close();");
    assert_eq!(page.eval("none"), "null");
    assert_eq!(
        page.eval("document.documentElement.outerHTML"),
        "<html><head></head><body></body></html>"
    );
    page.run("document.open(); document.write('<title>a title'); document.close();");
    assert_eq!(page.eval("document.title"), "a title");
    assert_eq!(
        page.eval("String(document.body)"),
        "[object HTMLBodyElement]"
    );
}

/// `open()` erases the listeners and handlers of the document, its
/// descendants and its window.
#[test]
fn open_erases_listeners_and_handlers() {
    let mut page = Page::load("<body><p id=old></p>");
    page.tasks();
    page.run(
        "var heard = []; var old = document.getElementById('old'); \
         document.addEventListener('ping', () => heard.push('document')); \
         document.onclick = () => heard.push('document handler'); \
         addEventListener('ping', () => heard.push('window')); \
         onresize = () => heard.push('window handler'); \
         old.addEventListener('ping', () => heard.push('element')); \
         old.attachShadow({mode: 'open'}).addEventListener('ping', () => heard.push('shadow')); \
         var inner = old.shadowRoot.appendChild(document.createElement('b')); \
         inner.onclick = () => heard.push('inner handler'); \
         document.open(); \
         for (const target of [document, window, old, old.shadowRoot, inner]) { \
           target.dispatchEvent(new Event('ping')); \
           target.dispatchEvent(new Event('click')); \
           target.dispatchEvent(new Event('resize')); \
         }",
    );
    assert_eq!(page.eval("heard.join()"), "");
    assert_eq!(
        page.eval("[document.onclick, onresize, inner.onclick].join()"),
        ",,"
    );
}

/// A document of another parser's, still loading: `open()` takes its
/// parser's place, and what comes of its body after is dropped.
#[test]
fn open_replaces_a_parser_that_is_loading() {
    let mut page = Page::new();
    page.body("<body><p id=first></p>", false);
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    page.run(&format!(
        "document.open(); {LOG_THE_END} document.write('<p id=written></p>');"
    ));
    page.body("<p id=late></p>", true);
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    page.tasks();
    assert_eq!(page.body_children(), "written");
    assert_eq!(page.eval("log.join() + document.readyState"), "loading");
    page.run("document.close()");
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "interactive,DOMContentLoaded,complete,load"
    );
}

/// The scripts the parser it replaces waited for, and was to run once
/// parsed, never run, and the document's `load` doesn't wait for them.
#[test]
fn open_lets_go_of_the_scripts_the_old_parser_waited_for() {
    let mut page = Page::new();
    page.body(
        "<body><script defer src=\"d.js\"></script><script src=\"b.js\"></script>",
        false,
    );
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 2);
    // The end of the body, which the parser didn't take yet: dropped with
    // it, and no end of the new parser's input.
    page.body("<p id=late></p>", true);
    page.run(&format!(
        "var ran = []; document.open(); {LOG_THE_END} document.write('<p id=w></p>');"
    ));
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    assert_eq!(page.body_children(), "w");
    page.run("document.close();");
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "interactive,DOMContentLoaded,complete,load"
    );
    for fetch in &fetches {
        page.fetched(fetch, "ran.push(1);");
    }
    assert_eq!(page.parse(), ParseOutcome::Stopped);
    page.tasks();
    assert_eq!(page.eval("ran.length"), "0");
    assert_eq!(page.body_children(), "w");
}

/// While one of the parser's scripts runs, `open()` does nothing, and so
/// does `close()` of a parser no script made.
#[test]
fn a_parsers_script_opens_and_closes_nothing() {
    let mut page = Page::load(
        "<body><p id=a></p><script>var same = document.open() === document; document.close(); \
         document.write('<p id=w></p>');</script><p id=b></p>",
    );
    assert_eq!(page.body_children(), "a script w b");
    assert_eq!(page.eval("same"), "true");
    // Parsed, it has no parser of script's to close.
    page.tasks();
    page.run(&format!("{LOG_THE_END} document.close();"));
    page.tasks();
    assert_eq!(page.eval("log.join()"), "");
}

/// `close()` doesn't end a parser no script made, called by one of its
/// scripts or by any other: the rest of its body is parsed as it comes.
#[test]
fn close_leaves_a_parser_no_script_made() {
    let mut loading = Page::new();
    loading.body(
        "<body><script>document.close();</script><p id=a></p>",
        false,
    );
    assert_eq!(loading.parse(), ParseOutcome::WaitsForBody);
    loading.run("document.close();");
    loading.body("<p id=b></p>", true);
    assert_eq!(loading.parse(), ParseOutcome::Parsed);
    assert_eq!(loading.body_children(), "script a b");
}

/// In an XML document both throw, and while the parser constructs a
/// custom element.
#[test]
fn open_and_close_throw_where_write_does() {
    let mut page = Page::of_type("application/xhtml+xml");
    page.body(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p id=\"kept\"></p></body></html>",
        true,
    );
    page.parse();
    page.tasks();
    page.run(
        "var thrown = []; \
         for (const member of ['open', 'close']) { \
           try { document[member](); thrown.push('none'); } catch (e) { thrown.push(e.name); } \
         }",
    );
    assert_eq!(
        page.eval("thrown.join()"),
        "InvalidStateError,InvalidStateError"
    );
    assert_eq!(page.eval("!!document.getElementById('kept')"), "true");

    let mut page = Page::load(
        "<body><script>var thrown = []; \
         customElements.define('x-c', class extends HTMLElement { \
           constructor() { super(); \
             for (const member of ['open', 'close']) { \
               try { document[member](); thrown.push('none'); } catch (e) { thrown.push(e.name); } \
             } \
           } \
         });</script><x-c></x-c><p id=after></p>",
    );
    assert_eq!(
        page.eval("thrown.join()"),
        "InvalidStateError,InvalidStateError"
    );
    assert_eq!(page.body_children(), "script x-c after");
}

/// A script written to a parser of script's runs in the call; if it
/// closes the document, the parser reads the rest of what was written
/// and ends as the call returns.
#[test]
fn a_written_script_may_close_the_document() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run(&format!(
        "document.open(); {LOG_THE_END} \
         document.write('<p id=a></p><script>document.close(); \
           log.push(\"in:\" + document.readyState)<\\/script><p id=b></p>'); \
         var after = document.readyState;"
    ));
    assert_eq!(page.eval("after"), "interactive");
    assert_eq!(page.body_children(), "a script b");
    assert_eq!(page.eval("log.join()"), "in:loading,interactive");
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "in:loading,interactive,DOMContentLoaded,complete,load"
    );
}

/// An external script written to a parser of script's makes it wait:
/// `close()` ends it only once that ran, and what was written after it
/// is read then.
#[test]
fn close_waits_for_the_script_the_parser_waits_for() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run(&format!(
        "document.open(); {LOG_THE_END} \
         document.write('<script src=\"x.js\"><\\/script><p id=after></p>'); document.close();"
    ));
    page.tasks();
    assert_eq!(page.eval("log.join() + document.readyState"), "loading");
    assert_eq!(page.eval("document.getElementById('after')"), "null");
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 1);
    page.fetched(&fetches[0], "log.push('x:' + document.readyState);");
    assert_eq!(page.parse(), ParseOutcome::Parsed);
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "x:loading,interactive,DOMContentLoaded,complete,load"
    );
    assert_eq!(page.eval("!!document.getElementById('after')"), "true");
}

/// A deferred script written runs after `close()`, in the task of the
/// document's end, before `DOMContentLoaded`.
#[test]
fn a_deferred_script_runs_in_the_task_after_close() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run(&format!(
        "document.open(); {LOG_THE_END} \
         document.write('<script defer src=\"d.js\"><\\/script><p id=p></p>'); document.close();"
    ));
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 1);
    page.fetched(&fetches[0], "log.push('deferred');");
    assert_eq!(page.eval("log.join()"), "interactive");
    page.tasks();
    assert_eq!(
        page.eval("log.join()"),
        "interactive,deferred,DOMContentLoaded,complete,load"
    );
}

/// A sheet that blocks scripts holds back an inline script written to a
/// parser of script's by a script that is no parser's, and what was
/// written after it; written by one of the parser's own scripts, it runs
/// at once.
#[test]
fn a_sheet_blocks_a_script_written_from_outside_the_parser() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run("document.open(); document.write('<link id=sheet rel=stylesheet href=a.css><body>');");
    let document = page._document.clone();
    page.engine().dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        let link = cx.element_by_id(document, "sheet").expect("the link");
        cx.sheet_sent(
            link,
            7,
            dom::SentSheet {
                link: cx.node_id(link),
                document: cx.node_id(document),
                url: "https://example.test/a/a.css".to_owned(),
                blocks_render: true,
                blocks_scripts: true,
            },
        );
    });
    page.run(
        "var log = []; \
         document.write('<script>log.push(\"outer\"); \
           document.write(\"<script>log.push(\\\\\"inner\\\\\")<\\\\/script>\"); \
           log.push(\"outer end\")<\\/script><p id=after></p>'); \
         log.push('returned');",
    );
    assert_eq!(page.eval("log.join()"), "returned");
    assert_eq!(page.eval("document.getElementById('after')"), "null");
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    page.engine().dom_mut().mutate(|cx| {
        cx.take_sent_sheet(7).expect("sent");
    });
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    assert_eq!(page.eval("log.join()"), "returned,outer,inner,outer end");
    assert_eq!(page.eval("!!document.getElementById('after')"), "true");
}

/// A sheet written is asked for before the script written after it is
/// prepared, in the same call: written by a script that is no parser's,
/// the script waits for it, with what was written after.
#[test]
fn a_sheet_written_blocks_the_script_written_with_it() {
    let mut page = Page::load("<body>");
    page.tasks();
    let sink = ScriptSink::default();
    let frame = page.frame;
    page.engine()
        .local_root(frame)
        .expect("its local root")
        .set_load_sink(Box::new(sink.clone()));
    page.run(
        "document.open(); var log = []; \
         document.write('<link rel=stylesheet href=a.css><body>\
           <script>log.push(\"ran\")<\\/script><p id=after></p>'); \
         log.push('returned');",
    );
    assert_eq!(*sink.0.borrow(), ["https://example.test/a/a.css"]);
    assert_eq!(page.eval("log.join()"), "returned");
    assert_eq!(page.eval("document.getElementById('after')"), "null");
    assert_eq!(page.parse(), ParseOutcome::WaitsForScript);
    page.engine().dom_mut().mutate(|cx| {
        cx.take_sent_sheet(1).expect("sent");
    });
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    assert_eq!(page.eval("log.join()"), "returned,ran");
    assert_eq!(page.eval("!!document.getElementById('after')"), "true");
}

/// Written by one of the parser's scripts, the script written after a
/// sheet runs at once, whatever the sheet: the parser's script nesting
/// level is above one.
#[test]
fn a_sheet_written_by_a_parsers_script_blocks_no_script_written_with_it() {
    let mut page = Page::new();
    let sink = ScriptSink::default();
    let frame = page.frame;
    page.engine()
        .local_root(frame)
        .expect("its local root")
        .set_load_sink(Box::new(sink.clone()));
    page.body(
        "<body><script>var log = []; \
         document.write('<link rel=stylesheet href=a.css>\
           <script>log.push(\"inner\")<\\/script>'); \
         log.push('outer end');</script>",
        true,
    );
    page.parse();
    assert_eq!(*sink.0.borrow(), ["https://example.test/a/a.css"]);
    assert_eq!(page.eval("log.join()"), "inner,outer end");
}

/// The `load` task queued before `open()` does nothing as it comes: the
/// document is loading again.
#[test]
fn open_drops_the_load_that_was_to_come() {
    let mut page = Page::load("<body>");
    page.run(&format!("document.open(); {LOG_THE_END}"));
    page.tasks();
    assert_eq!(page.eval("log.join() + document.readyState"), "loading");
}

/// A `readystatechange` listener that opens the document again as
/// `close()` makes it interactive: the end that was to come doesn't.
#[test]
fn a_listener_may_open_it_again_as_it_closes() {
    let mut page = Page::load("<body>");
    page.tasks();
    page.run(&format!(
        "document.open(); {LOG_THE_END} var again = false; \
         document.addEventListener('readystatechange', () => {{ \
           if (!again) {{ again = true; document.open(); document.write('<p id=second></p>'); }} \
         }}); \
         document.write('<p id=first></p>'); document.close();"
    ));
    page.tasks();
    assert_eq!(
        page.eval("log.join() + ' ' + document.readyState"),
        "interactive loading"
    );
    assert_eq!(page.body_children(), "second");
    // Its new parser waits for what script writes next.
    assert_eq!(page.parse(), ParseOutcome::WaitsForBody);
    page.run("document.write('<p id=third></p>');");
    assert_eq!(page.body_children(), "second third");
}

/// A mutation observer's callback, run in the microtask checkpoint
/// before the parser prepares a script, opens the document: the script
/// isn't run, and the parser that stopped at it parses no more.
#[test]
fn a_microtask_opens_it_before_a_script_is_prepared() {
    let mut page = Page::new();
    page.body(
        "<body><script>var opened = false; var ran = false; \
         new MutationObserver(() => { \
           if (opened) return; opened = true; \
           document.open(); document.write('<p id=written></p>'); \
         }).observe(document, {childList: true, subtree: true});</script>\
         <p id=parsed></p><script>ran = true;</script><p id=late></p>",
        true,
    );
    assert_eq!(page.parse(), ParseOutcome::Stopped);
    assert_eq!(page.eval("ran"), "false");
    assert_eq!(page.body_children(), "written");
    assert_eq!(page.eval("document.readyState"), "loading");
    // The parser `open()` made is still the document's: the run that was
    // going left it alone.
    page.run("document.write('<p id=more></p>');");
    assert_eq!(page.body_children(), "written more");
}

/// The document opened is in no-quirks mode till what is written says
/// otherwise, and its iframes go with its children.
#[test]
fn open_resets_the_quirks_mode_and_removes_the_frames() {
    let mut page = Page::load("<body><iframe></iframe>");
    page.tasks();
    assert_eq!(
        page.eval("document.compatMode + frames.length"),
        "BackCompat1"
    );
    page.run("document.open();");
    assert_eq!(
        page.eval("document.compatMode + frames.length"),
        "CSS1Compat0"
    );
    page.run("document.write('<p>');");
    assert_eq!(page.eval("document.compatMode"), "BackCompat");
    page.run("document.open(); document.write('<!doctype html><p>');");
    assert_eq!(page.eval("document.compatMode"), "CSS1Compat");
}

/// A microtask run before the parser constructs a custom element opens
/// the document: the parser that was running is the document's no more,
/// and what is written after goes to the new one.
#[test]
fn a_microtask_opens_it_before_a_custom_element_is_constructed() {
    let mut page = Page::new();
    page.body(
        "<body><script>var opened = false; \
         customElements.define('x-o', class extends HTMLElement {}); \
         new MutationObserver(() => { \
           if (opened) return; opened = true; \
           document.open(); document.write('<p id=written></p>'); \
         }).observe(document, {childList: true, subtree: true});</script>\
         <p id=parsed></p><x-o></x-o><p id=late></p>",
        true,
    );
    assert_eq!(page.parse(), ParseOutcome::Stopped);
    page.run("document.write('<p id=more></p>');");
    assert_eq!(page.body_children(), "written more");
}

/// A deferred script opens the document: `DOMContentLoaded` doesn't
/// follow it, the document loading again.
#[test]
fn a_deferred_script_opens_the_document() {
    let mut page = Page::new();
    page.body(
        "<body><script defer src=\"d.js\"></script><p id=old></p>",
        true,
    );
    page.parse();
    let fetches = page.fetches();
    assert_eq!(fetches.len(), 1);
    page.fetched(
        &fetches[0],
        &format!("document.open(); {LOG_THE_END} document.write('<p id=w></p>');"),
    );
    let frame = page.frame;
    while dom_api::document_loader::run_deferred_scripts(page.engine(), frame) {}
    page.tasks();
    assert_eq!(page.eval("log.join() + document.readyState"), "loading");
    assert_eq!(page.body_children(), "w");
}

/// A `load` listener opens the document, writes and closes it: the load
/// that was ending ends no further, and the document's end comes whole
/// once more.
#[test]
fn a_load_listener_opens_the_document() {
    let mut page = Page::load(
        "<body><script>var opened = false; addEventListener('load', () => { \
           opened = true; document.open(); \
           var log = window.log = []; \
           document.addEventListener('readystatechange', () => log.push(document.readyState)); \
           document.addEventListener('DOMContentLoaded', () => log.push('DOMContentLoaded')); \
           addEventListener('load', () => log.push('load')); \
           document.write('<p id=w></p>'); document.close(); \
         });</script>",
    );
    page.tasks();
    assert_eq!(page.eval("opened"), "true");
    assert_eq!(
        page.eval("log.join()"),
        "interactive,DOMContentLoaded,complete,load"
    );
    assert_eq!(page.body_children(), "w");
}

/// While the document unloads, `open()` does nothing.
#[test]
fn open_does_nothing_as_the_document_unloads() {
    let mut page = Page::load("<body><p id=kept></p>");
    page.tasks();
    page.run(
        "var during = []; \
         addEventListener('pagehide', () => during.push(document.open() === document, document.childNodes.length));",
    );
    let frame = page.frame;
    page.engine().unload_document(frame);
    assert_eq!(page.eval("during.join()"), "true,1");
    assert_eq!(page.eval("document.readyState"), "complete");
    assert_eq!(page.body_children(), "kept");
}
