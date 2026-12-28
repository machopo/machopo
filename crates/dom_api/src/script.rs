//! HTML's "prepare the script element" (Blink's `ScriptLoader::PrepareScript`):
//! whether a script element runs, and when, for the parser's scripts (the
//! renderer prepares them as the parser stops at one) and for those script
//! inserts (`update_script`, once the operation that inserted it is over:
//! the DOM recorded it, `dom`'s `script`). It reads and writes the
//! element's flags (`ScriptFlags`); what it decides is the caller's to do:
//! run, fetch, or (one that waits for no parser) the DOM's queue
//! (`Cx::queue_script`), whose scripts run in element tasks of their own
//! (`run_script_task`). Classic scripts only: a module script's type is
//! one that doesn't run yet. And `HTMLScriptElement`'s members.

use dom::{
    Cx, NodeId, NodeRef, NodeRoot, ScriptCors, ScriptFlags, ScriptRequest, ScriptResult,
    TargetRoot, names,
};
use site::csp::FetchMetadata;

use crate::typed::DomStr;
use crate::{ApiCx, ApiError, ClassicScript, ScriptHost};

/// What "prepare the script element" makes of a script element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    /// Nothing runs: already started, not connected, empty, not a classic
    /// script, `nomodule`, `for` and `event` not `window`'s `onload`, its
    /// document shown in no browsing context; or its `src` was empty or
    /// didn't parse (an `error` event queued).
    Nothing,
    /// An inline classic script: runs now (the parser's, once no
    /// stylesheet blocks scripts), its text, and its base URL, its
    /// document's as it was prepared (what an `import()` in it resolves
    /// against; none if the document has none).
    Inline {
        source: String,
        base_url: Option<String>,
    },
    /// The parser's external script without `defer` or `async`: the parser
    /// waits for it ("parser-blocking").
    Blocking(ScriptRequest),
    /// The parser's with `defer`: after parsing, in document order.
    Defer(ScriptRequest),
    /// An external one that waits for no parser (script inserted it, or
    /// it is the parser's `async` one): queued in the DOM to fetch and to
    /// run as soon as it can, or in order (`Cx::queue_script`).
    Queued,
    /// A module script, queued in the DOM (`Cx::queue_module_script`):
    /// its graph for the engine to fetch (`ScriptHost::start_module_graph`).
    Module(ModuleStart),
    /// An inline `<script type="importmap">` (HTML §8.1.6.5): parsed and
    /// registered synchronously during preparation without waiting for
    /// stylesheets (`ScriptHost::register_import_map`).
    ImportMap {
        source: String,
        base_url: Option<url::Url>,
    },
    /// A wasm document's parser's wasm script (`prepare_wasm_script`): a
    /// component to fetch, run after parsing in document order, as a
    /// deferred script is.
    Wasm(ScriptRequest),
}

/// A module script's graph to fetch: its pending script's number (whose
/// fetch it is), its root, its modules' credentials mode, and whether it
/// is the parser's deferred one (the parser runs it, in its list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleStart {
    pub key: u64,
    pub source: ModuleSource,
    pub credentials: ScriptCors,
    pub referrer_policy: dom::ReferrerPolicy,
    /// Its element's nonce and parser metadata, which its graph's fetches
    /// carry (without the root element's `integrity`).
    pub metadata: FetchMetadata,
    /// Snapshotted Subresource Integrity attribute for an external root
    /// module (`<script type=module src integrity>`): `Some(value)` when the
    /// attribute is present (including `Some("")`, which suppresses import
    /// map `integrity` fallback per HTML §4.12.1.1), `None` when absent or
    /// for inline module scripts. Never inherited by static `import`
    /// descendants.
    pub integrity: Option<String>,
    pub deferred: bool,
}

/// A module graph's root: from a URL (resolved), or inline (its text, its
/// document's URL, the line it starts on; its base URL the document's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleSource {
    External(String),
    Inline {
        source: String,
        url: String,
        line: u32,
    },
}

