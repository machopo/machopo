//! A frame's document as it loads, the engine's side of it (Blink's
//! `DocumentLoader`, and its parser's `HTMLParserScriptRunner`): its
//! body's bytes as the host reads them from the browser's pipe decoded
//! (HTML's encoding sniffing, `encoding`), turned into markup by its type
//! (`MarkupFilter`), and given to its parser a slice at a time; the parser
//! run till a script must wait, the input is spent, or its run's budget
//! is (`parse`), each script it stops at prepared and run: an inline one at
//! once, an external one once fetched (a pending script of the DOM's,
//! fetched as the others are, `Cx::queue_parser_script`), neither while a
//! sheet blocks scripts; the deferred ones after parsing
//! (`run_deferred_scripts`). The engine keeps one with each frame's
//! document, and lends itself to the parser for each run: the parser
//! takes its host by value, as its sink holds it across the tree
//! builder's calls. What script writes into the parser's input
//! (`document.write()`) is `dynamic_markup`'s.

mod dynamic_markup;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use dom::{Dom, NodeKind, NodeRoot};
use html::parser::{Parser, ParserState, XmlParseError, XmlParser, XmlParserState};

use crate::encoding::DocumentDecoder;
use crate::{ClassicScript, FrameId, Prepared, ScriptEngine};

pub use dynamic_markup::{OpenUnused, WrittenStrings};
pub(crate) use dynamic_markup::{close, end_closed_document, open, open_window, write, writeln};

/// A parser `document.open()` made.
pub(crate) type ScriptParser = Parser<dyn ScriptEngine>;

/// Either an HTML document parser or a strict streaming XML 1.0 document parser.
enum DocumentParser {
    Html(Box<Parser<dyn ScriptEngine>>),
    Xml(Box<XmlParser<dyn ScriptEngine>>),
}

impl DocumentParser {
    fn push(&mut self, text: &str) {
        match self {
            Self::Html(p) => p.push(text),
            Self::Xml(p) => p.push(text),
        }
    }

    fn as_html_mut(&mut self) -> Option<&mut Parser<dyn ScriptEngine>> {
        match self {
            Self::Html(p) => Some(p),
            Self::Xml(_) => None,
        }
    }

    fn into_html(self) -> Option<Parser<dyn ScriptEngine>> {
        match self {
            Self::Html(p) => Some(*p),
            Self::Xml(_) => None,
        }
    }
}

/// A frame's document's loading: its decoder, its markup's filter, what
/// its parser hasn't been given yet, its parser, and its text so far; the
/// parser's script it waits for, and those to run after parsing.
pub struct DocumentLoader {
    document: NodeRoot,
    decoder: DocumentDecoder,
    markup: MarkupFilter,
    input: ParserInput,
    /// None while a run has it, and once it is finished.
    parser: Option<DocumentParser>,
    /// The body has all come (its load ended): once its input is spent,
    /// the parser finishes; aborted if it stopped short (an error, or its
    /// load was stopped).
    ended: bool,
    aborted: bool,
    /// Its scripts are wasm components (a wasm document's).
    wasm: bool,
    /// The parser has made the body: a run lets other work go only after.
    body_parsed: bool,
    /// HTML's "pending parsing-blocking script", and its "list of scripts
    /// that will execute when the document has finished parsing".
    blocking: Option<ParserScript>,
    deferred: VecDeque<ParserScript>,
    /// HTML's "script nesting level" of the parser: how many of its
    /// scripts are running, one inside another's `document.write()`.
    /// Above 0, with the parser there, its insertion point is defined:
    /// what a script writes goes into its input.
    script_nesting: u32,
    /// HTML's "script-created parser": `document.open()` made the parser
    /// (Blink's `ScriptableDocumentParser::WasCreatedByScript`). Its input
    /// is what script writes alone, its insertion point is defined while
    /// it is there, and `document.close()` ends it, not the body (what
    /// still comes of one is dropped).
    script_created: bool,
    /// `document.close()` ended the parser and made the document
    /// interactive in the call: the rest of HTML's "the end" is the task
    /// it posted (`parse_task`).
    end_pending: bool,
    /// How many times `document.open()` made it a new parser: a run of
    /// the parser that let script run sees it isn't the same one.
    generation: u32,
    /// The document's source so far (DevTools' `Page.getResourceContent`).
    text: String,
    /// How many times its parser let other work run, and the task it posted
    /// to parse on in (`Cx::queue_parse_on`) while it is to.
    yields: u32,
    parse_task: Option<u64>,
    /// The title last told, and the tree's version it was read at
    /// (`tell_title`).
    told_title: Option<String>,
    title_version: u64,
}

/// A script of the parser's: an inline one's element and text (the line
/// it starts on, its base URL as it was prepared), or an external one's
/// element, whose pending script the DOM has.
enum ParserScript {
    Inline {
        element: NodeRoot,
        source: String,
        line: u32,
        base_url: Option<String>,
    },
    Pending {
        element: NodeRoot,
        kind: PendingKind,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Classic,
    Module,
    Wasm,
}

impl ParserScript {
    fn element(&self) -> &NodeRoot {
        match self {
            Self::Inline { element, .. } | Self::Pending { element, .. } => element,
        }
    }
}

/// A run of the parser's limits, the host's: its budget after so many
/// times it let other work run (Blink's `HTMLParserScheduler`'s), what is
/// left of it after a script in the body runs, the most bytes given to
/// the parser at a time, and whether input waits (the run lets it go
/// first, once the body is: the host's scheduler's, Blink's
/// `ShouldYieldForHighPriorityWork`).
pub struct ParseRun<'a> {
    pub budget: &'a dyn Fn(u32) -> Duration,
    pub after_script: Duration,
    pub slice: usize,
    pub input_waits: &'a dyn Fn() -> bool,
}

/// One of this module's functions that run a frame's document's parser
/// (`parse`, `parse_unless_due`), the engine lent to it and given back.
pub type ParseEntry =
    fn(Box<dyn ScriptEngine>, FrameId, &ParseRun<'_>) -> (ParseOutcome, Box<dyn ScriptEngine>);

/// Where a run of the parser stopped (`parse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseOutcome {
    /// Nothing to parse: no parser, or it finished before.
    Stopped,
    /// The script it waits for isn't fetched yet, or a sheet blocks it.
    WaitsForScript,
    /// Its input is spent, the rest of its body still to come.
    WaitsForBody,
    /// Its budget is spent, or input waits: it parses on in a task of its
    /// own, posted (Blink's `SchedulePumpTokenizer`: `Cx::queue_parse_on`).
    Yielded,
    /// It finished now: the document is parsed.
    Parsed,
}

