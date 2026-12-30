//! The `<link>`s' sheets asked for (`send_sheet_fetches`): each of a
//! frame's document's tree and its shadow trees once, through the load
//! sink, its URL against the document's; what each blocks as the DOM keeps
//! it (one of media that match, not alternate and not a shadow tree's,
//! blocks its scripts if the parser made it, and its rendering if that is
//! at work); an `href` that doesn't parse, or a request that went nowhere, noted as
//! failed; one the document's `style-src-elem` refuses handed to the host
//! refused. And the sheets that those of `<style>`s and `<link>`s import.

use std::any::Any;
use std::sync::Arc;

use computed_style::ComputedStyle;
use css::media::MediaEnvironment;
use dom::{
    Cx, Dom, NodeId, NodeRef, NodeRoot, QualName, ScriptCors, ScriptFlags, ShadowRootInit,
    ShadowRootMode, SlotAssignmentMode,
};
use dom_api::{FetchOrigin, FrameId, FrameLayout, LoadSink};
use gfx::{ElementBox, PointF, RectF, Viewport};

/// A sink that keeps what was asked: each sheet's URL and CORS settings,
/// and the request's origin; a request that goes nowhere for `refused`;
/// the URLs a policy refused.
#[derive(Default)]
struct Sink {
    sheets: Vec<(String, Option<ScriptCors>, Option<String>)>,
    refused: Option<String>,
    refused_by_policy: Vec<String>,
    origins: Vec<FetchOrigin>,
    cache_disabled: bool,
    next: u64,
}

impl LoadSink for Sink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        url: &str,
        cors: Option<ScriptCors>,
        request_origin: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<u64> {
        if self.refused.as_deref() == Some(url) {
            return None;
        }
        self.sheets
            .push((url.to_owned(), cors, request_origin.map(String::from)));
        self.origins.push(origin.clone());
        self.next += 1;
        Some(self.next)
    }

    fn refuse_subresource(
        &mut self,
        _: FrameId,
        _: NodeId,
        url: &str,
        _: dom::RefusalReason,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.refused_by_policy.push(url.to_owned());
        self.next += 1;
        Some(self.next)
    }

    fn cache_disabled(&self) -> bool {
        self.cache_disabled
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

/// A layout whose frames' media see a screen `width` wide.
struct Layout {
    width: f32,
}

impl FrameLayout for Layout {
    fn shows(&mut self, _: NodeId) -> bool {
        true
    }

    fn update_style_and_layout(&mut self, _: &Cx<'_, '_>) {}

    fn element_box(&self, _: NodeId) -> Option<ElementBox> {
        None
    }

    fn client_rects(&self, _: NodeId) -> Vec<RectF> {
        Vec::new()
    }

    // Of the layout, only the media are asked of it.
    fn viewport(&self) -> Viewport {
        unreachable!("not asked")
    }

    fn computed_style<'gc>(&self, _: &Cx<'_, 'gc>, _: NodeRef<'gc>) -> Option<Arc<ComputedStyle>> {
        None
    }

    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }

    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        None
    }

    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        Vec::new()
    }

    fn media_environment(&self, _: NodeId) -> Option<MediaEnvironment> {
        Some(MediaEnvironment::new(self.width, 600.0, 1.0))
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A `<link>` in `parent` with `attributes`, the parser's if
/// `parser_inserted`.
fn link<'gc>(
    cx: &Cx<'_, 'gc>,
    parent: NodeRef<'gc>,
    attributes: &[(&str, &str)],
    parser_inserted: bool,
) -> NodeRef<'gc> {
    let link = cx.create_element(cx.document_of(parent), QualName::html("link"));
    for (name, value) in attributes {
        cx.set_attribute(link, name, value);
    }
    cx.set_script_flags(
        link,
        ScriptFlags {
            parser_inserted,
            ..ScriptFlags::default()
        },
    );
    cx.append_child(parent, link).unwrap();
    link
}

/// A document at `https://example.test/dir/` with a `<head>`, its parser at
/// work: the document, rooted.
fn page(dom: &mut Dom) -> NodeRoot {
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        cx.create_window(document);
        cx.set_document_url(document, "https://example.test/dir/");
        cx.set_ready_state(document, dom::DocumentReadyState::Loading);
        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        let head = cx.create_element(document, QualName::html("head"));
        cx.append_child(html, head).unwrap();
        cx.root(document)
    })
}

fn head<'gc>(cx: &Cx<'_, 'gc>, document: &NodeRoot) -> NodeRef<'gc> {
    let html = cx.first_child(document.get(cx.gc)).unwrap();
    cx.first_child(html).unwrap()
}

/// The DOM's record of the sheet sent for `url`: whether it blocks
/// rendering and scripts.
fn blocks(dom: &Dom, request_id: u64) -> (bool, bool) {
    let sent = dom.sent_sheet(request_id).expect("sent");
    (sent.blocks_render, sent.blocks_scripts)
}