/// HTML's "prepare the script element" for `script`, in an operation: it
/// sets the element's flags as HTML says (one prepared, of a type that
/// runs, is already started and never prepared again; a parser-inserted
/// one that turns out empty, or of a type that doesn't run, loses its
/// parser document, so that what script later inserts into it runs, as
/// soon as it can), and queues an `error` event for an empty `src` or one
/// that doesn't parse. The parser's document is the one its scripts are
/// in (the renderer prepares a parser's scripts in its document).
pub fn prepare_script<'gc>(cx: &Cx<'_, 'gc>, script: NodeRef<'gc>) -> Prepared {
    let mut flags = cx.script_flags(script);
    if flags.already_started {
        return Prepared::Nothing;
    }
    let prepared = prepare_with(cx, script, &mut flags);
    cx.set_script_flags(script, flags);
    prepared
}

/// "Prepare the script element" in a wasm document, for a script the
/// parser inserted: only `type="application/wasm"` with a `src` runs (a
/// component, fetched by the host and run after parsing, in order, as a
/// module script without `async` is); JS, and wasm with no `src`, don't.
/// An `error` event is queued for a `src` that is empty or doesn't parse.
pub fn prepare_wasm_script<'gc>(cx: &Cx<'_, 'gc>, script: NodeRef<'gc>) -> Prepared {
    let mut flags = cx.script_flags(script);
    if flags.already_started {
        return Prepared::Nothing;
    }
    let attr = |name| {
        cx.attribute_value_by_id(script, name)
            .map(|value| value.borrow().to_str().into_owned())
    };
    let is_wasm = attr(names::local::TYPE).is_some_and(|kind| {
        kind.trim_matches(|c: char| c.is_ascii_whitespace())
            .eq_ignore_ascii_case("application/wasm")
    });
    let document = cx.document_of(script);
    let Some(src) = attr(names::local::SRC).filter(|_| {
        is_wasm && cx.is_connected(script) && !crate::frame::scripting_disabled(cx, document)
    }) else {
        // As a script of a type that isn't run: the parser's flag goes.
        flags.parser_inserted = false;
        cx.set_script_flags(script, flags);
        return Prepared::Nothing;
    };
    flags.already_started = true;
    cx.set_script_flags(script, flags);
    let src = src.trim_matches(|c: char| c.is_ascii_whitespace());
    let url = (!src.is_empty())
        .then(|| cx.resolve_url(document, src))
        .flatten();
    let Some(url) = url else {
        cx.queue_element_task(script, names::event::ERROR);
        return Prepared::Nothing;
    };
    let cors = attr(names::local::CROSSORIGIN).map(|value| ScriptCors::from_attribute(&value));
    let referrer_policy = crate::image::element_referrer_policy(cx, script)
        .or_fallback(cx.document_referrer_policy(document))
        .effective();
    let integrity = attr(names::local::INTEGRITY).unwrap_or_default();
    Prepared::Wasm(ScriptRequest {
        url: url.into(),
        cors,
        charset: None,
        referrer_policy,
        metadata: fetch_metadata(cx, script, flags.parser_inserted, &integrity),
        integrity,
        module: None,
    })
}