impl DocumentLoader {
    /// The loading of `document` (a new one, its frame's, `srcdoc`: an
    /// iframe's `srcdoc` document) of `mime_type`, whose transport said
    /// `charset`: decoded as its body's `start` says (`more`: more may come
    /// after; `parent_encoding`: a same-origin parent HTML document's
    /// encoding when not `srcdoc`), none of it given yet.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors DocumentDecoder inputs alongside the target document and srcdoc flag"
    )]
    #[must_use]
    pub fn new(
        dom: &Dom,
        document: &NodeRoot,
        srcdoc: bool,
        mime_type: &str,
        charset: Option<&str>,
        start: &[u8],
        more: bool,
        parent_encoding: Option<&'static encoding_rs::Encoding>,
    ) -> Self {
        let is_xml = !srcdoc
            && site::mime::parse_mime_type(mime_type)
                .is_some_and(|parsed| site::mime::is_xml_mime_type(&parsed.essence));
        dom.read(|cx| cx.set_html_document(document.get(cx.gc), !is_xml));
        // Scripting as the document is sandboxed (its host sandboxes it
        // before it is loaded).
        let scripting = dom.read(|cx| !crate::frame::scripting_disabled(cx, document.get(cx.gc)));
        let parser = if is_xml {
            DocumentParser::Xml(Box::new(XmlParser::with_scripting(
                dom, document, scripting,
            )))
        } else {
            DocumentParser::Html(Box::new(Parser::with_scripting(
                dom, document, srcdoc, scripting,
            )))
        };
        let parent_encoding = (!srcdoc).then_some(parent_encoding).flatten();
        Self {
            document: document.clone(),
            decoder: DocumentDecoder::new(mime_type, charset, start, more, parent_encoding),
            markup: if is_xml {
                MarkupFilter::Xml
            } else {
                MarkupFilter::new(mime_type)
            },
            input: ParserInput::default(),
            parser: Some(parser),
            ended: false,
            aborted: false,
            wasm: false,
            body_parsed: false,
            blocking: None,
            deferred: VecDeque::new(),
            script_nesting: 0,
            script_created: false,
            end_pending: false,
            generation: 0,
            text: String::new(),
            yields: 0,
            parse_task: None,
            told_title: None,
            title_version: 0,
        }
    }

    /// The loading of `document` (a frame's that had none: an initial
    /// `about:blank`) as `document.open()` starts it, with the `parser` it
    /// made: no body comes.
    #[must_use]
    fn opened(document: &NodeRoot, parser: Parser<dyn ScriptEngine>) -> Self {
        Self {
            document: document.clone(),
            decoder: DocumentDecoder::new("text/html", Some("utf-8"), &[], false, None),
            markup: MarkupFilter::new("text/html"),
            input: ParserInput::default(),
            parser: Some(DocumentParser::Html(Box::new(parser))),
            ended: false,
            aborted: false,
            wasm: false,
            body_parsed: false,
            blocking: None,
            deferred: VecDeque::new(),
            script_nesting: 0,
            script_created: true,
            end_pending: false,
            generation: 0,
            text: String::new(),
            yields: 0,
            parse_task: None,
            told_title: None,
            title_version: 0,
        }
    }

    /// `document.open()`: `parser`, a new one of script's, takes the
    /// place of the one it had, with none of its input, its scripts or its
    /// end (HTML's "document open steps"; Blink's `Document::ImplicitOpen`
    /// detaches the old parser). What it decoded its text as stays the
    /// document's. A task it posted to parse on in finds nothing to do.
    /// The scripts the old parser waited for and was to run after it,
    /// which never run now: their pending scripts are the caller's to let
    /// go (`release_scripts`).
    fn reopen(&mut self, parser: Parser<dyn ScriptEngine>) -> Vec<ParserScript> {
        let scripts = self
            .blocking
            .take()
            .into_iter()
            .chain(self.deferred.drain(..))
            .collect();
        self.input = ParserInput::default();
        self.parser = Some(DocumentParser::Html(Box::new(parser)));
        self.ended = false;
        self.aborted = false;
        self.body_parsed = false;
        self.script_nesting = 0;
        self.script_created = true;
        self.end_pending = false;
        self.generation = self.generation.wrapping_add(1);
        self.text.clear();
        self.yields = 0;
        self.parse_task = None;
        scripts
    }

    /// The same, whose scripts are wasm components (a wasm document's).
    #[must_use]
    pub fn with_wasm_scripts(self) -> Self {
        Self { wasm: true, ..self }
    }

    /// What its text is read in: its sheets' and scripts' default.
    #[must_use]
    pub fn encoding(&self) -> &'static encoding_rs::Encoding {
        self.decoder.encoding()
    }

    /// The document's frame navigates on (`abort_for_navigation`): its
    /// parser, if it still has one, is let go with what it hasn't read,
    /// and nothing more of its body is read (Blink's
    /// `Document::CancelParsing` detaches the parser). A run of the
    /// parser that let script run sees it isn't its parser any more. The
    /// scripts it waited for and was to run after it, which never run
    /// now: their pending scripts are the caller's to let go
    /// (`release_scripts`).
    fn cancel(&mut self) -> Vec<ParserScript> {
        let scripts = self
            .blocking
            .take()
            .into_iter()
            .chain(self.deferred.drain(..))
            .collect();
        self.input = ParserInput::default();
        self.parser = None;
        self.ended = true;
        self.generation = self.generation.wrapping_add(1);
        scripts
    }

    /// The body's next `bytes` (`last`: the end of it), decoded and kept:
    /// its markup at the end of the parser's input.
    pub fn body_data(&mut self, bytes: &[u8], last: bool) {
        // A parser of script's reads what script writes alone; one
        // cancelled, whose body has ended for it, nothing more.
        if self.script_created || self.ended {
            return;
        }
        let text = self.decoder.decode(bytes, last);
        let markup = self.markup.push(&text, last);
        self.text.push_str(&text);
        self.input.push(markup);
    }

    /// The body has all come and its load ended (Blink's
    /// `DocumentLoader::BodyLoadingFinished`), stopped short if `aborted`:
    /// the parser finishes once it parsed what came, then the document is
    /// parsed or its parser aborted (HTML's "abort a parser").
    pub fn body_ended(&mut self, aborted: bool) {
        // `document.close()` ends a parser of script's.
        if self.script_created {
            return;
        }
        self.ended = true;
        self.aborted = aborted;
    }

    /// The document's source so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the parser waits for a script (one a sheet may block).
    #[must_use]
    pub fn waits_for_script(&self) -> bool {
        self.blocking.is_some()
    }
}