#[test]
fn each_links_sheet_is_asked_for_once_blocking_as_it_is() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        let head = head(cx, &document);
        link(cx, head, &[("rel", "stylesheet"), ("href", "a.css")], true);
        link(
            cx,
            head,
            &[("rel", "alternate stylesheet"), ("href", "b.css")],
            true,
        );
        link(
            cx,
            head,
            &[("rel", "stylesheet"), ("href", "c.css"), ("media", "print")],
            true,
        );
        link(
            cx,
            head,
            &[
                ("rel", "stylesheet"),
                ("href", "d.css"),
                ("crossorigin", "use-credentials"),
            ],
            false,
        );
        link(
            cx,
            head,
            &[("rel", "stylesheet"), ("href", "http://[")],
            true,
        );
        link(cx, head, &[("rel", "icon"), ("href", "e.png")], true);
        let host = cx.create_element(cx.document_of(head), QualName::html("div"));
        cx.append_child(head, host).unwrap();
        let shadow = cx.attach_shadow(
            host,
            ShadowRootInit {
                mode: ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        link(
            cx,
            shadow,
            &[
                ("rel", "stylesheet"),
                ("href", "f.css"),
                ("crossorigin", ""),
            ],
            true,
        );
    });
    let mut sink = Sink::default();
    let mut layout = Layout { width: 800.0 };
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut layout),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    let origin = Some("https://example.test".to_owned());
    assert_eq!(
        sink.sheets,
        [
            (
                "https://example.test/dir/a.css".to_owned(),
                None,
                origin.clone()
            ),
            (
                "https://example.test/dir/b.css".to_owned(),
                None,
                origin.clone()
            ),
            (
                "https://example.test/dir/c.css".to_owned(),
                None,
                origin.clone()
            ),
            (
                "https://example.test/dir/d.css".to_owned(),
                Some(ScriptCors::UseCredentials),
                origin.clone()
            ),
            (
                "https://example.test/dir/f.css".to_owned(),
                Some(ScriptCors::Anonymous),
                origin
            ),
        ]
    );
    // The parser's of media that match blocks rendering and its scripts;
    // one of others, an alternate one, script's and a shadow tree's block
    // nothing.
    assert_eq!(blocks(&dom, 1), (true, true));
    assert_eq!(blocks(&dom, 2), (false, false));
    assert_eq!(blocks(&dom, 3), (false, false), "print doesn't match");
    assert_eq!(blocks(&dom, 4), (false, false), "script's");
    assert_eq!(blocks(&dom, 5), (false, false), "a shadow tree's");
    assert_eq!(dom.sent_sheets_of(id), 5);
    dom.mutate(|cx| {
        let document = document.get(cx.gc);
        assert_eq!(cx.take_failed_loads(document), ["http://["]);
        assert!(cx.has_load_requests(document));
    });

    // Asked for once: none again, but a new one.
    dom.mutate(|cx| {
        let head = head(cx, &document);
        link(cx, head, &[("rel", "stylesheet"), ("href", "g.css")], false);
    });
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut layout),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    assert_eq!(sink.sheets.len(), 6);
    assert_eq!(sink.sheets[5].0, "https://example.test/dir/g.css");
    assert!(dom.read(|cx| cx.take_failed_loads(document.get(cx.gc)).is_empty()));
}

#[test]
fn media_match_as_the_frame_sees_them() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        let head = head(cx, &document);
        let wide = [
            ("rel", "stylesheet"),
            ("href", "wide.css"),
            ("media", "(min-width: 1000px)"),
        ];
        link(cx, head, &wide, true);
    });
    let mut sink = Sink::default();
    let mut layout = Layout { width: 800.0 };
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut layout),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    assert_eq!(blocks(&dom, 1), (false, false), "too narrow");
    dom.mutate(|cx| {
        let head = head(cx, &document);
        let wide = [
            ("rel", "stylesheet"),
            ("href", "wide2.css"),
            ("media", "(min-width: 1000px)"),
        ];
        link(cx, head, &wide, true);
    });
    let mut wider = Layout { width: 1200.0 };
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut wider),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    assert_eq!(blocks(&dom, 2), (true, true), "wide enough");
    // No layout to ask (a frame given no size yet): it matches.
    dom.mutate(|cx| {
        let head = head(cx, &document);
        let print = [
            ("rel", "stylesheet"),
            ("href", "print.css"),
            ("media", "print"),
        ];
        link(cx, head, &print, true);
    });
    dom_api::send_sheet_fetches(&mut dom, None, &mut sink, FrameId(1), None, &document);
    assert_eq!(blocks(&dom, 3), (true, true));
}