/// The steps of `prepare_script` past "already started", on `flags`.
/// Handles both HTML `<script>` and SVG `<script>` (SVG 2 §15.2 / HTML
/// §4.12.1.1): SVG `<script>` reads external URLs from `href` (falling back to
/// `xlink:href`, never `src`), ignores `language`/`nomodule`/`defer`/`async`/
/// `for`/`event`/`charset`/`importmap`, and supports classic and module scripts
/// with `crossorigin`, CSP, SRI, and `currentScript`.
fn prepare_with<'gc>(cx: &Cx<'_, 'gc>, script: NodeRef<'gc>, flags: &mut ScriptFlags) -> Prepared {
    let is_svg = cx.is_svg_script(script);
    let attr = |name| {
        cx.attribute_value_by_id(script, name)
            .map(|value| value.borrow().to_str().into_owned())
    };
    // The parser document goes, for good if this returns before the type
    // is known: script changing the element prepares it then.
    let parser_inserted = std::mem::take(&mut flags.parser_inserted);
    let is_async = !is_svg && attr(names::local::ASYNC).is_some();
    if parser_inserted && !is_async {
        flags.non_blocking = true;
    }
    let src = if is_svg {
        attr(names::local::HREF).or_else(|| {
            cx.attribute_value_ns(script, Some("http://www.w3.org/1999/xlink"), "href")
                .map(|value| value.borrow().to_str().into_owned())
        })
    } else {
        attr(names::local::SRC)
    };
    let source = cx.child_text_content(script);
    if src.is_none() && source.is_empty() {
        return Prepared::Nothing;
    }
    // A template's contents aren't connected, so their scripts are inert.
    if !cx.is_connected(script) {
        return Prepared::Nothing;
    }
    let type_attr = attr(names::local::TYPE);
    let language_attr = (!is_svg).then(|| attr(names::local::LANGUAGE)).flatten();
    let kind = if is_classic(type_attr.as_deref(), language_attr.as_deref()) {
        ScriptKind::Classic
    } else if type_attr.as_deref().is_some_and(is_module_type) {
        ScriptKind::Module
    } else if !is_svg && type_attr.as_deref().is_some_and(is_importmap_type) {
        ScriptKind::ImportMap
    } else {
        return Prepared::Nothing;
    };
    if parser_inserted {
        flags.parser_inserted = true;
        flags.non_blocking = false;
    }
    flags.already_started = true;
    // Scripting is disabled for a document shown in no browsing context,
    // or sandboxed without `allow-scripts`.
    let document = cx.document_of(script);
    if crate::frame::scripting_disabled(cx, document) {
        crate::frame::note_blocked_script(cx, document);
        return Prepared::Nothing;
    }
    // A browser that runs modules leaves the fallback for those that
    // don't (HTML `<script>` only).
    if !is_svg && kind == ScriptKind::Classic && attr(names::local::NOMODULE).is_some() {
        return Prepared::Nothing;
    }
    // External import maps are not supported (HTML §4.12.1.1 step 28):
    // queue an `error` event on the element without fetching.
    if kind == ScriptKind::ImportMap && src.is_some() {
        cx.add_console_note(dom::ConsoleNote {
            document: Some(cx.node_id(document)),
            source: dom::ConsoleSource::JavaScript,
            level: dom::ConsoleLevel::Error,
            text: "External import maps are not yet supported.".to_owned(),
            url: cx
                .document_url(document)
                .map(|url| url.to_string())
                .unwrap_or_default(),
            line: None,
        });
        cx.queue_element_task(script, names::event::ERROR);
        return Prepared::Nothing;
    }
    // Inline content its document's policies refuse runs nothing more (no
    // `error` event), already started all the same.
    if src.is_none()
        && !cx.csp_allows_inline(
            script,
            site::csp::InlineType::Script,
            &source.to_str(),
            flags.parser_inserted,
        )
    {
        return Prepared::Nothing;
    }
    // The old way of running a classic script only for `window`'s `load`
    // (HTML `<script>` only).
    if !is_svg
        && kind == ScriptKind::Classic
        && let (Some(event), Some(target)) = (attr(names::local::EVENT), attr(names::local::FOR))
    {
        let trim = |value: &str| {
            value
                .trim_matches(|c: char| c.is_ascii_whitespace())
                .to_owned()
        };
        let (event, target) = (trim(&event), trim(&target));
        if !target.eq_ignore_ascii_case("window")
            || !(event.eq_ignore_ascii_case("onload") || event.eq_ignore_ascii_case("onload()"))
        {
            return Prepared::Nothing;
        }
    }
    // HTML's "module script credentials mode", and a classic script's
    // CORS settings.
    let cors = attr(names::local::CROSSORIGIN).map(|value| ScriptCors::from_attribute(&value));
    let Some(src) = src else {
        return match kind {
            ScriptKind::Classic => Prepared::Inline {
                source: source.to_string(),
                base_url: cx.document_base_url(document).map(String::from),
            },
            ScriptKind::ImportMap => Prepared::ImportMap {
                source: source.to_string(),
                base_url: cx.document_base_url(document),
            },
            ScriptKind::Module => {
                let url = cx
                    .document_url(document)
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                queue_module(
                    cx,
                    script,
                    flags,
                    is_async,
                    ModuleSource::Inline {
                        source: source.to_string(),
                        url,
                        line: 1,
                    },
                    cors.unwrap_or(ScriptCors::Anonymous),
                    crate::image::element_referrer_policy(cx, script),
                    None,
                )
            }
        };
    };
    // HTML queues an `error` event for an empty `src` (stripped of ASCII
    // whitespace first, as Blink's `ScriptLoader::PrepareScript` does), or
    // one that doesn't parse against the document's base URL.
    let src = src.trim_matches(|c: char| c.is_ascii_whitespace());
    let url = (!src.is_empty())
        .then(|| cx.resolve_url(document, src))
        .flatten();
    let Some(url) = url else {
        cx.queue_element_task(script, names::event::ERROR);
        return Prepared::Nothing;
    };
    let integrity_attr = attr(names::local::INTEGRITY);
    if kind == ScriptKind::Module {
        return queue_module(
            cx,
            script,
            flags,
            is_async,
            ModuleSource::External(url.into()),
            cors.unwrap_or(ScriptCors::Anonymous),
            crate::image::element_referrer_policy(cx, script),
            integrity_attr,
        );
    }
    // HTML §8.1.6.4 "fetch a classic script" uses only the element's own
    // `integrity` attribute (never the window's import map `integrity`).
    let integrity = integrity_attr.unwrap_or_default();
    let referrer_policy = crate::image::element_referrer_policy(cx, script)
        .or_fallback(cx.document_referrer_policy(document))
        .effective();
    let request = ScriptRequest {
        url: url.into(),
        cors,
        charset: (!is_svg).then(|| attr(names::local::CHARSET)).flatten(),
        referrer_policy,
        metadata: fetch_metadata(cx, script, flags.parser_inserted, &integrity),
        integrity,
        module: None,
    };
    // HTML's step that picks the list it waits in.
    if flags.parser_inserted && !is_async {
        return if !is_svg && attr(names::local::DEFER).is_some() {
            Prepared::Defer(request)
        } else {
            Prepared::Blocking(request)
        };
    }
    cx.queue_script(script, request, !is_async && !flags.non_blocking);
    Prepared::Queued
}

