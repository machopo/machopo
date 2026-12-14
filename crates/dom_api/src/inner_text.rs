//! HTML § 3.2.6.1 `HTMLElement.innerText` and `HTMLElement.outerText`
//! (Blink's `HTMLElement::innerText`, `setInnerText`, `outerText`,
//! `setOuterText`).

use dom::{NodeKind, NodeRef, QualName};

use crate::exception::{DomException, ExceptionName};
use crate::typed::DomStr;
use crate::{ApiCx, ApiError};

/// `HTMLElement.innerText` getter (HTML § 3.2.6.1).
///
/// Updates style and layout for the element's frame when connected and
/// delegates rendered text collection to `FrameLayout::rendered_text`,
/// falling back to `textContent` when disconnected, unrendered, or without a
/// layout host.
pub(crate) fn inner_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    if let Some(Some(rendered)) = cx.with_layout(this, |layout| layout.rendered_text(cx, this)) {
        return Ok(DomStr::fresh(rendered));
    }
    Ok(cx
        .text_content(this)
        .map_or_else(|| DomStr::fresh(""), DomStr::from))
}

/// `HTMLElement.outerText` getter (HTML § 3.2.6.1): identical to `innerText`.
pub(crate) fn outer_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    inner_text(cx, this)
}

/// HTML § 3.2.6.1 "rendered text fragment" for `value` in `document`:
/// splits on `\r\n`, `\r`, and `\n`, emitting non-empty `Text` nodes separated
/// by HTML `<br>` elements.
fn rendered_text_fragment<'gc>(
    cx: &ApiCx<'_, 'gc>,
    document: NodeRef<'gc>,
    value: &str,
) -> NodeRef<'gc> {
    let fragment = cx.create_document_fragment(document);
    let bytes = value.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' || b == b'\n' {
            if i > text_start {
                let text = cx.create_text(document, &value[text_start..i]);
                cx.append_child(fragment, text)
                    .expect("fresh fragment accepts Text child");
            }
            let br = cx.create_element(document, QualName::html("br"));
            cx.append_child(fragment, br)
                .expect("fresh fragment accepts <br> child");
            if b == b'\r' && bytes.get(i.saturating_add(1)) == Some(&b'\n') {
                i = i.saturating_add(2);
            } else {
                i = i.saturating_add(1);
            }
            text_start = i;
        } else {
            i = i.saturating_add(1);
        }
    }
    if text_start < value.len() {
        let text = cx.create_text(document, &value[text_start..]);
        cx.append_child(fragment, text)
            .expect("fresh fragment accepts Text child");
    }
    fragment
}

/// `HTMLElement.innerText` setter (HTML § 3.2.6.1).
pub(crate) fn set_inner_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    let document = cx.document_of(this);
    let fragment = rendered_text_fragment(cx, document, value);
    cx.replace_all(this, Some(fragment));
    Ok(())
}