#[test]
fn a_request_that_went_nowhere_is_noted_failed() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        let head = head(cx, &document);
        link(cx, head, &[("rel", "stylesheet"), ("href", "a.css")], true);
    });
    let mut sink = Sink {
        refused: Some("https://example.test/dir/a.css".to_owned()),
        ..Sink::default()
    };
    dom_api::send_sheet_fetches(&mut dom, None, &mut sink, FrameId(1), None, &document);
    assert!(sink.sheets.is_empty());
    dom.mutate(|cx| {
        let document = document.get(cx.gc);
        assert_eq!(
            cx.take_failed_loads(document),
            ["https://example.test/dir/a.css"]
        );
        assert!(!cx.has_load_requests(document));
        assert!(!cx.sheets_block_scripts(document));
    });
}

/// A sheet its document's `style-src-elem` (or what it falls back to)
/// refuses is handed to the host refused, never asked for, and kept as
/// sent, so that its failure unblocks what it blocks and fires its
/// `error`; its `<link>`'s nonce lets one through, which the DOM keeps for
/// its redirects. `'strict-dynamic'` counts for nothing for a sheet.
#[test]
fn a_sheet_its_documents_policy_refuses_is_handed_over_refused() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        let own = site::csp::SelfSource::new("https", "example.test", Some(443));
        let policies: Arc<[site::csp::Policy]> = [
            "style-src 'self' 'nonce-abc'",
            "default-src 'strict-dynamic' https://example.test 'nonce-abc'",
        ]
        .iter()
        .map(|text| {
            site::csp::Policy::parse(
                text,
                site::csp::Disposition::Enforce,
                site::csp::Delivery::Header,
                &own,
            )
        })
        .collect();
        cx.set_document_content_security_policies(document.get(cx.gc), policies);
        let head = head(cx, &document);
        link(cx, head, &[("rel", "stylesheet"), ("href", "a.css")], true);
        link(
            cx,
            head,
            &[("rel", "stylesheet"), ("href", "https://other.test/b.css")],
            true,
        );
        link(
            cx,
            head,
            &[
                ("rel", "stylesheet"),
                ("href", "https://other.test/c.css"),
                ("nonce", "abc"),
            ],
            false,
        );
    });
    let mut sink = Sink::default();
    let mut layout = Layout { width: 800.0 };
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut layout),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    let sent: Vec<&str> = sink.sheets.iter().map(|(url, ..)| url.as_str()).collect();
    assert_eq!(
        sent,
        ["https://example.test/dir/a.css", "https://other.test/c.css"]
    );
    assert_eq!(sink.refused_by_policy, ["https://other.test/b.css"]);
    // Refused, it is kept as sent, blocking as it would, till it fails.
    assert_eq!(blocks(&dom, 2), (true, true));
    assert_eq!(dom.sent_sheet(2).unwrap().url, "https://other.test/b.css");
    assert!(
        dom.sent_sheet(2).unwrap().request.is_none(),
        "none to share"
    );
    assert_eq!(dom.sent_sheet(3).unwrap().metadata.nonce, "abc");
    let told: Vec<String> = dom
        .take_console_notes()
        .into_iter()
        .map(|note| note.text)
        .collect();
    // Both policies refuse it: the second's `'strict-dynamic'` lets no
    // sheet through.
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told.iter()
            .all(|text| text
                .starts_with("Loading the stylesheet 'https://other.test/b.css' violates")),
        "{told:?}"
    );
}

#[test]
fn mixed_content_refuses_insecure_stylesheet() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        cx.set_document_prohibits_mixed_security_contexts(document.get(cx.gc), true);
        let head = head(cx, &document);
        link(
            cx,
            head,
            &[
                ("rel", "stylesheet"),
                ("href", "https://example.test/ok.css"),
            ],
            true,
        );
        link(
            cx,
            head,
            &[
                ("rel", "stylesheet"),
                ("href", "http://insecure.test/bad.css"),
            ],
            true,
        );
    });
    let mut sink = Sink::default();
    let mut layout = Layout { width: 800.0 };
    dom_api::send_sheet_fetches(
        &mut dom,
        Some(&mut layout),
        &mut sink,
        FrameId(1),
        None,
        &document,
    );
    let sent: Vec<&str> = sink.sheets.iter().map(|(url, ..)| url.as_str()).collect();
    assert_eq!(sent, ["https://example.test/ok.css"]);
    assert_eq!(sink.refused_by_policy, ["http://insecure.test/bad.css"]);
    let notes = dom.take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, dom::ConsoleSource::Security);
    assert_eq!(notes[0].level, dom::ConsoleLevel::Error);
    assert!(notes[0].text.contains("http://insecure.test/bad.css"));
    assert!(notes[0].text.contains("stylesheet"));
}

/// A `<style>` of `css` in `parent`, the parser's if `parser_inserted`.
fn style<'gc>(
    cx: &Cx<'_, 'gc>,
    parent: NodeRef<'gc>,
    css: &str,
    parser_inserted: bool,
) -> NodeRef<'gc> {
    let document = cx.document_of(parent);
    let style = cx.create_element(document, QualName::html("style"));
    cx.append_child(style, cx.create_text(document, css))
        .unwrap();
    cx.set_script_flags(
        style,
        ScriptFlags {
            parser_inserted,
            ..ScriptFlags::default()
        },
    );
    cx.append_child(parent, style).unwrap();
    style
}