/// What `script`'s descendant fetch options carry for its document's Content
/// Security Policy: its nonce (none if it isn't nonceable) and parser
/// metadata (the parser inserted it), without its `integrity` attribute
/// (HTML's descendant script fetch options). An `import()` in its script
/// carries them too.
pub fn script_fetch_metadata<'gc>(cx: &Cx<'_, 'gc>, script: NodeRef<'gc>) -> FetchMetadata {
    fetch_metadata(cx, script, cx.script_flags(script).parser_inserted, "")
}

/// [`script_fetch_metadata`], with whether the parser inserted it and
/// snapshotted `integrity` metadata (for external script requests' CSP hash
/// allowlisting) as prepare has them.
fn fetch_metadata<'gc>(
    cx: &Cx<'_, 'gc>,
    script: NodeRef<'gc>,
    parser_inserted: bool,
    integrity: &str,
) -> FetchMetadata {
    FetchMetadata {
        nonce: cx.csp_nonce(script),
        parser_inserted,
        integrity: if integrity.is_empty() {
            Vec::new()
        } else {
            site::sri::parse_metadata(integrity)
        },
    }
}

/// Whether `script`'s fetch options' credentials mode is include (HTML's
/// CORS settings attribute credentials mode: its `crossorigin` is
/// `use-credentials`), what an `import()` in its classic script fetches
/// with.
pub fn uses_credentials<'gc>(cx: &Cx<'_, 'gc>, script: NodeRef<'gc>) -> bool {
    cx.attribute_value_by_id(script, names::local::CROSSORIGIN)
        .is_some_and(|value| {
            ScriptCors::from_attribute(&value.borrow().to_str()) == ScriptCors::UseCredentials
        })
}