/// `frame`'s document's parser run (`engine` lent to it, and given back)
/// as far as `run` lets it: the sheets of the `<link>`s it made asked for
/// before each script it stopped at runs (so they block it), the script it
/// waits for run once it is ready, then what came parsed a slice at a
/// time, each script it stops at prepared. Where it stopped.
pub fn parse(
    mut engine: Box<dyn ScriptEngine>,
    frame: FrameId,
    run: &ParseRun<'_>,
) -> (ParseOutcome, Box<dyn ScriptEngine>) {
    let started = Instant::now();
    // This run parses whatever its task was to: the task, as it comes,
    // finds it parsed.
    let Some(loader) = engine.document_loader(frame) else {
        return (ParseOutcome::Stopped, engine);
    };
    loader.parse_task = None;
    // `document.close()` ended the parser in its call: the rest of the
    // end, in this task.
    if std::mem::take(&mut loader.end_pending) {
        if let Some(root) = engine.local_root_of(frame) {
            engine.local_root_send_sheet_fetches(root);
        }
        run_deferred_scripts(engine.as_mut(), frame);
        return (ParseOutcome::Parsed, engine);
    }
    let generation = loader.generation;
    let mut budget = (run.budget)(loader.yields);
    // Whether the run gave the parser a slice: it lets other work go only
    // after (Blink's, after a token).
    let mut gave = false;
    loop {
        if let Some(root) = engine.local_root_of(frame) {
            engine.local_root_send_sheet_fetches(root);
        }
        let Some(loader) = engine.document_loader(frame) else {
            return (ParseOutcome::Stopped, engine);
        };
        let document = loader.document.clone();
        if let Some(script) = &loader.blocking {
            let element = script.element().clone();
            let inline = matches!(script, ParserScript::Inline { .. });
            if !script_ready(engine.dom_mut(), &document, &element, inline) {
                return (ParseOutcome::WaitsForScript, engine);
            }
            let Some(script) = engine
                .document_loader(frame)
                .and_then(|loader| loader.blocking.take())
            else {
                return (ParseOutcome::Stopped, engine);
            };
            // The parser's script nesting level is one while it runs: what
            // it writes goes into the parser's input.
            if let Some(loader) = engine.document_loader(frame) {
                loader.script_nesting = loader.script_nesting.saturating_add(1);
            }
            execute(engine.as_mut(), frame, &document, script);
            if let Some(loader) = engine.document_loader(frame) {
                loader.script_nesting = loader.script_nesting.saturating_sub(1);
            }
            // Having run a script in the body, it is to let other work go
            // soon (Blink's `kHaveTokensAfterScript`).
            if body_parsed(engine.as_mut(), frame) {
                budget = budget.min(started.elapsed().saturating_add(run.after_script));
            }
            continue;
        }
        let Some(parser) = loader.parser.take() else {
            return (ParseOutcome::Stopped, engine);
        };
        enum StepResult {
            NeedsInput,
            Script {
                element: html::parser::SinkHandle,
                line: u64,
            },
            XmlError(XmlParseError),
            XmlFinished,
        }
        // The engine lent to the parser for its run (it constructs the
        // custom elements it defines at once), and given back.
        let (step, parser, lent) = match parser {
            DocumentParser::Html(mut p) => {
                let (state, lent) = p.resume(engine);
                let step = match state {
                    ParserState::NeedsInput => StepResult::NeedsInput,
                    ParserState::Script { element, line } => StepResult::Script { element, line },
                };
                (step, DocumentParser::Html(p), lent)
            }
            DocumentParser::Xml(mut p) => {
                let (state, lent) = p.resume(engine);
                let step = match state {
                    XmlParserState::NeedsInput => StepResult::NeedsInput,
                    XmlParserState::Script { element, line } => {
                        StepResult::Script { element, line }
                    }
                    XmlParserState::Error(err) => StepResult::XmlError(err),
                    XmlParserState::Finished => StepResult::XmlFinished,
                };
                (step, DocumentParser::Xml(p), lent)
            }
        };
        engine = lent;
        let Some(loader) = engine.document_loader(frame) else {
            return (ParseOutcome::Stopped, engine);
        };
        // A microtask before a custom element's constructor opened the
        // document: the parser that ran is no longer its parser.
        if loader.generation != generation {
            return (ParseOutcome::Stopped, engine);
        }
        loader.parser = Some(parser);
        match step {
            StepResult::NeedsInput => {
                let has_input = !loader.input.is_empty();
                let ended = loader.ended;
                if has_input {
                    // Its run's budget spent, or input waiting, it lets other
                    // work go, once it has its body (Blink's `PumpTokenizer`);
                    // else the next slice.
                    if gave
                        && body_parsed(engine.as_mut(), frame)
                        && (started.elapsed() >= budget || (run.input_waits)())
                    {
                        let task = engine
                            .dom_mut()
                            .mutate(|cx| cx.queue_parse_on(document.get(cx.gc)));
                        if let Some(loader) = engine.document_loader(frame) {
                            loader.yields = loader.yields.saturating_add(1);
                            loader.parse_task = task;
                        }
                        return (ParseOutcome::Yielded, engine);
                    }
                    gave = true;
                    if let Some(loader) = engine.document_loader(frame)
                        && let Some(parser) = &mut loader.parser
                    {
                        loader.input.give(run.slice, |text| parser.push(text));
                    }
                    continue;
                }
                if !ended {
                    return (ParseOutcome::WaitsForBody, engine);
                }
                let Some(parser) = engine
                    .document_loader(frame)
                    .and_then(|loader| loader.parser.take())
                else {
                    return (ParseOutcome::Stopped, engine);
                };
                match parser {
                    DocumentParser::Html(p) => {
                        let mut engine = p.finish(engine);
                        parsed(engine.as_mut(), frame, &document);
                        return (ParseOutcome::Parsed, engine);
                    }
                    DocumentParser::Xml(mut p) => {
                        let (state, lent) = p.finish(engine);
                        engine = lent;
                        match state {
                            XmlParserState::Finished | XmlParserState::NeedsInput => {
                                parsed(engine.as_mut(), frame, &document);
                                return (ParseOutcome::Parsed, engine);
                            }
                            XmlParserState::Error(err) => {
                                insert_xml_parsererror(engine.dom_mut(), &document, &err);
                                parsed(engine.as_mut(), frame, &document);
                                return (ParseOutcome::Parsed, engine);
                            }
                            XmlParserState::Script { element, line } => {
                                if let Some(loader) = engine.document_loader(frame) {
                                    loader.parser = Some(DocumentParser::Xml(p));
                                }
                                let element = element.root().clone();
                                if let Some(root) = engine.local_root_of(frame) {
                                    engine.local_root_tell_title(root);
                                }
                                engine.perform_microtask_checkpoint();
                                if engine
                                    .document_loader(frame)
                                    .is_none_or(|loader| loader.generation != generation)
                                {
                                    return (ParseOutcome::Stopped, engine);
                                }
                                let line = u32::try_from(line).unwrap_or(u32::MAX);
                                stopped_at_script(engine.as_mut(), frame, &document, element, line);
                            }
                        }
                    }
                }
            }
            StepResult::XmlFinished => {
                if let Some(loader) = engine.document_loader(frame) {
                    loader.parser = None;
                }
                parsed(engine.as_mut(), frame, &document);
                return (ParseOutcome::Parsed, engine);
            }
            StepResult::XmlError(err) => {
                if let Some(loader) = engine.document_loader(frame) {
                    loader.parser = None;
                    loader.input = ParserInput::default();
                    loader.ended = true;
                }
                insert_xml_parsererror(engine.dom_mut(), &document, &err);
                parsed(engine.as_mut(), frame, &document);
                return (ParseOutcome::Parsed, engine);
            }
            StepResult::Script { element, line } => {
                let element = element.root().clone();
                // The title parsed so far goes before the script runs
                // (Blink tells it as its `<title>` ends; a script may set
                // another at once).
                if let Some(root) = engine.local_root_of(frame) {
                    engine.local_root_tell_title(root);
                }
                // HTML's "an end tag whose tag name is script": a microtask
                // checkpoint first, so the mutation observers hear of what
                // the parser inserted before the script is prepared
                // (Blink's `HTMLParserScriptRunner::ProcessScriptElement`).
                engine.perform_microtask_checkpoint();
                // A microtask opened the document: the script is no
                // longer in it, and its parser is another.
                if engine
                    .document_loader(frame)
                    .is_none_or(|loader| loader.generation != generation)
                {
                    return (ParseOutcome::Stopped, engine);
                }
                let line = u32::try_from(line).unwrap_or(u32::MAX);
                stopped_at_script(engine.as_mut(), frame, &document, element, line);
            }
        }
    }
}

/// `frame`'s document's parser run (`parse`) unless it is to parse on in a
/// task it posted (Blink's parser, once scheduled, isn't pumped by what
/// comes): what came of its body, a script it waited for.
pub fn parse_unless_due(
    engine: Box<dyn ScriptEngine>,
    frame: FrameId,
    run: &ParseRun<'_>,
) -> (ParseOutcome, Box<dyn ScriptEngine>) {
    let mut engine = engine;
    if engine
        .document_loader(frame)
        .is_some_and(|loader| loader.parse_task.is_some())
    {
        return (ParseOutcome::Stopped, engine);
    }
    parse(engine, frame, run)
}

/// The DOM's task numbered `number`, as the host's scheduler took its token
/// (`ScriptEngine::run_dom_task`): a document's parser's task to parse on
/// in, run here (`parse`, the engine lent to the parser), the task taken
/// out; any other, the engine's. Whether it ran.
pub fn run_dom_task(
    mut engine: Box<dyn ScriptEngine>,
    number: u64,
    run: &ParseRun<'_>,
) -> (bool, Box<dyn ScriptEngine>) {
    // Every DOM task comes here: the engine's list of frames, not a walk of
    // the documents' trees.
    let parser = engine.all_frames().into_iter().find(|&frame| {
        engine
            .document_loader(frame)
            .is_some_and(|loader| loader.parse_task == Some(number))
    });
    let Some(frame) = parser else {
        let ran = engine.run_dom_task(number);
        return (ran, engine);
    };
    if let Some(document) = engine
        .document_loader(frame)
        .map(|loader| loader.document.clone())
    {
        engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            if let Some(window) = cx.window_of(document) {
                cx.take_element_task_numbered(cx.window_context(window), number);
            }
        });
    }
    let _task = trace_event::trace_event!("HTMLDocumentParser::PumpTokenizer");
    let (_, engine) = parse(engine, frame, run);
    (true, engine)
}