/// `send_sheet_fetches` of `document`, in a layout 800 wide.
fn send(dom: &mut Dom, sink: &mut Sink, document: &NodeRoot) {
    let mut layout = Layout { width: 800.0 };
    dom_api::send_sheet_fetches(dom, Some(&mut layout), sink, FrameId(1), None, document);
}

/// The sheet of the request numbered `request_id`, an `@import`'s, came:
/// `css`, from `url`.
fn come(dom: &mut Dom, request_id: u64, context: css::UrlContext, css: &str) {
    let contents = Arc::new(css::StyleSheetContents::parse(css, Some(context)));
    dom.mutate(|cx| {
        let (sent, owner) = cx.take_sent_sheets(request_id).pop().expect("sent");
        let import = sent.import.expect("an @import's");
        cx.import_came(
            owner.unwrap(),
            &import.place,
            &css::ImportedSheet::Loaded(contents),
        );
    });
}

/// What a `<style>` imports is asked for against the sheet it is in, by no
/// CORS: its referrer that sheet's URL and policy, the document's for the
/// `<style>`'s own; the page not told of what another origin's sheet asks
/// for. What a sheet that came imports is asked for next.
#[test]
fn an_import_is_asked_for_as_its_sheet_says() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        cx.set_document_referrer_policy(document.get(cx.gc), dom::ReferrerPolicy::Origin);
        let css = "@import 'a.css'; @import 'https://other.test/b.css'; p {}";
        style(cx, head(cx, &document), css, true);
    });
    let mut sink = Sink::default();
    send(&mut dom, &mut sink, &document);
    let url = |sink: &Sink, at: usize| sink.sheets[at].0.clone();
    assert_eq!(url(&sink, 0), "https://example.test/dir/a.css");
    assert_eq!(url(&sink, 1), "https://other.test/b.css");
    assert_eq!(sink.sheets[0].1, None, "no CORS");
    assert_eq!(sink.sheets[0].2.as_deref(), Some("https://example.test"));
    let own = &sink.origins[0];
    assert_eq!(own.referrer.as_deref(), Some("https://example.test/dir/"));
    assert_eq!(own.referrer_policy, dom::ReferrerPolicy::Origin);
    assert_eq!(own.resource_initiator, Some(dom::ResourceInitiator::Css));
    assert_eq!(own.stylesheet.as_deref(), Some("https://example.test/dir/"));
    assert!(own.render_blocking);
    let import = dom.sent_sheet(1).unwrap().import.unwrap();
    assert_eq!(
        (&*import.place.prelude().href, import.charset),
        ("a.css", None)
    );

    let context = |url: &str| css::UrlContext::new(url.parse().unwrap(), url);
    come(
        &mut dom,
        1,
        context("https://example.test/sheets/a.css")
            .with_referrer_policy(dom::ReferrerPolicy::NoReferrer)
            .with_charset("Big5"),
        "@import 'c.css';",
    );
    come(
        &mut dom,
        2,
        context("https://other.test/b.css").with_origin_clean(false),
        "@import 'd.css';",
    );
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 4);
    assert_eq!(url(&sink, 2), "https://example.test/sheets/c.css");
    let nested = &sink.origins[2];
    assert_eq!(
        nested.referrer.as_deref(),
        Some("https://example.test/sheets/a.css")
    );
    assert_eq!(nested.referrer_policy, dom::ReferrerPolicy::NoReferrer);
    assert_eq!(nested.resource_initiator, Some(dom::ResourceInitiator::Css));
    let import = dom.sent_sheet(3).unwrap().import.unwrap();
    assert_eq!(import.charset, Some("Big5"));
    assert_eq!(url(&sink, 3), "https://other.test/d.css");
    let untold = &sink.origins[3];
    assert_eq!(untold.resource_initiator, None);
    assert_eq!(untold.referrer.as_deref(), Some("https://other.test/b.css"));
    // One of no policy of its own (a `data:` sheet's), its document's.
    assert_eq!(untold.referrer_policy, dom::ReferrerPolicy::Origin);
}

/// A `<link>` whose sheet came is looked at again for what that imports: its
/// own isn't asked for again, nor as its attributes change.
#[test]
fn a_link_is_asked_for_once_whatever_its_sheet_imports() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    let owner = dom.mutate(|cx| {
        let attributes = [("rel", "stylesheet"), ("href", "a.css")];
        cx.root(link(cx, head(cx, &document), &attributes, true))
    });
    let mut sink = Sink::default();
    send(&mut dom, &mut sink, &document);
    let url = "https://example.test/dir/a.css";
    dom.mutate(|cx| {
        cx.take_sent_sheets(1).pop().expect("sent");
        let context = css::UrlContext::new(url.parse().unwrap(), url);
        let contents = css::StyleSheetContents::parse("@import 'b.css';", Some(context));
        cx.set_link_sheet(owner.get(cx.gc), Arc::new(contents), url, true);
    });
    send(&mut dom, &mut sink, &document);
    dom.mutate(|cx| cx.set_attribute(owner.get(cx.gc), "rel", "stylesheet author"));
    send(&mut dom, &mut sink, &document);
    let urls: Vec<&str> = sink.sheets.iter().map(|(url, ..)| &**url).collect();
    assert_eq!(urls, [url, "https://example.test/dir/b.css"]);
}

