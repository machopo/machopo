//! The `<link>`s' sheets asked for (Blink's `LinkStyle::Process`, as a
//! `<link>` is inserted or changed): each one of a sheet in its frame's
//! document's tree, or a shadow tree in it, once, its request sent
//! through the host's load sink as the DOM's script and image requests
//! are; the DOM keeps what it blocks while it loads (`dom`'s
//! `link_sheet`). In the engine's calls (the parser's, before a script it
//! stopped at runs, so a sheet before it blocks it) and as the host asks
//! (`ScriptEngine::send_sheet_fetches`, after a task).

use dom::{Dom, NodeId, NodeRef, NodeRoot, ScriptCors, SentSheet};

use crate::{DevToolsFrameToken, FrameId, FrameLayout, LoadSink};

/// A `<link>` whose sheet is to be asked for: its `href`, its CORS
/// settings (none: no CORS), its nonce (empty for none), whether it
/// blocks nothing (an alternate one, a shadow tree's), whether the parser
/// made it, and its `media`.
struct LinkToLoad {
    link: NodeRoot,
    id: NodeId,
    href: String,
    cors: Option<ScriptCors>,
    nonce: String,
    integrity: String,
    blocks_nothing: bool,
    parser_inserted: bool,
    media: Option<String>,
    referrer_policy: dom::ReferrerPolicy,
}

/// The `<link>`s of `frame`'s `document` (its token `token`) whose sheets
/// weren't asked for, each asked for now: from the document's tree, then
/// its shadow trees' whose sheets may have changed, as style collects
/// them, while its style says its sheets may have changed. One the parser
/// made, of media that match as it starts loading (`layout`'s
/// environment: one of a frame given no size yet matches), blocks the
/// parser's scripts (HTML's "a style sheet that is blocking scripts";
/// Blink's `PendingSheetType::kBlocking` looks at its media then too);
/// one not alternate and not a shadow tree's blocks its rendering; each
/// delays its `load`. An `href` that doesn't parse sends nothing: the
/// DOM notes it failed.
pub fn send_sheet_fetches(
    dom: &mut Dom,
    mut layout: Option<&mut dyn FrameLayout>,
    sink: &mut dyn LoadSink,
    frame: FrameId,
    token: Option<DevToolsFrameToken>,
    document: &NodeRoot,
) {
    let links = dom.read(|cx| {
        let document = document.get(cx.gc);
        let mut roots: Vec<(NodeRef<'_>, bool)> = cx
            .sheet_changed_roots(document)
            .into_iter()
            .map(|root| (root, true))
            .collect();
        if cx
            .style_flags(document)
            .contains(dom::StyleFlags::STYLE_SHEETS_CHANGED)
        {
            roots.insert(0, (document, false));
        }
        let mut links = Vec::new();
        for (root, in_shadow) in roots {
            let mut node = cx.first_child(root);
            while let Some(at) = node {
                if let Some(href) = cx.stylesheet_link_href(at)
                    && !cx.sheet_requested(at)
                {
                    // HTML's CORS settings attribute: by CORS with one,
                    // `use-credentials` including them.
                    let cors = cx
                        .get_attribute(at, "crossorigin")
                        .map(|value| ScriptCors::from_attribute(&value.to_str()));
                    links.push(LinkToLoad {
                        link: cx.root(at),
                        id: cx.node_id(at),
                        href,
                        cors,
                        nonce: cx.nonce(at),
                        integrity: cx
                            .get_attribute(at, "integrity")
                            .map(|value| value.to_str().into_owned())
                            .unwrap_or_default(),
                        blocks_nothing: in_shadow || cx.is_alternate_stylesheet(at),
                        parser_inserted: cx.script_flags(at).parser_inserted,
                        media: cx.stylesheet_media(at),
                        referrer_policy: crate::image::element_referrer_policy(cx, at)
                            .or_fallback(cx.document_referrer_policy(document))
                            .effective(),
                    });
                }
                node = next_in_tree_order(cx, at, root);
            }
        }
        links
    });
    for link in links {
        let (document_id, link_document, url) = dom.read(|cx| {
            let element = link.link.get(cx.gc);
            let document = document.get(cx.gc);
            (
                cx.node_id(document),
                cx.node_id(cx.document_of(element)),
                cx.resolve_url(document, link.href.trim()),
            )
        });
        let blocks_scripts = !link.blocks_nothing
            && link.parser_inserted
            && link.media.as_deref().is_none_or(|media| {
                layout
                    .as_deref_mut()
                    .and_then(|layout| layout.media_environment(link_document))
                    .is_none_or(|environment| {
                        css::media::MediaQueryList::parse(media).matches(&environment)
                    })
            });
        dom.read(|cx| cx.set_sheet_requested(link.link.get(cx.gc)));
        let Some(url) = url else {
            dom.mutate(|cx| cx.note_load_failed(document.get(cx.gc), link.href));
            continue;
        };
        let (mut origin, request_origin) = crate::engine::load_origin(
            dom,
            document_id,
            // Formatted only here, for a sheet sent: this runs after every
            // task for every frame, and mostly sends nothing.
            token.map(|token| token.to_string()),
            Some(document),
            &dom::LoadInitiator::Element(link.id),
        );
        origin.referrer =
            dom.read(|cx| crate::fetch::document_referrer_url(cx, document.get(cx.gc)));
        origin.referrer_policy = link.referrer_policy;
        // One in the body holds up only what comes after it. That there is a
        // body says nothing: the parser may be well into it before a sheet of
        // the `<head>` is asked for.
        origin.render_blocking = blocks_scripts
            && dom.read(|cx| {
                let body = cx.body(document.get(cx.gc));
                !body.is_some_and(|body| cx.is_inclusive_ancestor(body, link.link.get(cx.gc)))
            });
        // Its document's Content Security Policy (`style-src-elem`), its
        // nonce the `<link>`'s: one refused is never sent and fails as one
        // the browser refused would, its `error` fired.
        let metadata = site::csp::FetchMetadata {
            nonce: link.nonce,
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
        let sent = match refusal {
            None => sink.start_sheet_fetch(
                frame,
                document_id,
                &effective_url,
                link.cors,
                request_origin.as_deref(),
                &origin,
            ),
            Some(reason) => {
                sink.refuse_subresource(frame, document_id, &effective_url, reason, &origin)
            }
        };
        let Some(request_id) = sent else {
            dom.mutate(|cx| cx.note_load_failed(document.get(cx.gc), effective_url));
            continue;
        };
        dom.mutate(|cx| {
            cx.sheet_sent(
                link.link.get(cx.gc),
                request_id,
                SentSheet {
                    link: link.id,
                    document: document_id,
                    url: effective_url,
                    blocks_render: !link.blocks_nothing,
                    blocks_scripts,
                    metadata,
                    integrity: link.integrity,
                },
            );
        });
    }
}

/// The node after `node` in tree order, within `root`'s subtree.
fn next_in_tree_order<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    node: NodeRef<'gc>,
    root: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    if let Some(child) = cx.first_child(node) {
        return Some(child);
    }
    let mut at = node;
    loop {
        if NodeRef::ptr_eq(at, root) {
            return None;
        }
        if let Some(next) = cx.next_sibling(at) {
            return Some(next);
        }
        at = cx.parent(at)?;
    }
}