/// The response of the script the DOM queued whose request is
/// `request_id` (`dom::SentScript`), `at` the frame showing its document
/// and that document's encoding (none: no frame shows it, and a classic
/// one's fails): a module's to the engine's module map, after which a
/// deferred module script's turn may come in any frame; a classic one's
/// or a wasm one's decoded and handed to its pending script
/// (`Cx::script_fetched`), and the parser's then runs on
/// (`parse_unless_due`) or its deferred scripts do. One that failed, or
/// was of no use, noted in its document's failed loads. Whether it was
/// the DOM's.
pub fn script_fetched(
    mut engine: Box<dyn ScriptEngine>,
    request_id: u64,
    result: &crate::subresource::SubresourceResult<'_>,
    at: Option<(FrameId, &'static encoding_rs::Encoding)>,
    run: &ParseRun<'_>,
) -> (bool, Box<dyn ScriptEngine>) {
    use crate::subresource;
    let Some(sent) = engine.dom_mut().take_sent_script(request_id) else {
        return (false, engine);
    };
    let document = sent.document;
    let note_failed = |engine: &mut dyn ScriptEngine| {
        if at.is_some() {
            note_load_failed(engine.dom_mut(), document, subresource::failed_url(result));
        }
    };
    if let Some(module_type) = sent.module {
        let module = unwrap_loaded(
            engine.as_mut(),
            document,
            result,
            subresource::module_loaded(result, &sent.integrity, module_type),
        );
        if module.is_none() {
            note_failed(engine.as_mut());
        }
        engine.module_fetched(sent.key, module);
        // A deferred module script's graph may be in.
        for frame in engine.all_frames() {
            run_deferred_scripts(engine.as_mut(), frame);
        }
        return (true, engine);
    }
    let parsers = if sent.wasm {
        let loaded = unwrap_loaded(
            engine.as_mut(),
            document,
            result,
            subresource::wasm_loaded(result, &sent.integrity),
        );
        if loaded.is_none() {
            note_failed(engine.as_mut());
        }
        engine
            .dom_mut()
            .mutate(|cx| cx.wasm_script_fetched(sent.key, loaded))
    } else {
        let loaded = at.and_then(|(_, encoding)| {
            unwrap_loaded(
                engine.as_mut(),
                document,
                result,
                subresource::script_loaded(
                    result,
                    sent.charset.as_deref(),
                    encoding,
                    &sent.integrity,
                ),
            )
        });
        if loaded.is_none() {
            note_failed(engine.as_mut());
        }
        engine
            .dom_mut()
            .mutate(|cx| cx.script_fetched(sent.key, loaded))
    };
    // The parser's: the one it waits for (unless it parses on in a task of
    // its own already), or a deferred one.
    if parsers && let Some((frame, _)) = at {
        let (_, lent) = parse_unless_due(engine, frame, run);
        engine = lent;
        run_deferred_scripts(engine.as_mut(), frame);
    }
    (true, engine)
}

/// The response of the sheet whose request is `request_id`
/// (`dom::SentSheet`: a `<link>`'s, or an `@import`'s; each that waited for
/// it), `at` the frame showing its document and that document's encoding
/// (none: no frame shows it any more, and nothing waits): its document's
/// `load` waits for it no more; decoded as a sheet (`stylesheet_text`), one
/// of no use noted as failed; parsed once against where it came from and
/// set as each `<link>`'s sheet, or put under each `@import`, origin-clean
/// if the document's origin or CORS allowed it (for a network error, if it
/// asked its own origin or a `data:` URL); what it imports asked for; then
/// each element's `load` or `error`, if nothing its sheet imports is still
/// to come; the parser's scripts it blocked may run on, the document's load
/// may finish, a frame is asked for. Whether it was one, and its text with
/// what it was parsed into if `keep_text` (DevTools', Chrome's from its
/// cache).
pub fn sheet_fetched(
    mut engine: Box<dyn ScriptEngine>,
    request_id: u64,
    result: &crate::subresource::SubresourceResult<'_>,
    at: Option<(FrameId, &'static encoding_rs::Encoding)>,
    keep_text: bool,
    run: &ParseRun<'_>,
) -> (bool, KeptSheetText, Box<dyn ScriptEngine>) {
    use crate::subresource;
    let sheets: Vec<(dom::SentSheet, Option<dom::NodeRoot>)> = engine.dom_mut().mutate(|cx| {
        cx.take_sent_sheets(request_id)
            .into_iter()
            .map(|(sent, owner)| (sent, owner.map(|owner| cx.root(owner))))
            .collect()
    });
    // What the first says of the request, all do.
    let Some(sent) = sheets.first().map(|(sent, _)| sent.clone()) else {
        return (false, None, engine);
    };
    let sheets: Vec<(dom::SentSheet, dom::NodeRoot)> = sheets
        .into_iter()
        .filter_map(|(sent, owner)| Some((sent, owner?)))
        .collect();
    let (Some((frame, encoding)), false, Ok(url)) =
        (at, sheets.is_empty(), url::Url::parse(&sent.url))
    else {
        return (true, None, engine);
    };
    let Some((document, quirks, document_url)) = engine.dom_mut().read(|cx| {
        let document = cx.node_by_id(sent.document)?;
        let quirks = cx.quirks_mode(document) == dom::QuirksMode::Quirks;
        let url = cx.parsed_document_url(document);
        Some((cx.root(document), quirks, url))
    }) else {
        return (true, None, engine);
    };
    // Script may read the rules of one of the document's origin or that
    // CORS allowed; of a network error (a CORS failure among them), if it
    // asked its own origin.
    let origin_clean = match result {
        Ok(response) => !response.opaque,
        Err(_) => {
            url.scheme() == "data"
                || document_url.is_some_and(|document| url.origin() == document.origin())
        }
    };
    // Its environment's encoding: an imported one's, the importing sheet's.
    let encoding = sent
        .import
        .as_ref()
        .and_then(|import| encoding_rs::Encoding::for_label(import.charset?.as_bytes()))
        .unwrap_or(encoding);
    let (css, encoding) = unwrap_loaded(
        engine.as_mut(),
        sent.document,
        result,
        subresource::stylesheet_text(result, quirks, encoding, &sent.integrity),
    )
    .map_or((None, encoding), |(css, encoding)| (Some(css), encoding));
    if css.is_none() {
        note_load_failed(
            engine.dom_mut(),
            sent.document,
            subresource::failed_url(result),
        );
    }
    let base = result.as_ref().ok().and_then(|response| {
        let url = url::Url::parse(response.url).ok()?;
        let referrer = url.to_string();
        // External HTTP(S) stylesheets do not inherit the document's referrer
        // policy: an absent or invalid `Referrer-Policy` header resolves to
        // `strict-origin-when-cross-origin`. Local-scheme stylesheets (`data:`,
        // `blob:`) keep `Default` to inherit the document's policy.
        let policy = if matches!(url.scheme(), "http" | "https") {
            response.referrer_policy.unwrap_or_default().effective()
        } else {
            site::ReferrerPolicy::Default
        };
        Some(
            css::UrlContext::new(url, &referrer)
                .with_referrer_policy(policy)
                .with_origin_clean(origin_clean)
                .with_charset(encoding.name()),
        )
    });
    // One that didn't load is of no rules, but of its URL all the same:
    // whether script may read it is asked of that.
    let base = base.unwrap_or_else(|| {
        let referrer = url.to_string();
        css::UrlContext::new(url.clone(), &referrer).with_origin_clean(origin_clean)
    });
    // One for all that waited for it, and for those that ask for it later,
    // whose rules style indexes once.
    let contents = match (&css, result) {
        (Some(css), Ok(response)) => engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            cx.sheet_loaded(document, &sent, css, base, response.fresh_until)
        }),
        _ => std::sync::Arc::new(css::StyleSheetContents::parse("", Some(base))),
    };
    let kept = css
        .as_ref()
        .filter(|_| keep_text)
        .map(|css| (contents.clone(), css.clone()));
    let imports = contents.has_pending_imports();
    engine.dom_mut().mutate(|cx| {
        let imported = if css.is_some() {
            css::ImportedSheet::Loaded(contents.clone())
        } else {
            css::ImportedSheet::Failed(contents.clone())
        };
        for (sent, owner) in &sheets {
            let owner = owner.get(cx.gc);
            match &sent.import {
                Some(import) => cx.import_came(owner, &import.place, &imported),
                None => cx.set_link_sheet(owner, contents.clone(), url.as_str(), origin_clean),
            }
        }
        for (_, owner) in sheets.iter().filter(|(sent, _)| sent.blocks_render) {
            cx.imports_block_render(owner.get(cx.gc));
        }
    });
    // What it imports, before anything it blocked goes on.
    if imports && let Some(root) = engine.local_root_of(frame) {
        let owners = sheets.iter().map(|(sent, _)| sent.owner).collect();
        engine.dom_mut().mutate(|cx| cx.set_answered_sheets(owners));
        engine.local_root_send_sheet_fetches(root);
        engine
            .dom_mut()
            .mutate(|cx| cx.set_answered_sheets(Default::default()));
    }
    // All of them there before the first's listener runs, which may look at
    // the others'.
    for (sent, owner) in &sheets {
        let event = if sent.import.is_none() && !imports {
            Some(if css.is_some() {
                dom::names::event::LOAD
            } else {
                dom::names::event::ERROR
            })
        } else {
            engine
                .dom_mut()
                .mutate(|cx| cx.take_imports_event(owner.get(cx.gc)))
        };
        if let Some(event) = event {
            engine.fire_event(owner, event);
        }
    }
    // The parser's scripts it blocked may run now.
    if sheets.iter().any(|(sent, _)| sent.blocks_scripts) {
        let (_, lent) = parse(engine, frame, run);
        engine = lent;
        run_deferred_scripts(engine.as_mut(), frame);
    }
    finish_load(engine.as_mut(), &document);
    if let Some(root) = engine.local_root_of(frame) {
        schedule_frame(engine.as_mut(), root);
    }
    (true, kept, engine)
}