/// It blocks what its element's own sheet would, rendering and scripts, if
/// every media it is under match, the element's and each `@import`'s;
/// neither if script made the element, in a shadow tree or an alternate
/// `<link>`'s.
#[test]
fn an_import_blocks_as_its_elements_sheet_would() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    dom.mutate(|cx| {
        let head = head(cx, &document);
        style(cx, head, "@import '1'; @import '2' print;", true);
        style(cx, head, "@import '3' (min-width: 1px);", false);
        let print = cx.create_element(cx.document_of(head), QualName::html("style"));
        cx.set_attribute(print, "media", "print");
        cx.append_child(print, cx.create_text(cx.document_of(head), "@import '4';"))
            .unwrap();
        cx.append_child(head, print).unwrap();
        let host = cx.create_element(cx.document_of(head), QualName::html("div"));
        cx.append_child(head, host).unwrap();
        let shadow = cx.attach_shadow(
            host,
            ShadowRootInit {
                mode: ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        style(cx, shadow, "@import '5';", true);
        let alternate = link(
            cx,
            head,
            &[("rel", "alternate stylesheet"), ("href", "a.css")],
            true,
        );
        cx.set_sheet_requested(alternate);
        let url = "https://example.test/dir/a.css";
        let context = css::UrlContext::new(url.parse().unwrap(), url);
        let contents = css::StyleSheetContents::parse("@import '6';", Some(context));
        cx.set_link_sheet(alternate, Arc::new(contents), url, true);
    });
    let mut sink = Sink::default();
    send(&mut dom, &mut sink, &document);
    let blocked = |dom: &Dom| -> Vec<(bool, bool)> {
        (1..=6).map(|request_id| blocks(dom, request_id)).collect()
    };
    let none = (false, false);
    assert_eq!(blocked(&dom), [(true, true), none, none, none, none, none]);
    // Under one of media that match, one of media that don't, and the
    // other way round.
    let context = |url: &str| css::UrlContext::new(url.parse().unwrap(), url);
    let nested = "@import '7' print; @import '8';";
    come(&mut dom, 1, context("https://example.test/1"), nested);
    come(
        &mut dom,
        2,
        context("https://example.test/2"),
        "@import '9';",
    );
    send(&mut dom, &mut sink, &document);
    assert_eq!(blocks(&dom, 7), none);
    assert_eq!(blocks(&dom, 8), (true, true));
    assert_eq!(blocks(&dom, 9), none);
}

/// Rendering waits for what the parser put in while it was at work,
/// wherever it is, though asked for once it is done, and for what that
/// imports, though it comes later still. Not for what is put in or changed
/// then, whoever made its element: the page may be drawn already. The
/// parser's scripts, if there were any, would.
#[test]
fn rendering_waits_for_what_the_parser_put_in_alone() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    let own = dom.mutate(|cx| {
        let head = head(cx, &document);
        let body = cx.create_element(cx.document_of(head), QualName::html("body"));
        cx.append_child(cx.parent(head).unwrap(), body).unwrap();
        link(cx, body, &[("rel", "stylesheet"), ("href", "1")], true);
        let own = style(cx, head, "@import '2'; @import '3' print;", true);
        cx.set_ready_state(document.get(cx.gc), dom::DocumentReadyState::Interactive);
        cx.root(own)
    });
    let mut sink = Sink::default();
    send(&mut dom, &mut sink, &document);
    assert_eq!(blocks(&dom, 1), (true, true), "in the body");
    assert_eq!(blocks(&dom, 2), (true, true));
    assert_eq!(blocks(&dom, 3), (false, false));

    // As `sheet_fetched` does as a sheet comes.
    let context = |url: &str| css::UrlContext::new(url.parse().unwrap(), url);
    let blocked = |dom: &mut Dom, request_id, came: &str, nested: &str| {
        let blocks_render = dom.sent_sheet(request_id).unwrap().blocks_render;
        come(dom, request_id, context(came), nested);
        if blocks_render {
            dom.mutate(|cx| cx.imports_block_render(own.get(cx.gc)));
        }
    };
    blocked(&mut dom, 2, "https://example.test/2", "@import '4';");
    send(&mut dom, &mut sink, &document);
    assert_eq!(blocks(&dom, 4), (true, true), "as the one it is in");
    blocked(&mut dom, 3, "https://example.test/3", "@import '5';");
    send(&mut dom, &mut sink, &document);
    assert_eq!(blocks(&dom, 5), (false, false), "print's");
    // The last, which imports nothing: what comes next is of no account.
    blocked(&mut dom, 4, "https://example.test/4", "p {}");

    dom.mutate(|cx| {
        let sheet = cx.owner_sheet(own.get(cx.gc)).unwrap();
        let edited = cx
            .style_sheet_contents(sheet)
            .insert_rule("@import '6';", 0);
        cx.css_rule_inserted(
            dom::RuleParent::Sheet(sheet),
            dom::Rules::Sheet(edited.unwrap()),
            0,
        );
        let head = head(cx, &document);
        link(cx, head, &[("rel", "stylesheet"), ("href", "7")], true);
    });
    send(&mut dom, &mut sink, &document);
    let urls: Vec<&str> = sink.sheets.iter().map(|(url, ..)| &**url).collect();
    assert_eq!(
        urls[5..],
        ["https://example.test/dir/6", "https://example.test/dir/7"]
    );
    assert_eq!(blocks(&dom, 6), (false, true), "script's in the parser's");
    assert_eq!(blocks(&dom, 7), (false, true), "after the parser");
}