/// A module script queued in the DOM (`Cx::queue_module_script`): the
/// parser's without `async` is deferred (its list the parser's), any other
/// runs as soon as it can, or in order; its graph the engine's to fetch.
#[expect(
    clippy::too_many_arguments,
    reason = "HTML's prepare-a-script options for queuing a module graph"
)]
fn queue_module<'gc>(
    cx: &Cx<'_, 'gc>,
    script: NodeRef<'gc>,
    flags: &ScriptFlags,
    is_async: bool,
    source: ModuleSource,
    credentials: ScriptCors,
    referrer_policy: dom::ReferrerPolicy,
    integrity: Option<String>,
) -> Prepared {
    let external = matches!(source, ModuleSource::External(_));
    let deferred = flags.parser_inserted && !is_async;
    let in_order = !deferred && !is_async && !flags.non_blocking;
    let key = cx.queue_module_script(script, in_order, deferred, external);
    Prepared::Module(ModuleStart {
        key,
        source,
        credentials,
        referrer_policy,
        // Descendant fetch options' nonce and parser metadata; `Modulator`
        // attaches `integrity` to the root module fetch alone.
        metadata: fetch_metadata(cx, script, flags.parser_inserted, ""),
        integrity,
        deferred,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptKind {
    Classic,
    Module,
    ImportMap,
}

/// A module script's type: `module`, ASCII case-insensitively, without
/// surrounding whitespace.
fn is_module_type(type_attr: &str) -> bool {
    type_attr
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .eq_ignore_ascii_case("module")
}

/// An import map's type: `importmap`, ASCII case-insensitively, without
/// surrounding whitespace.
fn is_importmap_type(type_attr: &str) -> bool {
    type_attr
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .eq_ignore_ascii_case("importmap")
}

/// The script's type is a classic script's: HTML's "the script block's
/// type string" is a JavaScript MIME type essence match. An empty `type`
/// (or `language` without `type`, or neither) is JavaScript; a `type` of
/// whitespace isn't: stripped, it is empty, no MIME type (Blink strips it
/// only once it isn't empty, too).
fn is_classic(type_attr: Option<&str>, language: Option<&str>) -> bool {
    let type_string = match (type_attr, language) {
        (Some(""), _) | (None, Some("") | None) => return true,
        (Some(kind), _) => kind
            .trim_matches(|c: char| c.is_ascii_whitespace())
            .to_owned(),
        (None, Some(language)) => format!("text/{language}"),
    };
    is_javascript_mime_type(&type_string)
}

/// MIME Sniffing's JavaScript MIME type essences, ASCII case-insensitively.
pub use site::mime::is_javascript_mime_type;

/// A script element script inserted, or changed, prepared (the DOM
/// recorded it: `ElementChange::Script`); an inline classic one runs now
/// (HTML's "execute the script element": in its document's browsing
/// context, from the document's URL, its line 1 as Blink counts them,
/// `currentScript` it meanwhile unless it is in a shadow tree, what it
/// throws reported there). An external one was queued in the DOM.
pub(crate) fn update_script<H: ScriptHost>(host: &mut H, script: NodeId) {
    enum UpdateAction {
        Inline {
            document: NodeRoot,
            before: Option<NodeRoot>,
            source: String,
            url: String,
            base_url: Option<String>,
            use_credentials: bool,
            referrer_policy: dom::ReferrerPolicy,
            metadata: FetchMetadata,
        },
        Module(NodeRoot, ModuleStart),
        ImportMap(NodeRoot, String, Option<url::Url>),
    }

    let action = host.mutate(|cx| {
        let script = cx.node_by_id(script)?;
        match prepare_script(cx, script) {
            Prepared::Inline { source, base_url } => {
                let document = cx.document_of(script);
                let url = cx
                    .document_url(document)
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                let current = cx
                    .containing_shadow_root(script)
                    .is_none()
                    .then_some(script);
                let before = cx
                    .set_current_script(document, current)
                    .map(|before| cx.root(before));
                Some(UpdateAction::Inline {
                    document: cx.root(document),
                    before,
                    source,
                    url,
                    base_url,
                    use_credentials: uses_credentials(cx, script),
                    referrer_policy: crate::element_referrer_policy(cx, script),
                    metadata: script_fetch_metadata(cx, script),
                })
            }
            Prepared::Module(start) => {
                Some(UpdateAction::Module(cx.root(cx.document_of(script)), start))
            }
            Prepared::ImportMap { source, base_url } => Some(UpdateAction::ImportMap(
                cx.root(cx.document_of(script)),
                source,
                base_url,
            )),
            _ => None,
        }
    });
    let (document, before, source, url, base_url, use_credentials, referrer_policy, metadata) =
        match action {
            Some(UpdateAction::Inline {
                document,
                before,
                source,
                url,
                base_url,
                use_credentials,
                referrer_policy,
                metadata,
            }) => (
                document,
                before,
                source,
                url,
                base_url,
                use_credentials,
                referrer_policy,
                metadata,
            ),
            Some(UpdateAction::Module(document, start)) => {
                host.start_module_graph(&document, start);
                return;
            }
            Some(UpdateAction::ImportMap(document, source, base_url)) => {
                host.register_import_map(&document, &source, base_url.as_ref());
                return;
            }
            None => return,
        };
    host.run_classic_script(
        &document,
        &ClassicScript {
            source: &source,
            url: &url,
            base_url: base_url.as_deref(),
            line: 1,
            muted: false,
            use_credentials,
            referrer_policy,
            nonce: &metadata.nonce,
            parser_inserted: metadata.parser_inserted,
        },
    );
    // The document it was set on gets it back, if the script moved the
    // element meanwhile.
    host.mutate(|cx| {
        cx.set_current_script(
            document.get(cx.gc),
            before.as_ref().map(|before| before.get(cx.gc)),
        );
    });
}

/// HTML's "execute the script element" for the inline classic `script`
/// the parser stopped at while script runs (one `document.write()` wrote):
/// `source` from `line` (its base URL `base_url`), run from its document's
/// URL in its document's browsing context, `currentScript` it meanwhile
/// (none in a shadow tree) and the one before after, what it throws
/// reported there. No microtask checkpoint: the stack isn't empty.
pub(crate) fn execute_inline<H: ScriptHost>(
    host: &mut H,
    script: &NodeRoot,
    source: &str,
    line: u32,
    base_url: Option<&str>,
) {
    let (document, previous, url, use_credentials, referrer_policy, metadata) = host.mutate(|cx| {
        let script = script.get(cx.gc);
        let document = cx.document_of(script);
        let current = cx
            .containing_shadow_root(script)
            .is_none()
            .then_some(script);
        let previous = cx
            .set_current_script(document, current)
            .map(|previous| cx.root(previous));
        let url = cx
            .document_url(document)
            .map_or_else(|| "about:blank".to_owned(), |url| url.to_string());
        (
            cx.root(document),
            previous,
            url,
            uses_credentials(cx, script),
            crate::element_referrer_policy(cx, script),
            script_fetch_metadata(cx, script),
        )
    });
    host.run_classic_script(
        &document,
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
    // The document it was set on gets it back, if the script moved the
    // element meanwhile.
    host.mutate(|cx| {
        cx.set_current_script(
            document.get(cx.gc),
            previous.as_ref().map(|previous| previous.get(cx.gc)),
        );
    });
}

/// An external script whose turn came (`ElementTaskKind::Script`),
/// executed (HTML's "execute the script element"): nothing if its element
/// moved to another document since it was prepared; its `error` if the
/// fetch failed; else run in its document's browsing context (a classic
/// one from its response's URL, `currentScript` it meanwhile unless in a
/// shadow tree; a module's graph), a microtask checkpoint, then its
/// `load` if it is external.
pub fn run_script_task<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    let ready = host.mutate(|cx| {
        let script = element.get(cx.gc);
        let ready = cx.take_ready_script(script)?;
        let document = cx.document_of(script);
        (cx.node_id(ready.document) == cx.node_id(document))
            .then(|| (cx.root(document), ready.loaded, ready.external))
    });
    let Some((document, loaded, external)) = ready else {
        return;
    };
    let target = TargetRoot::Node(element.clone());
    let Some(loaded) = loaded else {
        crate::fire_event(host, &target, names::event::ERROR, false, false);
        return;
    };
    // HTML's ignore-destructive-writes counter, one more while an external
    // or a module script runs (all that come here are): what it writes
    // with no insertion point doesn't open its document.
    host.mutate(|cx| cx.change_ignore_destructive_writes(document.get(cx.gc), true));
    match loaded {
        // HTML's "run a module script" (`currentScript` stays null).
        ScriptResult::Module(root) => host.run_module_script(&document, root),
        // A wasm document's are its parser's, which runs them itself.
        ScriptResult::Wasm { .. } => {}
        ScriptResult::Classic(loaded) => {
            let (before, use_credentials, referrer_policy, metadata) = host.mutate(|cx| {
                let script = element.get(cx.gc);
                let current = cx
                    .containing_shadow_root(script)
                    .is_none()
                    .then_some(script);
                let before = cx
                    .set_current_script(document.get(cx.gc), current)
                    .map(|before| cx.root(before));
                (
                    before,
                    uses_credentials(cx, script),
                    crate::element_referrer_policy(cx, script),
                    script_fetch_metadata(cx, script),
                )
            });
            host.run_classic_script(
                &document,
                &ClassicScript {
                    source: &loaded.source,
                    url: &loaded.url,
                    base_url: None,
                    line: 1,
                    muted: loaded.muted,
                    use_credentials,
                    referrer_policy,
                    nonce: &metadata.nonce,
                    parser_inserted: metadata.parser_inserted,
                },
            );
            host.mutate(|cx| {
                cx.set_current_script(
                    document.get(cx.gc),
                    before.as_ref().map(|before| before.get(cx.gc)),
                );
            });
        }
    }
    // HTML's "clean up after running script": the stack is empty in a
    // task, so a microtask checkpoint (a module's rejection reported in
    // it), before its `load`.
    host.perform_microtask_checkpoint();
    host.mutate(|cx| cx.change_ignore_destructive_writes(document.get(cx.gc), false));
    if external {
        crate::fire_event(host, &target, names::event::LOAD, false, false);
    }
}

// --- HTMLScriptElement (https://html.spec.whatwg.org/#htmlscriptelement)

/// `async`: true while the element is non-blocking (script made it, and
/// it runs as soon as it can), or has the attribute.
pub(crate) fn script_async<'gc>(cx: &ApiCx<'_, 'gc>, this: NodeRef<'gc>) -> Result<bool, ApiError> {
    Ok(cx.script_flags(this).non_blocking
        || cx
            .attribute_value_by_id(this, names::local::ASYNC)
            .is_some())
}

/// Setting `async` ends its being non-blocking, either way: `async =
/// false` makes a script that script inserts wait for those inserted
/// before it.
pub(crate) fn set_script_async<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: bool,
) -> Result<(), ApiError> {
    let flags = cx.script_flags(this);
    cx.set_script_flags(
        this,
        ScriptFlags {
            non_blocking: false,
            ..flags
        },
    );
    crate::reflect::set_boolean::<{ names::local::ASYNC }>(cx, this, value)
}

/// `text`: the element's child text content.
pub(crate) fn script_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.child_text_content(this)))
}