/// A sheet's text and what it was parsed into, kept for DevTools
/// (`sheet_fetched`'s).
pub type KeptSheetText = Option<(std::sync::Arc<css::StyleSheetContents>, String)>;

/// Unwraps a subresource load outcome, emitting a security console note when
/// blocked by Subresource Integrity.
fn unwrap_loaded<T>(
    engine: &mut dyn ScriptEngine,
    document: dom::NodeId,
    result: &crate::subresource::SubresourceResult<'_>,
    outcome: Result<Option<T>, String>,
) -> Option<T> {
    match outcome {
        Ok(loaded) => loaded,
        Err(text) => {
            let url = crate::subresource::failed_url(result);
            engine.dom_mut().mutate(|cx| {
                cx.add_console_note(dom::ConsoleNote {
                    document: Some(document),
                    source: dom::ConsoleSource::Security,
                    level: dom::ConsoleLevel::Error,
                    text,
                    url,
                    line: None,
                });
            });
            None
        }
    }
}

/// `url`, of a subresource of the document `document`, noted as failed.
fn note_load_failed(dom: &mut Dom, document: dom::NodeId, url: String) {
    dom.mutate(|cx| {
        if let Some(document) = cx.node_by_id(document) {
            cx.note_load_failed(document, url);
        }
    });
}

/// Who prepares a script the parser stopped at (`stopped_at_script`):
/// the engine, in a run of the parser (`parse`), or the script host of a
/// `document.write()` call, which fed the parser itself
/// (`dynamic_markup`). What the preparing needs of either.
trait ParserScripts {
    /// `f` on `frame`'s document's loader, if it has one.
    fn with_loader<R>(
        &mut self,
        frame: FrameId,
        f: impl FnOnce(&mut DocumentLoader) -> R,
    ) -> Option<R>;

    /// An operation of the DOM's.
    fn mutate_dom<R>(&mut self, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R;

    /// The scripts queued to fetch sent through `frame`'s local root's
    /// load sink.
    fn send_script_fetches(&mut self, frame: FrameId);

    /// `ScriptEngine::start_module_graph`.
    fn start_module_graph(&mut self, document: &NodeRoot, start: crate::ModuleStart);

    /// `ScriptEngine::register_import_map`.
    fn register_import_map(
        &mut self,
        document: &NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    );
}

impl ParserScripts for dyn ScriptEngine + '_ {
    fn with_loader<R>(
        &mut self,
        frame: FrameId,
        f: impl FnOnce(&mut DocumentLoader) -> R,
    ) -> Option<R> {
        self.document_loader(frame).map(f)
    }