/// One whose request goes nowhere has failed, as one its document's policy
/// refuses will as its response comes; the first has its element's event
/// queued then and there.
#[test]
fn an_import_that_goes_nowhere_failed() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    let owner = dom.mutate(|cx| {
        let style = style(cx, head(cx, &document), "@import 'gone.css';", true);
        cx.root(style)
    });
    let mut sink = Sink {
        refused: Some("https://example.test/dir/gone.css".to_owned()),
        ..Sink::default()
    };
    send(&mut dom, &mut sink, &document);
    dom.mutate(|cx| {
        let sheet = cx.owner_sheet(owner.get(cx.gc)).unwrap();
        let contents = cx.style_sheet_contents(sheet);
        assert!(contents.import_failed() && !contents.has_pending_imports());
        assert_eq!(
            cx.take_failed_loads(document.get(cx.gc)),
            ["https://example.test/dir/gone.css"]
        );
        assert_eq!(cx.take_imports_event(owner.get(cx.gc)), None, "queued");

        let own = site::csp::SelfSource::new("https", "example.test", Some(443));
        let policy = site::csp::Policy::parse(
            "style-src-elem 'self' 'unsafe-inline'",
            site::csp::Disposition::Enforce,
            site::csp::Delivery::Header,
            &own,
        );
        cx.set_document_content_security_policies(document.get(cx.gc), [policy].into());
        style(
            cx,
            head(cx, &document),
            "@import 'https://other.test/a';",
            true,
        );
    });
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.refused_by_policy, ["https://other.test/a"]);
    assert_eq!(blocks(&dom, 1), (true, true), "till it fails");
}

/// Elements that ask for the same sheet in the same way while it is on its
/// way have one request: `<link>`s and `@import`s alike, whatever sheet an
/// `@import` is in, each still blocking as it would. By CORS, with a nonce
/// or integrity metadata, in another encoding or hidden from the page, it is
/// another. Each one a policy refuses is told of. Once it came, and wasn't
/// kept, it is asked for anew.
#[test]
fn one_request_does_for_all_that_ask_alike() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    let plain = [("rel", "stylesheet"), ("href", "a.css")];
    dom.mutate(|cx| {
        let head = head(cx, &document);
        link(cx, head, &plain, false);
        link(cx, head, &plain, true);
        style(cx, head, "@import 'a.css'; @import 'other.css';", false);
        link(cx, head, &[plain[0], plain[1], ("crossorigin", "")], false);
        link(cx, head, &[plain[0], plain[1], ("nonce", "a")], false);
        link(cx, head, &[plain[0], plain[1], ("integrity", "b")], false);
    });
    let mut sink = Sink::default();
    send(&mut dom, &mut sink, &document);
    let sent = |sink: &Sink, from: usize| -> Vec<String> {
        sink.sheets[from..]
            .iter()
            .map(|(url, ..)| url.replace("https://example.test/dir/", ""))
            .collect()
    };
    assert_eq!(
        sent(&sink, 0),
        ["a.css", "other.css", "a.css", "a.css", "a.css"]
    );
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    assert!(dom.sheets_block_render(id), "the parser's does");
    assert!(dom.sheets_pending_for_scripts(id));

    // What `other.css` imports, in its encoding; then what one the page may
    // not read does.
    let context = |encoding: &'static str, readable| {
        css::UrlContext::new(
            "https://example.test/dir/other.css".parse().unwrap(),
            "https://example.test/dir/other.css",
        )
        .with_charset(encoding)
        .with_origin_clean(readable)
    };
    let importing = "@import 'a.css'; @import 'more.css';";
    come(&mut dom, 2, context("UTF-8", true), importing);
    send(&mut dom, &mut sink, &document);
    assert_eq!(sent(&sink, 5), ["more.css"], "a.css is on its way");
    come(&mut dom, 6, context("Big5", true), "@import 'a.css';");
    send(&mut dom, &mut sink, &document);
    assert_eq!(sent(&sink, 6), ["a.css"], "in another encoding");
    dom.mutate(|cx| {
        style(cx, head(cx, &document), "@import 'more.css';", false);
    });
    send(&mut dom, &mut sink, &document);
    come(&mut dom, 8, context("UTF-8", false), "@import 'a.css';");
    send(&mut dom, &mut sink, &document);
    assert_eq!(sent(&sink, 7), ["more.css", "a.css"], "not told of");

    dom.mutate(|cx| {
        let waiting = cx.take_sent_sheets(1);
        let import = |sheet: &dom::SentSheet| sheet.import.is_some();
        let kinds: Vec<bool> = waiting.iter().map(|(sheet, _)| import(sheet)).collect();
        assert_eq!(kinds, [false, false, true, true]);
        link(cx, head(cx, &document), &plain, false);
    });
    send(&mut dom, &mut sink, &document);
    assert_eq!(sent(&sink, 9), ["a.css"], "it came");

    dom.mutate(|cx| {
        let policy = site::csp::Policy::parse(
            "style-src 'none'",
            site::csp::Disposition::Enforce,
            site::csp::Delivery::Header,
            &site::csp::SelfSource::new("https", "example.test", Some(443)),
        );
        cx.set_document_content_security_policies(document.get(cx.gc), [policy].into());
        let head = head(cx, &document);
        link(cx, head, &plain, false);
        link(cx, head, &plain, false);
    });
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 10);
    assert_eq!(sink.refused_by_policy.len(), 2);
}

