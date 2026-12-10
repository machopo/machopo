//! HTML's dynamic markup insertion: `document.open()`, `close()`,
//! `write()` and `writeln()` (Blink's `Document::open`, `close` and
//! `write`, and its parser's `insert`). What is written goes into the
//! document's parser's input at its insertion point, before what the
//! parser hasn't read, and is tokenized before the call returns: the
//! script that writes is one the parser stopped at, or the parser is one
//! `open()` made, so the parser is the loader's, between runs, and this
//! call runs it (`Parser::write`), with each script in what is written
//! prepared, and run if it is inline, in there. The engine isn't the
//! parser's host meanwhile (script is on the stack, which has it), so a
//! custom element written is upgraded as the parser stops, not
//! constructed as it is made.

use dom::{NodeRef, NodeRoot};
use html::parser::{Parser, ParserState, Written};

use super::{
    DocumentLoader, ParserScript, ParserScripts, release_scripts, script_ready, stopped_at_script,
};
use crate::{ApiError, DomException, ExceptionName, FrameId, ScriptHost};

/// `document.open()`'s first argument, which it doesn't use: converted
/// as an optional `DOMString` is, and in its place the entry realm's
/// window's document (HTML's "entry global object's associated
/// Document": whose script started the call stack), which the document
/// opened is to be of the same origin as.
pub struct OpenUnused;

/// `OpenUnused` in the call: the entry realm's document, none outside a
/// window's realm.
pub struct EntryDocument<'gc>(Option<NodeRef<'gc>>);

impl crate::typed::ArgType for OpenUnused {
    const DESC: crate::declare::TypeDesc = crate::declare::TypeDesc::String;
    const UNDEFINED_IS_DEFAULT: bool = true;
    type Taken<T: crate::typed::FrontTypes> = Option<T::Str>;
    type Param<'a, 'gc, T: crate::typed::FrontTypes + 'a> = EntryDocument<'gc>;

    fn take<F: crate::typed::Front>(front: &mut F, index: usize) -> Option<Option<F::Str>> {
        front.prepare_entry_window();
        if front.is_undefined(index) {
            return Some(None);
        }
        front.string_arg(index).map(Some)
    }

    fn param<'a, 'gc, O: crate::typed::OpFront + 'a>(
        op: &mut O,
        cx: &crate::ApiCx<'_, 'gc>,
        _: &'a Option<O::Str>,
        _: usize,
    ) -> Result<EntryDocument<'gc>, ApiError> {
        let entry = op
            .current_context(cx)
            .and_then(|entry| cx.context_window(entry))
            .map(|window| cx.window_document(window));
        Ok(EntryDocument(entry))
    }
}

/// `OpenUnused` for after the call's operation: the document's root.
impl<'gc> crate::typed::Root<'gc> for EntryDocument<'gc> {
    type Rooted = Option<NodeRoot>;

    fn root(self, cx: &crate::ApiCx<'_, 'gc>) -> Option<NodeRoot> {
        self.0.map(|document| NodeRoot::new(cx.gc, document))
    }
}

/// `document.open()`: the document, emptied and with a new parser that
/// reads what script writes (`open_document`). A `SecurityError` if it
/// isn't of the same origin as `entry`, the entry realm's document
/// (same origin-domain through `document.domain` isn't enough), checked
/// before what makes it do nothing.
pub(crate) fn open<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    entry: Option<NodeRoot>,
    _unused2: Option<String>,
) -> Result<NodeRoot, ApiError> {
    allowed(host, &this, "open")?;
    let same_origin = host.read(|cx| {
        entry
            .as_ref()
            .is_none_or(|entry| cx.same_origin(this.get(cx.gc), entry.get(cx.gc)))
    });
    if !same_origin {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::Security,
            message: "document.open() on a document of another origin".to_owned(),
        }));
    }
    open_document(host, &this);
    Ok(this)
}