    fn mutate_dom<R>(&mut self, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R {
        self.dom_mut().mutate(f)
    }

    fn send_script_fetches(&mut self, frame: FrameId) {
        if let Some(root) = self.local_root_of(frame) {
            self.local_root_send_script_fetches(root);
        }
    }

    fn start_module_graph(&mut self, document: &NodeRoot, start: crate::ModuleStart) {
        ScriptEngine::start_module_graph(self, document, start);
    }

    fn register_import_map(
        &mut self,
        document: &NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        ScriptEngine::register_import_map(self, document, source, base_url);
    }
}

/// The parser stopped at the end tag of `element`, which starts on `line`:
/// HTML's "prepare the script element" for it, in the document the parser
/// is for (one script moved to another meanwhile doesn't run); the parser
/// waits for it (the loader's `blocking`, an inline one too: whoever
/// stopped the parser runs it), or it runs after parsing, or it waits for
/// no parser.
fn stopped_at_script<P: ParserScripts + ?Sized>(
    by: &mut P,
    frame: FrameId,
    document: &NodeRoot,
    element: NodeRoot,
    line: u32,
) {
    let wasm = by.with_loader(frame, |loader| loader.wasm).unwrap_or(false);
    let prepared = by.mutate_dom(|cx| {
        let script = element.get(cx.gc);
        if cx.node_id(cx.document_of(script)) != cx.node_id(document.get(cx.gc)) {
            return Prepared::Nothing;
        }
        let prepared = if wasm {
            crate::prepare_wasm_script(cx, script)
        } else {
            crate::prepare_script(cx, script)
        };
        let queued = match &prepared {
            Prepared::Blocking(request) => Some((request, false, true)),
            Prepared::Defer(request) => Some((request, false, false)),
            Prepared::Wasm(request) => Some((request, true, false)),
            _ => None,
        };
        if let Some((request, wasm, blocks_parser)) = queued {
            cx.queue_parser_script(script, request.clone(), wasm, blocks_parser);
        }
        prepared
    });
    let pending = |kind| ParserScript::Pending {
        element: element.clone(),
        kind,
    };
    let script = match prepared {
        Prepared::Nothing => return,
        Prepared::Queued => {
            by.send_script_fetches(frame);
            return;
        }
        Prepared::Inline { source, base_url } => {
            let blocking = ParserScript::Inline {
                element: element.clone(),
                source,
                line,
                base_url,
            };
            by.with_loader(frame, |loader| loader.blocking = Some(blocking));
            return;
        }
        Prepared::Blocking(_) => {
            by.send_script_fetches(frame);
            let blocking = pending(PendingKind::Classic);
            by.with_loader(frame, |loader| loader.blocking = Some(blocking));
            return;
        }
        Prepared::Defer(_) => {
            by.send_script_fetches(frame);
            pending(PendingKind::Classic)
        }
        Prepared::Wasm(_) => {
            by.send_script_fetches(frame);
            pending(PendingKind::Wasm)
        }
        Prepared::Module(mut start) => {
            if let crate::ModuleSource::Inline { line: at, .. } = &mut start.source {
                *at = line;
            }
            let deferred = start.deferred;
            by.start_module_graph(document, start);
            if !deferred {
                return;
            }
            pending(PendingKind::Module)
        }
        Prepared::ImportMap { source, base_url } => {
            // HTML §4.12.1.1 step 33: an importmap script executes
            // synchronously without waiting for stylesheets. Increment
            // `script_nesting` while registering in case a parse error fires a
            // synchronous `window.onerror` that calls `document.write()`.
            by.with_loader(frame, |loader| {
                loader.script_nesting = loader.script_nesting.saturating_add(1);
            });
            by.register_import_map(document, &source, base_url.as_ref());
            by.with_loader(frame, |loader| {
                loader.script_nesting = loader.script_nesting.saturating_sub(1);
            });
            return;
        }
    };
    by.with_loader(frame, |loader| loader.deferred.push_back(script));
}

/// Whether the parser's script `element` (`inline`, or whose pending
/// script the DOM has) is ready to run: fetched (a module script's graph),
/// and no sheet that blocks scripts is loading.
fn script_ready(dom: &mut Dom, document: &NodeRoot, element: &NodeRoot, inline: bool) -> bool {
    dom.read(|cx| {
        !cx.sheets_block_scripts(document.get(cx.gc))
            && (inline || cx.pending_script_fetched(element.get(cx.gc)))
    })
}

/// Whether the parser has made `frame`'s document's body: once it has, a
/// run lets other work go when its budget is spent.
fn body_parsed(engine: &mut dyn ScriptEngine, frame: FrameId) -> bool {
    let Some(loader) = engine.document_loader(frame) else {
        return false;
    };
    if loader.body_parsed {
        return true;
    }
    let document = loader.document.clone();
    let parsed = engine.dom_mut().read(|cx| {
        let doc = document.get(cx.gc);
        if cx.body(doc).is_some() {
            return true;
        }
        if !cx.is_html_document(doc) {
            let mut child = cx.first_child(doc);
            while let Some(node) = child {
                if cx.kind(node) == NodeKind::Element {
                    return true;
                }
                child = cx.next_sibling(node);
            }
        }
        false
    });
    if parsed && let Some(loader) = engine.document_loader(frame) {
        loader.body_parsed = true;
    }
    parsed
}

/// HTML's "execute the script element" for the parser's `script` of
/// `document`: none if script moved it to another document meanwhile (an
/// external classic or module one's, `dom_api::run_script_task` sees to);
/// its `error` if it failed to load; else it runs, a microtask checkpoint
/// before (the parser's script nesting level is zero) and after; an
/// external one from its response's URL, then its `load`.
fn execute(
    engine: &mut dyn ScriptEngine,
    frame: FrameId,
    document: &NodeRoot,
    script: ParserScript,
) {
    match script {
        ParserScript::Pending {
            element,
            kind: PendingKind::Module,
        } => engine.run_ready_script(&element),
        ParserScript::Pending {
            element,
            kind: PendingKind::Classic,
        } => {
            engine.perform_microtask_checkpoint();
            engine.run_ready_script(&element);
        }
        ParserScript::Pending {
            element,
            kind: PendingKind::Wasm,
        } => {
            let gone = moved(engine.dom_mut(), document, &element);
            let ready = engine.dom_mut().mutate(|cx| {
                cx.take_ready_script(element.get(cx.gc))
                    .map(|ready| ready.loaded)
            });
            if gone {
                return;
            }
            match ready.flatten() {
                Some(dom::ScriptResult::Wasm { bytes, url }) => {
                    engine.run_wasm_script(
                        frame,
                        &crate::WasmScript {
                            bytes: &bytes,
                            url: &url,
                        },
                    );
                    engine.fire_event(&element, dom::names::event::LOAD);
                }
                _ => engine.fire_event(&element, dom::names::event::ERROR),
            }
        }
        ParserScript::Inline {
            element,
            source,
            line,
            base_url,
        } => {
            if moved(engine.dom_mut(), document, &element) {
                return;
            }
            run_inline(engine, frame, &element, &source, line, base_url.as_deref());
        }
    }
}

/// Whether script moved the parser's `element` out of `document`.
fn moved(dom: &mut Dom, document: &NodeRoot, element: &NodeRoot) -> bool {
    dom.read(|cx| cx.node_id(cx.document_of(element.get(cx.gc))) != cx.node_id(document.get(cx.gc)))
}

/// The parser's inline classic `script`, `source` from `line` (its base
/// URL `base_url`), run from its document's URL: a microtask checkpoint
/// before it (the tree builder's at a script's end tag: what the parser
/// changed reaches the mutation observers first) and after it (HTML's
/// "clean up after running script"), the document's `currentScript` it
/// meanwhile (none for one in a shadow tree; none again after: the
/// parser's scripts run with no other running), its credentials mode its
/// element's as it runs.
fn run_inline(
    engine: &mut dyn ScriptEngine,
    frame: FrameId,
    script: &NodeRoot,
    source: &str,
    line: u32,
    base_url: Option<&str>,
) {
    engine.perform_microtask_checkpoint();
    // The document it was set on gets none back, if the script moved the
    // element meanwhile.
    let (document, url, use_credentials, referrer_policy, metadata) =
        engine.dom_mut().mutate(|cx| {
            let script = script.get(cx.gc);
            let document = cx.document_of(script);
            let current = cx
                .containing_shadow_root(script)
                .is_none()
                .then_some(script);
            cx.set_current_script(document, current);
            let url = cx
                .document_url(document)
                .map_or_else(|| "about:blank".to_owned(), |url| url.to_string());
            (
                cx.root(document),
                url,
                crate::uses_credentials(cx, script),
                crate::element_referrer_policy(cx, script),
                crate::script_fetch_metadata(cx, script),
            )
        });
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url: &url,
            base_url,
            line,
            muted: false,
            use_credentials,
            referrer_policy,
            nonce: &metadata.nonce,
            parser_inserted: metadata.parser_inserted,
        },
    );
    engine.dom_mut().mutate(|cx| {
        cx.set_current_script(document.get(cx.gc), None);
    });
    engine.perform_microtask_checkpoint();
}

/// HTML's "the end" for `frame`'s `document`, its parser finished now:
/// interactive, then its deferred scripts (`run_deferred_scripts`); or,
/// its body stopped short, its parser aborted (`aborted`).
fn parsed(engine: &mut dyn ScriptEngine, frame: FrameId, document: &NodeRoot) {
    // The `<link>`s the last of the input brought asked for first: the
    // deferred scripts wait for their sheets.
    if let Some(root) = engine.local_root_of(frame) {
        engine.local_root_send_sheet_fetches(root);
    }
    if engine
        .document_loader(frame)
        .is_some_and(|loader| loader.aborted)
    {
        aborted(engine, frame, document);
        return;
    }
    engine.document_ready(frame, crate::DocumentReadiness::Interactive);
    run_deferred_scripts(engine, frame);
}

/// HTML's "abort a parser", once what came of the document's body is
/// parsed (it stopped short): interactive, then complete, with no deferred
/// scripts, `DOMContentLoaded` or `load` (Blink's `Document::CancelParsing`,
/// as a load stopped is). Its load is over nonetheless: a child frame's
/// parent no longer waits for it, the top-level one's `DidFinishLoad`
/// goes with the next frame (its host reads the load ended). (The parser
/// ended what it had as at the end of its input: html5ever has no abort,
/// which would only pop the elements open.)
fn aborted(engine: &mut dyn ScriptEngine, frame: FrameId, document: &NodeRoot) {
    abort_scripts(engine, frame);
    engine
        .dom_mut()
        .mutate(|cx| cx.set_active_parser_aborted(document.get(cx.gc)));
    // Its load over, before its `readystatechange`: no one waits for it.
    engine
        .dom_mut()
        .mutate(|cx| cx.set_load_ended(document.get(cx.gc)));
    let parent = engine.frame_parent(frame);
    engine.document_ready(frame, crate::DocumentReadiness::Interactive);
    engine.document_ready(frame, crate::DocumentReadiness::Aborted);
    if let Some((_, iframe)) = parent {
        let parent_document = engine
            .dom_mut()
            .read(|cx| cx.root(cx.document_of(iframe.get(cx.gc))));
        finish_load(engine, &parent_document);
    }
    if let Some(root) = engine.local_root_of(frame) {
        schedule_frame(engine, root);
    }
}