/// The sheet of the request numbered `request_id` came, `css`, for all that
/// wait for it, fresh until `fresh_until`: its contents.
fn load(
    dom: &mut Dom,
    document: &NodeRoot,
    request_id: u64,
    css: &str,
    fresh_until: Option<i64>,
) -> Arc<css::StyleSheetContents> {
    dom.mutate(|cx| {
        let sheets = cx.take_sent_sheets(request_id);
        let sent = sheets.first().expect("sent").0.clone();
        let context = css::UrlContext::new(sent.url.parse().unwrap(), &sent.url);
        let contents = cx.sheet_loaded(document.get(cx.gc), &sent, css, context, fresh_until);
        for (sent, owner) in sheets {
            let owner = owner.unwrap();
            match &sent.import {
                Some(import) => {
                    let sheet = css::ImportedSheet::Loaded(contents.clone());
                    cx.import_came(owner, &import.place, &sheet);
                }
                None => cx.set_link_sheet(owner, contents.clone(), &sent.url, true),
            }
        }
        contents
    })
}

/// The events to fire at elements of `document`, by their tag, taken.
fn events(
    dom: &mut Dom,
    tokens: &dom::TaskTokens,
    document: &NodeRoot,
) -> Vec<(String, dom::NameId)> {
    let due = tokens.take_due();
    dom.mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        due.into_iter()
            .filter_map(|number| {
                let (element, kind, _) =
                    cx.take_element_task_numbered(cx.window_context(window), number)?;
                match kind {
                    dom::ElementTaskKind::Fire(event) => {
                        Some((cx.node_name(element?).to_string(), event))
                    }
                    _ => None,
                }
            })
            .collect()
    })
}

