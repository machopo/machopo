//! The sheets asked for: `<link>`s' (Blink's `LinkStyle::Process`, as a
//! `<link>` is inserted or changed), and those that elements' sheets import
//! (`StyleRuleImport::RequestStyleSheet`). The elements that may have one to
//! ask for, in their frame's document or a shadow tree in it, are listed as
//! they come or change (`Cx::take_sheets_to_load`), and each request is sent
//! once through the host's load sink as the DOM's script and image requests
//! are; the DOM keeps what it blocks while it loads (`dom`'s
//! `link_sheet`). In the engine's calls (the parser's, before a script it
//! stopped at runs, so a sheet before it blocks it), as the host asks
//! (`ScriptEngine::send_sheet_fetches`, after a task), and as a sheet that
//! imports others comes (`document_loader`'s `sheet_fetched`).

use css::media::MediaQueryList;
use dom::{
    Cx, Dom, NodeId, NodeRef, NodeRoot, ScriptCors, SentImport, SentSheet, SheetOwner, SheetRequest,
};

use crate::{DevToolsFrameToken, FrameId, FrameLayout, LoadSink};

/// A sheet to ask for: its owner, the element it is of or is imported by
/// the sheet of; whether it blocks nothing (its owner's an alternate one, or
/// in a shadow tree), whether it blocks rendering otherwise
/// (`dom::SheetOwner`) and whether the parser made its owner; its media (it
/// applies only where all of them match); what it is.
struct SheetToLoad {
    owner: NodeRoot,
    id: NodeId,
    blocks_nothing: bool,
    blocks_render: bool,
    parser_inserted: bool,
    media: Vec<std::sync::Arc<MediaQueryList>>,
    source: Source,
}

enum Source {
    Link(LinkSource),
    Import(css::PendingImport),
}

/// A `<link>`'s: its `href`, its CORS settings (none: no CORS), its nonce
/// (empty for none), its integrity metadata, its referrer policy.
struct LinkSource {
    href: String,
    cors: Option<ScriptCors>,
    nonce: String,
    integrity: String,
    referrer_policy: dom::ReferrerPolicy,
}

/// The sheets of `frame`'s `document` (its token `token`) to ask for, each
/// asked for now. One of media that match as it starts loading (`layout`'s
/// environment: one of a frame given no size yet matches), not alternate and
/// not a shadow tree's, blocks the parser's scripts if the parser made its
/// owner (HTML's "a style sheet that is blocking scripts"), and its rendering
/// if that was while it parsed (`dom::SheetOwner`); one script puts in blocks
/// neither (Blink's `PendingSheetType::kNonBlocking`). Nor does one of other
/// media, as nothing on screen is its (Blink's `critical_style`): pages load
/// sheets late by `media=print` and an `onload` that changes it. Each delays
/// its `load`. An `href` that
/// doesn't parse sends nothing: the DOM notes it failed. Nor does one that
/// the document has loaded, if that does for it (`Cx::loaded_sheet`): the
/// element has it at once, and what that imports is asked for too. An
/// element with nothing to wait for after all has its `load` or `error`
/// queued.
pub fn send_sheet_fetches(
    dom: &mut Dom,
    layout: Option<&mut dyn FrameLayout>,
    sink: &mut dyn LoadSink,
    frame: FrameId,
    token: Option<DevToolsFrameToken>,
    document: &NodeRoot,
) {
    // After every task, of every frame: mostly there is nothing.
    if !dom.read(|cx| cx.has_sheets_to_load(document.get(cx.gc))) {
        return;
    }
    let document_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let environment = layout.and_then(|layout| layout.media_environment(document_id));
    let mut owners: Vec<NodeRoot> = Vec::new();
    // Those that have one loaded already may have what that imports to ask
    // for, `css::MAX_IMPORT_DEPTH` deep at most.
    loop {
        let sheets = dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let mut sheets = Vec::new();
            for owner in cx.take_sheets_to_load(document) {
                sheets_of(cx, document, owner, &mut sheets);
                owners.push(cx.root(owner.node));
            }
            sheets
        });
        if sheets.is_empty() {
            break;
        }
        for sheet in sheets {
            let critical = !sheet.blocks_nothing
                && environment.as_ref().is_none_or(|environment| {
                    sheet.media.iter().all(|media| media.matches(environment))
                });
            send(
                dom,
                sink,
                frame,
                token,
                document,
                document_id,
                sheet,
                critical,
            );
        }
    }
    dom.mutate(|cx| {
        for owner in &owners {
            cx.queue_imports_event(owner.get(cx.gc));
        }
    });
}