/// Whether a navigation to `url` may bring its frame another document:
/// its scheme is one the browser loads for a page. Any other (`mailto:`,
/// an app's) opens outside the frame, or nothing does: the document that
/// asked isn't aborted for it (Gecko's `nsDocShell::InternalLoad` stops
/// nothing for an external protocol, and WebKit stops once its policy
/// lets the load go on; Blink aborts all the same).
pub(crate) fn loads_a_document(url: &str) -> bool {
    // Resolved: its scheme is in lower case.
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    matches!(
        scheme,
        "http" | "https" | "file" | "blob" | "data" | "about"
    )
}

/// `document`'s frame asked to navigate on, and its host took it: the
/// document is aborted at once (Blink's `Document::Abort` in
/// `FrameLoader::WillStartNavigation`; Gecko's
/// `Document::StopDocumentLoad`), what the script that asked does next
/// included. Its parser, if it still parses, is aborted (`open()` and
/// `write()` do nothing to it from now on) with what it hasn't read;
/// the scripts it waited for and its deferred ones never run, nor the
/// `javascript:` URLs it was to; it is complete with no
/// `DOMContentLoaded` it hasn't had and no `load`, its load over (the
/// navigation is what its parent's load waits for now). One whose `load`
/// is queued or over only has those URLs stopped.
pub(crate) fn abort_for_navigation<H: crate::ScriptHost>(host: &mut H, document: &NodeRoot) {
    let (id, progress) = host.mutate(|cx| {
        let document = document.get(cx.gc);
        cx.cancel_javascript_urls(document);
        (cx.node_id(document), cx.load_progress(document))
    });
    if matches!(
        progress,
        dom::LoadProgress::LoadQueued | dom::LoadProgress::Loaded
    ) {
        return;
    }
    let parsing = progress == dom::LoadProgress::Loading;
    host.with_frames(|frames, dom| {
        let scripts = frames
            .of_document_mut(dom, id)
            .and_then(|frame| frame.loader.as_deref_mut())
            .map(DocumentLoader::cancel)
            .unwrap_or_default();
        dom.mutate(|cx| {
            release_scripts(cx, &scripts);
            let document = document.get(cx.gc);
            if parsing {
                cx.set_active_parser_aborted(document);
            }
            // Its load over, before its `readystatechange`: no one waits
            // for it.
            cx.set_load_ended(document);
        });
    });
    if parsing {
        crate::lifecycle::document_ready(host, document, crate::DocumentReadiness::Interactive);
    }
    crate::lifecycle::document_ready(host, document, crate::DocumentReadiness::Aborted);
    // The next frame tells its host the load ended.
    host.read(|cx| cx.lend_layout(document.get(cx.gc), |layout| layout.schedule_frame()));
}

/// `frame`'s document's deferred scripts run in order, each once fetched
/// and no sheet blocks scripts (its host asks again as they come, while it
/// defers: `dom::LoadProgress::Deferring`, which none of them changes);
/// once none is left, `DOMContentLoaded` (`content_loaded`). Whether none
/// was left.
pub fn run_deferred_scripts(engine: &mut dyn ScriptEngine, frame: FrameId) -> bool {
    let Some(document) = engine
        .document_loader(frame)
        .map(|loader| loader.document.clone())
    else {
        return false;
    };
    if engine
        .dom_mut()
        .read(|cx| cx.load_progress(document.get(cx.gc)))
        != dom::LoadProgress::Deferring
    {
        return false;
    }
    if !run_deferred(engine, frame) {
        return false;
    }
    // One of them opened the document: its end comes again, once closed.
    if engine
        .dom_mut()
        .read(|cx| cx.load_progress(document.get(cx.gc)))
        != dom::LoadProgress::Deferring
    {
        return false;
    }
    content_loaded(engine, frame, &document);
    true
}

/// HTML's "the end" once the deferred scripts ran: `DOMContentLoaded`, the
/// document scrolled to its URL's fragment once laid out (HTML's "scroll
/// to the fragment"), its title and lifecycle told, then complete and its
/// window's `load` once nothing delays it (`finish_load`).
fn content_loaded(engine: &mut dyn ScriptEngine, frame: FrameId, document: &NodeRoot) {
    engine.document_ready(frame, crate::DocumentReadiness::ContentLoaded);
    if let Some(root) = engine.local_root_of(frame) {
        let (dom, layout) = engine.local_root_dom_and_layout(root);
        let (document_id, target) = dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let document_id = cx.node_id(document);
            let target = cx
                .parsed_document_url(document)
                .and_then(|url| crate::fragment_target(cx, document, &url));
            (document_id, target)
        });
        if let Some(layout) = layout {
            if let Some(element) = target
                && layout.should_scroll_to_fragment(document_id)
            {
                layout.scroll_to_fragment(document_id, element);
            }
            layout.schedule_frame();
        }
    }
    engine.tell_lifecycle(frame, crate::DocumentLifecycle::DomContentLoaded);
    finish_load(engine, document);
}

/// HTML's "the end" for `document` (a frame's) as far as it can go: its
/// sheets asked for first (the `<link>`s the last of the input brought,
/// before the style update below takes the flag that says the sheets
/// changed); then complete, its window's `load` task queued, once nothing
/// delays it (`check_completed`); once only images delay it, those its
/// style found fetched, and again (one that fails as it is asked for, a
/// revoked blob URL's, delays it no more). Its window's `load` task ends
/// it.
pub fn finish_load(engine: &mut dyn ScriptEngine, document: &NodeRoot) {
    let doc_id = engine.dom_mut().read(|cx| cx.node_id(document.get(cx.gc)));
    let root = engine
        .frame_of_document(doc_id)
        .and_then(|frame| engine.local_root_of(frame));
    if let Some(root) = root {
        engine.local_root_send_sheet_fetches(root);
    }
    let check = |engine: &mut dyn ScriptEngine| {
        if let Some(root) = root {
            let (dom, layout) = engine.local_root_dom_and_layout(root);
            dom.mutate(|cx| crate::check_completed(cx, layout, document.get(cx.gc)))
        } else {
            engine
                .dom_mut()
                .mutate(|cx| crate::check_completed(cx, None, document.get(cx.gc)))
        }
    };
    if check(engine) == crate::LoadCheck::WaitsForImages {
        if let Some(root) = root {
            engine.local_root_send_image_fetches(root);
        }
        check(engine);
    }
}

/// A frame asked for of `root`'s layout: what the end changed is drawn
/// (and the next frame tells the load it ended).
fn schedule_frame(engine: &mut dyn ScriptEngine, root: FrameId) {
    if let (_, Some(layout)) = engine.local_root_dom_and_layout(root) {
        layout.schedule_frame();
    }
}

/// The deferred scripts of `frame`'s document run in order while each is
/// ready: whether none is left.
fn run_deferred(engine: &mut dyn ScriptEngine, frame: FrameId) -> bool {
    loop {
        let Some(loader) = engine.document_loader(frame) else {
            return false;
        };
        let document = loader.document.clone();
        let Some(script) = loader.deferred.front() else {
            return true;
        };
        let element = script.element().clone();
        let inline = matches!(script, ParserScript::Inline { .. });
        if !script_ready(engine.dom_mut(), &document, &element, inline) {
            return false;
        }
        let Some(script) = engine
            .document_loader(frame)
            .and_then(|loader| loader.deferred.pop_front())
        else {
            return false;
        };
        execute(engine, frame, &document, script);
    }
}