/// What its document loaded does for whoever asks for it later: elements of
/// `<link>`s and `@import`s alike have it, and what it imports, as they are
/// looked at, with no request, holding nothing, their `load` to fire. After
/// the document's `load` only while it is fresh, and never then with the
/// cache disabled; one asked for again that comes the same is of the same
/// contents. A policy is asked all the same.
#[test]
fn a_sheet_its_document_loaded_does_for_those_that_ask_later() {
    let tokens = dom::TaskTokens::new();
    let mut dom = Dom::new();
    dom.set_task_waker(tokens.waker());
    let document = page(&mut dom);
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let mut sink = Sink::default();
    let add_link_to = |dom: &mut Dom, href| {
        dom.mutate(|cx| {
            let head = head(cx, &document);
            let attributes = [("rel", "stylesheet"), ("href", href)];
            cx.root(link(cx, head, &attributes, true))
        })
    };
    let add_link = |dom: &mut Dom| add_link_to(dom, "a.css");
    let add_style = |dom: &mut Dom| {
        dom.mutate(|cx| {
            let head = head(cx, &document);
            cx.root(style(cx, head, "@import 'a.css'; p {}", true))
        })
    };
    let contents = |dom: &Dom, owner: &NodeRoot| {
        dom.read(|cx| {
            let sheet = cx.owner_sheet(owner.get(cx.gc))?;
            Some(cx.style_sheet_contents(sheet).clone())
        })
    };
    let loaded = |tag: &str| (tag.to_uppercase(), dom::names::event::LOAD);

    let first = add_link(&mut dom);
    send(&mut dom, &mut sink, &document);
    load(&mut dom, &document, 1, "@import 'b.css'; a {}", Some(0));
    send(&mut dom, &mut sink, &document);
    load(&mut dom, &document, 2, "b {}", Some(0));
    assert_eq!(sink.sheets.len(), 2);
    dom.mutate(|cx| cx.queue_imports_event(first.get(cx.gc)));
    assert_eq!(events(&mut dom, &tokens, &document), [loaded("link")]);

    // Though it is stale, and the cache disabled: the document is loading.
    sink.cache_disabled = true;
    let later = add_link(&mut dom);
    let plain = add_link_to(&mut dom, "b.css");
    let importing = [add_style(&mut dom), add_style(&mut dom)];
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 2, "{:?}", sink.sheets);
    assert!(!dom.sheets_block_render(id) && !dom.sheets_pending_for_scripts(id));
    let whole = contents(&dom, &first).unwrap();
    assert!(!whole.has_pending_imports());
    assert!(Arc::ptr_eq(&whole, &contents(&dom, &later).unwrap()));
    assert!(contents(&dom, &plain).is_some());
    let [one, other] = importing.map(|style| contents(&dom, &style).unwrap());
    assert!(Arc::ptr_eq(&one, &other) && !one.has_pending_imports());
    let imported = one.rules()[0].as_import().unwrap().contents();
    assert!(Arc::ptr_eq(imported.unwrap(), &whole));
    dom.mutate(|cx| {
        let sheet = cx.owner_sheet(later.get(cx.gc)).unwrap();
        assert_eq!(
            cx.style_sheet_href(sheet),
            Some("https://example.test/dir/a.css")
        );
        cx.set_completely_loaded(document.get(cx.gc));
    });
    let loads = ["link", "link", "style", "style"].map(loaded);
    assert_eq!(events(&mut dom, &tokens, &document), loads);

    // Stale: asked for again, and kept as it comes. What it imports is too.
    let later = add_link(&mut dom);
    sink.cache_disabled = false;
    send(&mut dom, &mut sink, &document);
    assert!(contents(&dom, &later).is_none());
    assert_eq!(sink.sheets.len(), 3);
    load(
        &mut dom,
        &document,
        3,
        "@import 'b.css'; a {}",
        Some(i64::MAX),
    );
    send(&mut dom, &mut sink, &document);
    load(&mut dom, &document, 4, "b {}", Some(i64::MAX));
    assert!(Arc::ptr_eq(&whole, &contents(&dom, &later).unwrap()));
    let later = add_link(&mut dom);
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 4, "fresh now");
    assert!(Arc::ptr_eq(&whole, &contents(&dom, &later).unwrap()));

    sink.cache_disabled = true;
    add_link(&mut dom);
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 5, "asked for with the cache disabled");
    sink.cache_disabled = false;

    dom.mutate(|cx| {
        let policy = site::csp::Policy::parse(
            "style-src 'none'",
            site::csp::Disposition::Enforce,
            site::csp::Delivery::Header,
            &site::csp::SelfSource::new("https", "example.test", Some(443)),
        );
        cx.set_document_content_security_policies(document.get(cx.gc), [policy].into());
    });
    let refused = add_link(&mut dom);
    send(&mut dom, &mut sink, &document);
    assert!(contents(&dom, &refused).is_none());
    assert_eq!(sink.refused_by_policy, ["https://example.test/dir/a.css"]);
}

/// One given a sheet that the document loaded still waits for what that
/// imports, if it is to be asked for, and holds what the sheet itself would.
#[test]
fn what_a_loaded_sheet_imports_blocks_as_it_would() {
    let mut dom = Dom::new();
    let document = page(&mut dom);
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let mut sink = Sink::default();
    let add = |dom: &mut Dom, parser_inserted| {
        dom.mutate(|cx| {
            let head = head(cx, &document);
            let attributes = [("rel", "stylesheet"), ("href", "a.css")];
            cx.root(link(cx, head, &attributes, parser_inserted))
        })
    };
    add(&mut dom, false);
    send(&mut dom, &mut sink, &document);
    load(&mut dom, &document, 1, "@import 'never.css';", Some(0));
    send(&mut dom, &mut sink, &document);
    load(&mut dom, &document, 2, "", None);

    let scripts = add(&mut dom, false);
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 3);
    assert!(
        sink.sheets[2].0.ends_with("/never.css"),
        "{:?}",
        sink.sheets
    );
    assert!(!dom.sheets_block_render(id) && !dom.sheets_pending_for_scripts(id));
    // The parser's, asked for once it is done.
    let parsers = add(&mut dom, true);
    dom.mutate(|cx| {
        cx.set_ready_state(document.get(cx.gc), dom::DocumentReadyState::Interactive);
    });
    send(&mut dom, &mut sink, &document);
    assert_eq!(sink.sheets.len(), 3, "on its way");
    assert!(dom.sheets_block_render(id) && dom.sheets_pending_for_scripts(id));
    load(&mut dom, &document, 3, "", None);
    dom.mutate(|cx| {
        for link in [scripts, parsers] {
            let event = cx.take_imports_event(link.get(cx.gc));
            assert_eq!(event, Some(dom::names::event::LOAD));
        }
    });
}