/// The sheets to ask for of `owner`, in `document`: its own if it is a
/// `<link>` that didn't ask yet, else those its sheet imports.
fn sheets_of<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    owner: SheetOwner<'gc>,
    sheets: &mut Vec<SheetToLoad>,
) {
    let SheetOwner {
        node: owner,
        blocks_render,
    } = owner;
    let media = cx
        .stylesheet_media(owner)
        .map(|media| std::sync::Arc::new(MediaQueryList::parse(&media)));
    let blocks_nothing =
        cx.containing_shadow_root(owner).is_some() || cx.is_alternate_stylesheet(owner);
    let mut sheet = |media: Vec<_>, source| {
        sheets.push(SheetToLoad {
            owner: cx.root(owner),
            id: cx.node_id(owner),
            blocks_nothing,
            blocks_render,
            parser_inserted: cx.script_flags(owner).parser_inserted,
            media,
            source,
        });
    };
    if let Some(href) = cx.stylesheet_link_href(owner)
        && !cx.sheet_requested(owner)
    {
        cx.set_sheet_requested(owner);
        let link = LinkSource {
            href,
            // HTML's CORS settings attribute: by CORS with one,
            // `use-credentials` including them.
            cors: cx
                .get_attribute(owner, "crossorigin")
                .map(|value| ScriptCors::from_attribute(&value.to_str())),
            nonce: cx.nonce(owner),
            integrity: cx
                .get_attribute(owner, "integrity")
                .map(|value| value.to_str().into_owned())
                .unwrap_or_default(),
            referrer_policy: crate::image::element_referrer_policy(cx, owner)
                .or_fallback(cx.document_referrer_policy(document))
                .effective(),
        };
        sheet(media.into_iter().collect(), Source::Link(link));
        return;
    }
    for import in cx.take_imports_to_load(owner) {
        let media = media.iter().chain(&import.media).cloned().collect();
        sheet(media, Source::Import(import));
    }
}