/// Setting `text` is "string replace all": as `textContent`.
pub(crate) fn set_script_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    cx.set_text_content(this, value);
    Ok(())
}

/// `HTMLScriptElement.supports()`: the script types that run (classic,
/// module, and importmap; no speculation rules). Case-sensitive per HTML
/// §4.12.1.2.
pub(crate) fn script_supports(_: &ApiCx<'_, '_>, kind: &str) -> Result<bool, ApiError> {
    Ok(matches!(kind, "classic" | "module" | "importmap"))
}

/// The scripts the DOM queued to fetch (`Dom::take_script_fetches`) sent
/// through `sink` now, as they were prepared (Blink's `ScriptLoader::
/// PrepareScript` requests then), each from the frame `frame_of` finds
/// showing the document that asked (and that frame's token and document:
/// `engine::load_origin`); one whose document no frame shows is never
/// fetched (its document's load waits for nothing). One its document's
/// Content Security Policy refuses (`script-src-elem`) is never sent and
/// fails as one the browser refused would (Blink's `ResourceFetcher::
/// PrepareRequest`): a module's leaves the module map, as any module that
/// fails to fetch does. Recorded by the request each went as
/// (`Dom::note_script_sent`).
pub fn send_script_fetches(
    dom: &mut dom::Dom,
    sink: &mut dyn crate::LoadSink,
    frame_of: &dyn Fn(dom::NodeId) -> Option<crate::LoadFrame>,
) {
    send_script_fetches_for(dom, sink, |_| true, frame_of);
}