/// HTML's "document open steps" for `document`, past what throws: nothing
/// while one of its parser's scripts runs, or as it unloads; else its
/// listeners and its window's erased, its children removed, and a parser
/// of script's made for it in its frame's loader (the one it had, and
/// what it waited for, let go), its readiness loading again. A document
/// no frame shows is left as it is.
fn open_document<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let id = host.read(|cx| cx.node_id(document.get(cx.gc)));
    let frame = host.with_frames(|frames, dom| {
        let frame = frames.of_document_mut(dom, id)?;
        let nested = frame
            .loader
            .as_deref()
            .is_some_and(|loader| loader.script_nesting > 0);
        (!nested).then_some(frame.id)
    });
    let Some(frame) = frame else {
        return;
    };
    if host.read(|cx| cx.unloading(document.get(cx.gc))) {
        return;
    }
    host.mutate(|cx| {
        let document = document.get(cx.gc);
        cx.erase_document_listeners(document);
        cx.replace_all(document, None);
        cx.open_document(document);
    });
    host.with_frames(|frames, dom| {
        // Scripting as the document is sandboxed, as its first parser's.
        let scripting = dom.read(|cx| !crate::frame::scripting_disabled(cx, document.get(cx.gc)));
        let parser = Parser::with_scripting(dom, document, false, scripting);
        let Some(frame) = frames.get_mut(frame) else {
            return;
        };
        // Opened, it counts as its frame's first real document (Blink's
        // `FrameLoader::DidExplicitOpen`).
        frame.initial = false;
        match frame.loader.as_deref_mut() {
            // The scripts its old parser waited for never run: the
            // document's load doesn't wait for them.
            Some(loader) => {
                let scripts = loader.reopen(parser);
                dom.mutate(|cx| release_scripts(cx, &scripts));
            }
            None => frame.loader = Some(Box::new(DocumentLoader::opened(document, parser))),
        }
    });
}

/// `document.close()`: the end of what script writes to the parser
/// `open()` made (nothing with none; closed already, it has ended or
/// ends as it was to): `end_if_closed`.
pub(crate) fn close<H: ScriptHost>(host: &mut H, this: NodeRoot) -> Result<(), ApiError> {
    allowed(host, &this, "close")?;
    let id = host.read(|cx| cx.node_id(this.get(cx.gc)));
    let frame = host.with_frames(|frames, dom| {
        let frame = frames.of_document_mut(dom, id)?;
        let loader = frame.loader.as_deref_mut()?;
        if !loader.script_created {
            return None;
        }
        loader.ended = true;
        Some(frame.id)
    });
    if let Some(frame) = frame {
        end_if_closed(host, &this, frame);
    }
    Ok(())
}

/// `frame`'s parser of script's ends, if `document.close()` closed it and
/// it can end now: it closes every open element and `document` is
/// interactive before the call returns (HTML's `close()` runs the
/// tokenizer to the end of its input); the rest of HTML's "the end" (the
/// deferred scripts, `DOMContentLoaded`, `load`) is a task's. Not while
/// one of the parser's scripts runs (whoever runs it ends the parser
/// after: the `write()` that wrote it, as it returns, or the parser's
/// run; Blink's `HTMLDocumentParser::AttemptToEnd` delays the end so),
/// nor while it waits for a script: it ends as it runs on, having run
/// that.
fn end_if_closed<H: ScriptHost>(host: &mut H, document: &NodeRoot, frame: FrameId) {
    let parser = host.with_frames(|frames, _| {
        let loader = loader_of(frames, frame)?;
        if !(loader.script_created && loader.ended)
            || loader.script_nesting > 0
            || loader.blocking.is_some()
        {
            return None;
        }
        let parser = loader.parser.take()?;
        loader.end_pending = true;
        Some(parser)
    });
    let Some(parser) = parser else {
        return;
    };
    // The task first: a `readystatechange` listener may open the document
    // again, and the task then finds nothing to end.
    let task = host.mutate(|cx| cx.queue_parse_on(document.get(cx.gc)));
    host.with_frames(|frames, dom| {
        if let Some(loader) = loader_of(frames, frame) {
            loader.parse_task = task;
        }
        // The end makes no custom element: no reactions are left.
        parser.close(dom);
    });
    crate::lifecycle::document_ready(host, document, crate::DocumentReadiness::Interactive);
}