/// The title of `loader`'s document (`document_title`) told to `client`
/// if its truncated value (`protocol::MAX_TITLE_UTF16_UNITS` UTF-16 code
/// units) isn't the one told last: read again only once the tree changed
/// since (its first is told, whatever it is). Truncating before dedup
/// avoids resending IPCs when script mutates characters past the cap while
/// keeping `document.title` intact in the DOM.
pub fn tell_title(dom: &Dom, loader: &mut DocumentLoader, client: &mut dyn crate::FrameClient) {
    let version = dom.read(|cx| cx.tree_version());
    if loader.told_title.is_some() && version == loader.title_version {
        return;
    }
    loader.title_version = version;
    let document = &loader.document;
    let full_title =
        dom.read(|cx| crate::document_title(&crate::ApiCx::new(cx), document.get(cx.gc)));
    let title = protocol::truncate_utf16_units(&full_title, protocol::MAX_TITLE_UTF16_UNITS);
    if loader.told_title.as_deref() != Some(title) {
        client.title_changed(title);
        loader.told_title = Some(title.to_owned());
    }
}

/// HTML's "abort a parser" for `frame`'s document: its deferred scripts
/// (and any it waits for) never run, their pending scripts let go (their
/// document's load no longer waits for them).
pub fn abort_scripts(engine: &mut dyn ScriptEngine, frame: FrameId) {
    let Some(loader) = engine.document_loader(frame) else {
        return;
    };
    let scripts: Vec<ParserScript> = loader
        .blocking
        .take()
        .into_iter()
        .chain(loader.deferred.drain(..))
        .collect();
    engine.dom_mut().mutate(|cx| release_scripts(cx, &scripts));
}

/// The pending scripts of `scripts`, a parser's that never run now, let
/// go: their document's load no longer waits for them.
fn release_scripts(cx: &dom::Cx<'_, '_>, scripts: &[ParserScript]) {
    for script in scripts {
        if let ParserScript::Pending { element, .. } = script {
            cx.take_ready_script(element.get(cx.gc));
        }
    }
}

/// Inserts a Blink-style `<parsererror>` block into a navigated XML document
/// after a fatal well-formedness error (Blink `XMLDocumentParser::InsertErrorMessageBlock`):
/// if no root element was built yet, `<parsererror>` becomes the root; if an
/// HTML `<body>` exists inside an XHTML root, it is inserted as its first
/// child; otherwise as the first child of the root element.
fn insert_xml_parsererror(dom: &mut Dom, document: &NodeRoot, error: &XmlParseError) {
    dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        let err_el = crate::attr::create_parsererror_element(cx, doc, error);
        let target = cx.body(doc).or_else(|| {
            let mut child = cx.first_child(doc);
            while let Some(node) = child {
                if cx.kind(node) == NodeKind::Element {
                    return Some(node);
                }
                child = cx.next_sibling(node);
            }
            None
        });
        match target {
            Some(parent) => {
                let first = cx.first_child(parent);
                cx.insert(parent, err_el, first);
            }
            None => cx.insert(doc, err_el, None),
        }
    });
}

/// A document's text as its parser reads it, a piece at a time as it comes:
/// HTML and XML verbatim; any other type as text in a `<pre>` (Blink's
/// `TextDocumentParser`).
pub(crate) enum MarkupFilter {
    Html,
    Xml,
    /// Whether the `<pre>` has gone.
    Text {
        started: bool,
    },
}

impl MarkupFilter {
    pub(crate) fn new(mime_type: &str) -> Self {
        if mime_type.eq_ignore_ascii_case("text/html") {
            Self::Html
        } else if site::mime::parse_mime_type(mime_type)
            .is_some_and(|parsed| site::mime::is_xml_mime_type(&parsed.essence))
        {
            Self::Xml
        } else {
            Self::Text { started: false }
        }
    }

    /// The markup of the text's next piece, `text` (`last`: the end of
    /// it).
    pub(crate) fn push(&mut self, text: &str, _last: bool) -> String {
        match self {
            Self::Html | Self::Xml => text.to_owned(),
            Self::Text { started } => {
                let escaped = text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                if std::mem::replace(started, true) {
                    escaped
                } else {
                    // The parser drops a newline right after `<pre>`, so
                    // add one.
                    format!("<pre>\n{escaped}")
                }
            }
        }
    }
}

/// A document's markup its parser hasn't been given yet, in the pieces it
/// came in: given a slice at a time, so the parser can stop between them
/// (Blink's parser takes its input a token at a time).
#[derive(Default)]
struct ParserInput {
    pieces: std::collections::VecDeque<String>,
    /// How much of the first piece was given.
    at: usize,
}

impl ParserInput {
    fn push(&mut self, markup: String) {
        if !markup.is_empty() {
            self.pieces.push_back(markup);
        }
    }

    fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// `give` the next slice: at most `max` bytes of whole characters (one
    /// character, if it is longer). False if there is none.
    fn give(&mut self, max: usize, give: impl FnOnce(&str)) -> bool {
        let Some(first) = self.pieces.front() else {
            return false;
        };
        let mut end = self.at.saturating_add(max).min(first.len());
        while !first.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if end <= self.at {
            end = first[self.at..]
                .chars()
                .next()
                .map_or(first.len(), |c| self.at.saturating_add(c.len_utf8()));
        }
        give(&first[self.at..end]);
        if end == first.len() {
            self.pieces.pop_front();
            self.at = 0;
        } else {
            self.at = end;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_not_parsed_as_markup() {
        let mut dom = dom::Dom::new();
        let mut filter = MarkupFilter::new("text/plain");
        let markup = [
            filter.push("<title>t", false),
            filter.push("</title>\nx", true),
        ]
        .concat();
        let document = html::parser::parse_document(&mut dom, &markup, true);
        let dump = html::parser::dump_children(&mut dom, &document.root());
        assert!(
            dump.contains("<pre>\n|       \"<title>t</title>\nx\""),
            "{dump}"
        );
    }

    #[test]
    fn xml_mimes_pass_through_verbatim_without_stripping_cdata() {
        for mime in [
            "application/xhtml+xml",
            "image/svg+xml",
            "text/xml",
            "application/xml",
            "application/rss+xml",
        ] {
            let mut filter = MarkupFilter::new(mime);
            assert_eq!(
                filter.push("<a/><![CDATA[<b/>]]>", true),
                "<a/><![CDATA[<b/>]]>"
            );
        }
    }

    /// Given in slices of whole characters, the pieces' text as it was.
    #[test]
    fn input_is_given_in_slices_of_whole_characters() {
        let mut input = ParserInput::default();
        input.push("ab中".to_owned());
        input.push(String::new());
        input.push("cdef".to_owned());
        let mut slices = Vec::new();
        while input.give(3, |slice| slices.push(slice.to_owned())) {}
        assert_eq!(slices, ["ab", "中", "cde", "f"]);
        assert!(input.is_empty());
        // Narrower than a character: the character.
        input.push("中".to_owned());
        assert!(input.give(1, |slice| assert_eq!(slice, "中")));
        assert!(!input.give(1, |_| unreachable!()));
    }

    #[test]
    fn srcdoc_ignores_parent_encoding_while_normal_child_inherits_it() {
        let mut dom = dom::Dom::new();
        let doc = dom.mutate(|cx| cx.root(cx.create_document(true)));
        let srcdoc_loader = DocumentLoader::new(
            &dom,
            &doc,
            true,
            "text/html",
            None,
            "你好".as_bytes(),
            false,
            Some(encoding_rs::WINDOWS_1252),
        );
        assert_eq!(srcdoc_loader.encoding(), encoding_rs::UTF_8);

        let child_loader = DocumentLoader::new(
            &dom,
            &doc,
            false,
            "text/html",
            None,
            b"hello",
            false,
            Some(encoding_rs::WINDOWS_1252),
        );
        assert_eq!(child_loader.encoding(), encoding_rs::WINDOWS_1252);
    }
}