/// `HTMLElement.outerText` setter (HTML § 3.2.6.1).
pub(crate) fn set_outer_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: NodeRef<'gc>,
    value: &str,
) -> Result<(), ApiError> {
    let Some(parent) = cx.parent(this) else {
        return Err(ApiError::Dom(DomException {
            name: ExceptionName::NoModificationAllowed,
            message: "outerText: the element has no parent".to_owned(),
        }));
    };
    let next = cx.next_sibling(this);
    let previous = cx.previous_sibling(this);
    let document = cx.document_of(this);
    let fragment = rendered_text_fragment(cx, document, value);
    if cx.first_child(fragment).is_none() {
        let empty = cx.create_text(document, "");
        cx.append_child(fragment, empty)?;
    }
    cx.replace_child(parent, fragment, this)?;
    // Merge adjacent Text nodes at the two replacement boundaries only
    // (HTML § 3.2.6.1 steps 7-8; do not normalize the whole parent).
    if let Some(next_node) = next
        && cx.kind(next_node) == NodeKind::Text
        && let Some(prev_of_next) = cx.previous_sibling(next_node)
        && cx.kind(prev_of_next) == NodeKind::Text
    {
        if let Some(next_data) = cx.data(next_node) {
            let offset = cx.data(prev_of_next).map_or(0, |d| d.utf16_len());
            cx.replace_data(prev_of_next, offset, 0, &next_data.to_str());
        }
        cx.remove(next_node);
    }
    if let Some(prev_node) = previous
        && cx.kind(prev_node) == NodeKind::Text
        && let Some(next_of_prev) = cx.next_sibling(prev_node)
        && cx.kind(next_of_prev) == NodeKind::Text
    {
        if let Some(next_data) = cx.data(next_of_prev) {
            let offset = cx.data(prev_node).map_or(0, |d| d.utf16_len());
            cx.replace_data(prev_node, offset, 0, &next_data.to_str());
        }
        cx.remove(next_of_prev);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::cell::Cell;
    use std::sync::Arc;

    use computed_style::ComputedStyle;
    use dom::{Cx, Dom, NodeId, NodeKind, NodeRef, ObserveOptions, QualName};
    use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};

    use super::*;
    use crate::layout::{FrameLayout, LayoutCell};

    fn dom_str_to_string(s: DomStr<'_>) -> String {
        match s {
            DomStr::Owned(d) => d.to_str().into_owned(),
            DomStr::InPlace(r) => r.borrow().to_str().into_owned(),
            DomStr::Fresh(c) => c.into_owned(),
            DomStr::Name(_) => unreachable!("inner_text never returns Name"),
        }
    }

    struct MockRenderedLayout {
        doc: NodeId,
        target: NodeId,
        rendered: Option<&'static str>,
        calls: Cell<usize>,
    }

    impl FrameLayout for MockRenderedLayout {
        fn shows(&mut self, document: NodeId) -> bool {
            self.doc == document
        }
        fn update_style_and_layout(&mut self, _: &Cx<'_, '_>) {}
        fn element_box(&self, _: NodeId) -> Option<ElementBox> {
            None
        }
        fn client_rects(&self, _: NodeId) -> Vec<RectF> {
            Vec::new()
        }
        fn rendered_text<'gc>(&self, cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<String> {
            self.calls.set(self.calls.get().saturating_add(1));
            (cx.node_id(element) == self.target)
                .then(|| self.rendered.map(str::to_owned))
                .flatten()
        }
        fn viewport(&self) -> Viewport {
            Viewport {
                size: SizeF::new(800.0, 600.0),
                device_scale_factor: 1.0,
                scroll: PointF::new(0.0, 0.0),
                content_size: SizeF::new(800.0, 600.0),
            }
        }
        fn window_screen_rect(&self) -> Option<RectF> {
            None
        }
        fn screen_info(&self) -> Option<protocol::renderer::ScreenInfo> {
            None
        }
        fn computed_style<'gc>(
            &self,
            _: &Cx<'_, 'gc>,
            _: NodeRef<'gc>,
        ) -> Option<Arc<ComputedStyle>> {
            None
        }
        fn element_at(&mut self, _: PointF) -> Option<NodeId> {
            None
        }
        fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
            Vec::new()
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn getter_uses_layout_only_when_connected_and_falls_back_on_none() {
        let mut dom = Dom::new();
        dom.mutate(|dom_cx| {
            let doc = dom_cx.create_document(true);
            let html = dom_cx.create_element(doc, QualName::html("html"));
            dom_cx.append_child(doc, html).unwrap();
            let div = dom_cx.create_element(doc, QualName::html("div"));
            let raw = dom_cx.create_text(doc, "  raw  ");
            dom_cx.append_child(div, raw).unwrap();
            dom_cx.append_child(html, div).unwrap();

            let layout: LayoutCell = Cell::new(Some(Box::new(MockRenderedLayout {
                doc: dom_cx.node_id(doc),
                target: dom_cx.node_id(div),
                rendered: Some("RENDERED"),
                calls: Cell::new(0),
            })));
            let api = ApiCx::with_layout_cell(dom_cx, &layout);
            assert_eq!(
                dom_str_to_string(inner_text(&api, div).unwrap()),
                "RENDERED"
            );
            assert_eq!(
                dom_str_to_string(outer_text(&api, div).unwrap()),
                "RENDERED"
            );

            // Detached element must NOT query layout and must fall back to raw textContent.
            dom_cx.remove(div);
            assert_eq!(dom_str_to_string(inner_text(&api, div).unwrap()), "  raw  ");

            // Re-attached with layout returning `None` falls back to raw textContent.
            dom_cx.append_child(html, div).unwrap();
            let none_layout: LayoutCell = Cell::new(Some(Box::new(MockRenderedLayout {
                doc: dom_cx.node_id(doc),
                target: dom_cx.node_id(div),
                rendered: None,
                calls: Cell::new(0),
            })));
            let api_none = ApiCx::with_layout_cell(dom_cx, &none_layout);
            assert_eq!(
                dom_str_to_string(inner_text(&api_none, div).unwrap()),
                "  raw  "
            );
        });
    }

    #[test]
    fn setters_handle_newlines_empty_outer_text_and_boundary_merges() {
        let mut dom = Dom::new();
        dom.mutate(|dom_cx| {
            let api = ApiCx::new(dom_cx);
            let doc = dom_cx.create_document(true);
            let div = dom_cx.create_element(doc, QualName::html("div"));

            set_inner_text(&api, div, "a\r\nb\rc\nd").unwrap();
            let mut tags_and_text = Vec::new();
            let mut cur = dom_cx.first_child(div);
            while let Some(child) = cur {
                match dom_cx.kind(child) {
                    NodeKind::Text => {
                        tags_and_text.push(dom_cx.data(child).unwrap().to_str().into_owned())
                    }
                    NodeKind::Element => tags_and_text.push("<br>".to_owned()),
                    _ => {}
                }
                cur = dom_cx.next_sibling(child);
            }
            assert_eq!(tags_and_text, ["a", "<br>", "b", "<br>", "c", "<br>", "d"]);

            // Detached outerText throws NoModificationAllowedError.
            let err = set_outer_text(&api, div, "x").unwrap_err();
            assert!(matches!(
                err,
                ApiError::Dom(DomException {
                    name: ExceptionName::NoModificationAllowed,
                    ..
                })
            ));

            // Empty outerText creates a single empty Text node.
            let container = dom_cx.create_element(doc, QualName::html("div"));
            let solo = dom_cx.create_element(doc, QualName::html("span"));
            dom_cx.append_child(container, solo).unwrap();
            set_outer_text(&api, solo, "").unwrap();
            let only = dom_cx.first_child(container).unwrap();
            assert_eq!(dom_cx.kind(only), NodeKind::Text);
            assert!(dom_cx.next_sibling(only).is_none());
            assert_eq!(dom_cx.data(only).unwrap().to_str(), "");

            // Boundary merge uses replace_data (queues MutationObserver characterData
            // records) and merges both adjacent Text siblings without normalizing outer ones.
            let outer = dom_cx.create_element(doc, QualName::html("div"));
            let t0 = dom_cx.create_text(doc, "A");
            let t1 = dom_cx.create_text(doc, "B");
            let mid = dom_cx.create_element(doc, QualName::html("span"));
            let t2 = dom_cx.create_text(doc, "D");
            let t3 = dom_cx.create_text(doc, "E");
            for n in [t0, t1, mid, t2, t3] {
                dom_cx.append_child(outer, n).unwrap();
            }
            let obs = dom_cx.create_mutation_observer();
            dom_cx.observe(
                obs,
                outer,
                ObserveOptions {
                    child_list: false,
                    attributes: false,
                    character_data: true,
                    subtree: true,
                    attribute_old_value: false,
                    character_data_old_value: true,
                },
                None,
            );
            set_outer_text(&api, mid, "X").unwrap();
            let mut texts = Vec::new();
            let mut cur = dom_cx.first_child(outer);
            while let Some(child) = cur {
                texts.push(dom_cx.data(child).unwrap().to_str().into_owned());
                cur = dom_cx.next_sibling(child);
            }
            assert_eq!(texts, ["A", "BXD", "E"]);
            let records = dom_cx.take_records(obs);
            assert_eq!(
                records.len(),
                2,
                "both boundary merges should queue characterData records via replace_data"
            );
        });
    }
}
