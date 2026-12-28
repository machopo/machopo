//! The `<link>`s' sheets asked for (`send_sheet_fetches`): each of a
//! frame's document's tree and its shadow trees once, through the load
//! sink, its URL against the document's; what each blocks as the DOM keeps
//! it (the parser's of media that match blocks its scripts, one not
//! alternate and not a shadow tree's its rendering); an `href` that
//! doesn't parse, or a request that went nowhere, noted as failed; one
//! the document's `style-src-elem` refuses handed to the host refused.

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
        _: &FetchOrigin,
    ) -> Option<u64> {
        if self.refused.as_deref() == Some(url) {
            return None;
        }
        self.sheets
            .push((url.to_owned(), cors, request_origin.map(String::from)));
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

/// A document at `https://example.test/dir/` with a `<head>`: the
/// document, rooted.
fn page(dom: &mut Dom) -> NodeRoot {
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        cx.create_window(document);
        cx.set_document_url(document, "https://example.test/dir/");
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
    // The parser's of media that match blocks its scripts; an alternate
    // one and a shadow tree's block nothing.
    assert_eq!(blocks(&dom, 1), (true, true));
    assert_eq!(blocks(&dom, 2), (false, false));
    assert_eq!(blocks(&dom, 3), (true, false), "print doesn't match");
    assert_eq!(blocks(&dom, 4), (true, false), "script's");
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
    assert_eq!(blocks(&dom, 1), (true, false), "too narrow");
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