/// An `InvalidStateError` if `document` takes no dynamic markup insertion
/// now (`member`'s: `open`, `close`, `write`): an XML document, or while
/// the parser constructs a custom element in it.
fn allowed<H: ScriptHost>(host: &mut H, document: &NodeRoot, member: &str) -> Result<(), ApiError> {
    let allowed = host.read(|cx| {
        let document = document.get(cx.gc);
        // An XHTML document is an XML document to script, though the HTML
        // parser fills it here.
        cx.is_html_document(document)
            && cx.document_content_type(document).to_str() != "application/xhtml+xml"
            && !cx.throws_on_dynamic_markup_insertion(document)
    });
    if allowed {
        Ok(())
    } else {
        Err(ApiError::Dom(DomException {
            name: ExceptionName::InvalidState,
            message: format!("document.{member}() isn't allowed on this document now"),
        }))
    }
}

/// `document.write(...text)`.
pub(crate) fn write<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    text: Vec<String>,
) -> Result<(), ApiError> {
    write_text(host, &this, &text.concat())
}

/// `document.writeln(...text)`: a line feed after it.
pub(crate) fn writeln<H: ScriptHost>(
    host: &mut H,
    this: NodeRoot,
    text: Vec<String>,
) -> Result<(), ApiError> {
    let mut text = text.concat();
    text.push('\n');
    write_text(host, &this, &text)
}

/// HTML's "document write steps" for `document` and `text`: an
/// `InvalidStateError` for an XML document, or while the parser constructs
/// a custom element; nothing with no insertion point, or nested too deep
/// (Blink's order: the depth counts the calls that have one).
fn write_text<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    text: &str,
) -> Result<(), ApiError> {
    allowed(host, document, "write")?;
    let Some(frame) = insertion_point(host, document) else {
        return Ok(());
    };
    if host.mutate(|cx| cx.enter_document_write(document.get(cx.gc))) {
        insert(host, document, frame, text);
    }
    host.mutate(|cx| cx.leave_document_write(document.get(cx.gc)));
    Ok(())
}

/// `frame`'s loader, if it is loading a document.
fn loader_of<E: crate::FrameEngine>(
    frames: &mut crate::Frames<E>,
    frame: FrameId,
) -> Option<&mut DocumentLoader> {
    frames.get_mut(frame)?.loader.as_deref_mut()
}

/// The frame that shows `document`, if its loader's parser has an
/// insertion point (HTML's: one of the parser's scripts is running, its
/// script nesting level above 0; or script made the parser, and it hasn't
/// ended): where `document.write()` writes. The parser is in the loader
/// then, between runs: a run has it only while none of its scripts does.
fn insertion_point<H: ScriptHost>(host: &mut H, document: &NodeRoot) -> Option<FrameId> {
    let id = host.read(|cx| cx.node_id(document.get(cx.gc)));
    host.with_frames(|frames, dom| {
        let frame = frames.of_document_mut(dom, id)?;
        let loader = frame.loader.as_deref()?;
        let defined =
            loader.script_nesting > 0 || (loader.script_created && loader.parser.is_some());
        defined.then_some(frame.id)
    })
}

/// `text` into `frame`'s parser at its insertion point, `document`'s:
/// tokenized now, each script in it prepared as the parser stops at its
/// end tag, an inline one run then (the parser's script nesting level one
/// more meanwhile: it may write too). Once the parser waits for a script
/// (an external one written, before this call or in it), what isn't read
/// yet is left for the parser to read as it goes on, after what was left
/// before it. A parser of script's that a script written closed ends
/// then (`end_if_closed`).
fn insert<H: ScriptHost>(host: &mut H, document: &NodeRoot, frame: FrameId, text: &str) {
    let written = Written::new(text);
    if let Some(written) = tokenize(host, document, frame, written) {
        host.with_frames(|frames, _| {
            if let Some(parser) = loader_of(frames, frame).and_then(|loader| loader.parser.as_mut())
            {
                parser.write_later(written);
            }
        });
    }
    end_if_closed(host, document, frame);
}