/// Sends only the queued script fetches whose `document` satisfies `pred`,
/// leaving fetches belonging to other local roots in the DOM's queue.
pub fn send_script_fetches_for(
    dom: &mut dom::Dom,
    sink: &mut dyn crate::LoadSink,
    pred: impl FnMut(dom::NodeId) -> bool,
    frame_of: &dyn Fn(dom::NodeId) -> Option<crate::LoadFrame>,
) {
    for fetch in dom.take_script_fetches_for(pred) {
        let Some((frame, frame_token, frame_document)) = frame_of(fetch.document) else {
            continue;
        };
        let (mut origin, request_origin) = crate::engine::load_origin(
            dom,
            fetch.document,
            frame_token,
            frame_document.as_ref(),
            &fetch.initiator,
        );
        origin.referrer = match fetch.importer.as_deref() {
            Some(importer) if fetch.module.is_some() => {
                if url::Url::parse(importer)
                    .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
                {
                    Some(importer.to_owned())
                } else if importer.is_empty() || importer.eq_ignore_ascii_case("about:srcdoc") {
                    dom.read(|cx| {
                        let doc = cx.node_by_id(fetch.document)?;
                        crate::fetch::document_referrer_url(cx, doc)
                    })
                } else {
                    None
                }
            }
            _ => dom.read(|cx| {
                let doc = cx.node_by_id(fetch.document)?;
                crate::fetch::document_referrer_url(cx, doc)
            }),
        };
        origin.referrer_policy = fetch.request.referrer_policy;
        // Whoever asked (a `<link rel=modulepreload>` too), it is a script.
        origin.resource_initiator = Some(dom::ResourceInitiator::Script);
        origin.render_blocking = fetch.render_blocking;
        let (csp_destination, resource_kind) = match fetch.module {
            Some(dom::ModuleType::Json) => (
                site::csp::RequestDestination::Empty,
                site::mixed_content::ResourceKind::Fetch,
            ),
            Some(dom::ModuleType::Css) => (
                site::csp::RequestDestination::Style,
                site::mixed_content::ResourceKind::Style,
            ),
            Some(dom::ModuleType::JavaScript) | None => (
                site::csp::RequestDestination::Script,
                site::mixed_content::ResourceKind::Script,
            ),
        };
        let (mut fetch_request, refusal) = (fetch.request, None);
        let refusal = dom.read(|cx| {
            let document = cx.node_by_id(fetch.document)?;
            let at = dom::CspContext::document(document);
            let prepared = cx.prepare_request_url(at, resource_kind, &fetch_request.url);
            fetch_request.url = prepared.url;
            origin.upgrade_if_insecure = prepared.upgrade_if_insecure;
            if !cx.csp_allows_request_with_pre_upgrade(
                at,
                csp_destination,
                &fetch_request.metadata,
                &fetch_request.url,
                prepared.pre_upgrade_url.as_deref(),
            ) {
                Some(dom::RefusalReason::Csp)
            } else if !cx.mixed_content_allows_request(at, resource_kind, &fetch_request.url) {
                Some(dom::RefusalReason::MixedContent)
            } else {
                refusal
            }
        });
        let sent = match refusal {
            None => sink.start_script_fetch(
                frame,
                fetch.document,
                &fetch_request,
                request_origin.as_deref(),
                &origin,
            ),
            Some(reason) => {
                sink.refuse_subresource(frame, fetch.document, &fetch_request.url, reason, &origin)
            }
        };
        if let Some(request_id) = sent {
            dom.note_script_sent(
                request_id,
                dom::SentScript {
                    url: fetch_request.url,
                    key: fetch.key,
                    document: fetch.document,
                    charset: fetch_request.charset,
                    module: fetch.module,
                    wasm: fetch.wasm,
                    metadata: fetch_request.metadata,
                    integrity: fetch_request.integrity,
                },
            );
        }
    }
}