/// Asks for `sheet`, of `document` (`document_id`), and has the DOM note its
/// request, or that it failed: one still on its way that does for it too, if
/// there is one. Or gives it the one that the document loaded before, if
/// that does. One not `critical` blocks nothing.
#[expect(
    clippy::too_many_arguments,
    reason = "`send_sheet_fetches`'s body for one sheet"
)]
fn send(
    dom: &mut Dom,
    sink: &mut dyn LoadSink,
    frame: FrameId,
    token: Option<DevToolsFrameToken>,
    document: &NodeRoot,
    document_id: NodeId,
    sheet: SheetToLoad,
    critical: bool,
) {
    let blocks_render = critical && sheet.blocks_render;
    let blocks_scripts = critical && sheet.parser_inserted;
    let url = match &sheet.source {
        Source::Link(link) => dom.read(|cx| cx.resolve_url(document.get(cx.gc), link.href.trim())),
        Source::Import(import) => import.url.clone(),
    };
    let Some(url) = url else {
        if let Source::Link(link) = sheet.source {
            dom.mutate(|cx| cx.note_load_failed(document.get(cx.gc), link.href));
        }
        return;
    };
    let initiator = match &sheet.source {
        Source::Link(_) => dom::LoadInitiator::Element(sheet.id),
        Source::Import(import) => dom::LoadInitiator::Stylesheet(
            import
                .context
                .as_ref()
                .map_or_else(|| "".into(), |context| context.referrer.clone()),
        ),
    };
    let (mut origin, request_origin) = crate::engine::load_origin(
        dom,
        document_id,
        token.map(|token| token.to_string()),
        Some(document),
        &initiator,
    );
    match &sheet.source {
        Source::Link(link) => {
            origin.referrer =
                dom.read(|cx| crate::fetch::document_referrer_url(cx, document.get(cx.gc)));
            origin.referrer_policy = link.referrer_policy;
        }
        // The importing sheet's, which a `<style>`'s is its document's.
        Source::Import(import) => dom.read(|cx| {
            let document = document.get(cx.gc);
            let (url, policy) = import
                .context
                .as_ref()
                .map_or(("", dom::ReferrerPolicy::Default), |context| {
                    (&*context.referrer, context.referrer_policy)
                });
            origin.referrer = crate::fetch::stylesheet_referrer_url(cx, document, url);
            origin.referrer_policy = policy
                .or_fallback(cx.document_referrer_policy(document))
                .effective();
            // What a sheet its document may not read asks for, it isn't
            // told of.
            if import
                .context
                .as_ref()
                .is_some_and(|context| !context.origin_clean)
            {
                origin.resource_initiator = None;
            }
        }),
    }
    // One in the body holds up only what comes after it. That there is a
    // body says nothing: the parser may be well into it before a sheet of
    // the `<head>` is asked for.
    origin.render_blocking = blocks_scripts
        && dom.read(|cx| {
            let body = cx.body(document.get(cx.gc));
            !body.is_some_and(|body| cx.is_inclusive_ancestor(body, sheet.owner.get(cx.gc)))
        });
    // Its document's Content Security Policy (`style-src-elem`), its nonce a
    // `<link>`'s (an `@import` has none): one refused is never sent and fails
    // as one the browser refused would, its `error` fired.
    let (cors, nonce, integrity, import) = match sheet.source {
        Source::Link(link) => (link.cors, link.nonce, link.integrity, None),
        Source::Import(import) => {
            let import = SentImport {
                place: import.place,
                charset: import.context.and_then(|context| context.charset),
            };
            (None, String::new(), String::new(), Some(import))
        }
    };
    let metadata = site::csp::FetchMetadata {
        nonce,
        parser_inserted: false,
        integrity: Vec::new(),
    };
    let (effective_url, refusal) = dom.read(|cx| {
        let at = dom::CspContext::document(document.get(cx.gc));
        let prepared =
            cx.prepare_request_url(at, site::mixed_content::ResourceKind::Style, url.as_str());
        origin.upgrade_if_insecure = prepared.upgrade_if_insecure;
        let refusal = if !cx.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Style,
            &metadata,
            &prepared.url,
            prepared.pre_upgrade_url.as_deref(),
        ) {
            Some(dom::RefusalReason::Csp)
        } else if !cx.mixed_content_allows_request(
            at,
            site::mixed_content::ResourceKind::Style,
            &prepared.url,
        ) {
            Some(dom::RefusalReason::MixedContent)
        } else {
            None
        };
        (prepared.url, refusal)
    });
    let request = refusal.is_none().then(|| SheetRequest {
        cors,
        encoding: import
            .as_ref()
            .and_then(|import: &SentImport| import.charset)
            .unwrap_or_else(|| {
                dom.read(|cx| cx.document_encoding(document.get(cx.gc)))
                    .name()
            }),
        upgrade_if_insecure: origin.upgrade_if_insecure,
        timed: origin.resource_initiator.is_some(),
    });
    let sent = SentSheet {
        owner: sheet.id,
        import,
        document: document_id,
        url: effective_url,
        blocks_render,
        blocks_scripts,
        metadata,
        integrity,
        request,
    };
    // After its policies were asked: what the document may have had once it
    // may have no more.
    let loaded = dom.mutate(|cx| {
        // With DevTools' cache disabled none is fresh.
        let now = if sink.cache_disabled() {
            i64::MAX
        } else {
            unix_micros(std::time::SystemTime::now())
        };
        cx.loaded_sheet(document.get(cx.gc), &sent, now)
    });
    if let Some(contents) = loaded {
        dom.mutate(|cx| {
            let owner = sheet.owner.get(cx.gc);
            if let Some(import) = &sent.import {
                let imported = css::ImportedSheet::Loaded(contents);
                cx.import_came(owner, &import.place, &imported);
            } else {
                let origin_clean = contents
                    .url_context()
                    .is_none_or(|context| context.origin_clean);
                cx.set_link_sheet(owner, contents, &sent.url, origin_clean);
                // Its `load` once what it imports, if anything, has come.
                cx.set_imports_loading(owner, true);
            }
            if sent.blocks_render {
                cx.imports_block_render(owner);
            }
        });
        return;
    }
    let request_id = match refusal {
        None => dom.read(|cx| cx.sheet_on_its_way(&sent)).or_else(|| {
            sink.start_sheet_fetch(
                frame,
                document_id,
                &sent.url,
                cors,
                request_origin.as_deref(),
                &origin,
            )
        }),
        Some(reason) => sink.refuse_subresource(frame, document_id, &sent.url, reason, &origin),
    };
    dom.mutate(|cx| {
        let owner = sheet.owner.get(cx.gc);
        let Some(request_id) = request_id else {
            if let Some(import) = &sent.import {
                cx.import_came(owner, &import.place, &css::ImportedSheet::failed());
            }
            cx.note_load_failed(document.get(cx.gc), sent.url);
            return;
        };
        cx.sheet_sent(owner, request_id, sent);
    });
}

/// `time` in microseconds since the Unix epoch, before which none is.
fn unix_micros(time: std::time::SystemTime) -> i64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_micros()).unwrap_or(i64::MAX)
        })
}