/// `insert`'s `written` tokenized as far as the parser can go now: what
/// is left of it, if it can't read it all.
fn tokenize<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    frame: FrameId,
    written: Written,
) -> Option<Written> {
    loop {
        let fed = host.with_frames(|frames, dom| {
            let loader = loader_of(frames, frame)?;
            if loader.blocking.is_some() {
                return None;
            }
            Some(loader.parser.as_mut()?.write(dom, &written))
        });
        let Some(state) = fed else {
            return Some(written);
        };
        run_reactions_left(host, document);
        let ParserState::Script { element, line } = state else {
            return None;
        };
        let element = element.root().clone();
        let line = u32::try_from(line).unwrap_or(u32::MAX);
        // The sheets of the `<link>`s written before it asked for first,
        // as the parser's own run does before each script it stops at: a
        // sheet may block it.
        host.send_sheet_fetches(document);
        change_script_nesting(host, frame, true);
        stopped_at_script(&mut Writing(host), frame, document, element.clone(), line);
        // An inline one runs now. Written by one of the parser's scripts,
        // whatever sheets are loading: HTML's "prepare the script element"
        // has a sheet block only the inline script of a parser whose
        // script nesting level isn't above one. Written to a parser of
        // script's by any other script, a sheet that blocks scripts makes
        // the parser wait for it, as for one in the document's own text.
        let inline = host.with_frames(|frames, dom| {
            let loader = loader_of(frames, frame)?;
            if matches!(loader.blocking, Some(ParserScript::Inline { .. }))
                && (loader.script_nesting > 1 || script_ready(dom, document, &element, true))
            {
                loader.blocking.take()
            } else {
                None
            }
        });
        if let Some(ParserScript::Inline {
            element,
            source,
            line,
            base_url,
        }) = inline
        {
            crate::script::execute_inline(host, &element, &source, line, base_url.as_deref());
        }
        change_script_nesting(host, frame, false);
    }
}

/// `frame`'s parser's script nesting level one more, or one fewer.
fn change_script_nesting<H: ScriptHost>(host: &mut H, frame: FrameId, entering: bool) {
    host.with_frames(|frames, _| {
        if let Some(loader) = loader_of(frames, frame) {
            loader.script_nesting = if entering {
                loader.script_nesting.saturating_add(1)
            } else {
                loader.script_nesting.saturating_sub(1)
            };
        }
    });
}

/// The custom element reactions the parser's insertions left, the engine
/// not its host as it made them: each insertion's queue in turn (an
/// element whose name is defined is upgraded here, and its callbacks
/// called). Before the script the parser stopped at is prepared, and
/// before the call returns: script sees the same order as from the
/// document's own text. `document.write()` throws in `document`
/// meanwhile, as it does in a constructor the parser calls as it makes
/// the element. The steps of the iframes it connected need no call here:
/// the host runs them before the next script it runs, a reaction's or
/// the one written, and as the member returns.
fn run_reactions_left<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let queues = host.mutate(|cx| cx.take_left_element_queues());
    if queues.is_empty() {
        return;
    }
    host.mutate(|cx| cx.change_throw_on_dynamic_markup_insertion(document.get(cx.gc), true));
    for queue in &queues {
        crate::custom_elements::invoke_reactions(host, queue);
    }
    host.mutate(|cx| cx.change_throw_on_dynamic_markup_insertion(document.get(cx.gc), false));
}

/// A `document.write()` call's script host as who prepares the scripts
/// its parser stops at.
struct Writing<'a, H>(&'a mut H);

impl<H: ScriptHost> ParserScripts for Writing<'_, H> {
    fn with_loader<R>(
        &mut self,
        frame: FrameId,
        f: impl FnOnce(&mut DocumentLoader) -> R,
    ) -> Option<R> {
        self.0
            .with_frames(|frames, _| loader_of(frames, frame).map(f))
    }

    fn mutate_dom<R>(&mut self, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R {
        self.0.mutate(|cx| f(cx))
    }

    fn send_script_fetches(&mut self, frame: FrameId) {
        self.0.with_frames(|frames, dom| {
            if let Some(root) = frames.local_root_of(dom, frame) {
                frames.send_script_fetches(dom, root);
            }
        });
    }

    fn start_module_graph(&mut self, document: &NodeRoot, start: crate::ModuleStart) {
        self.0.start_module_graph(document, start);
    }
}
