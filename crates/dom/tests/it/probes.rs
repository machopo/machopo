//! The trees' changes noted for DevTools' `DOM` agent: while the host
//! wants them, each insertion (with the sibling before), removal,
//! attribute set or removed, text changed, inline style set and shadow
//! root attached, in order, until taken; nothing while it doesn't, and
//! those noted dropped once it stops.

use std::sync::Arc;

use dom::{
    Cx, Dom, DomChange, NodeRef, QualName, ShadowRootInit, ShadowRootMode, SlotAssignmentMode,
};

/// A document with a `<body>`: the `<body>`.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    body
}

#[test]
fn changes_are_noted_in_order_while_wanted() {
    let mut dom = Dom::new();
    let body = dom.mutate(|cx| cx.root(page(cx)));
    // Not wanted: nothing.
    dom.mutate(|cx| {
        let body = body.get(cx.gc);
        let p = cx.create_element(cx.document_of(body), QualName::html("p"));
        cx.append_child(body, p).unwrap();
    });
    assert!(dom.take_dom_changes().is_empty());

    dom.set_dom_changes_wanted(true);
    let (expected, root) = dom.mutate(|cx| {
        let body = body.get(cx.gc);
        let document = cx.document_of(body);
        let first = cx.first_child(body).unwrap();
        let div = cx.create_element(document, QualName::html("div"));
        cx.append_child(body, div).unwrap();
        cx.set_attribute(div, "title", "hi");
        let title = cx.attribute_name_at(div, 0).unwrap();
        cx.remove_attribute(div, "title");
        let text = cx.create_text(document, "a");
        cx.append_child(div, text).unwrap();
        cx.set_data(text, "b");
        cx.set_inline_style(div, Arc::new(css::CssPropertyValueSet::parse("color: red")));
        let root = cx.attach_shadow(
            div,
            ShadowRootInit {
                mode: ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        cx.remove(first);
        let id = |node| cx.node_id(node);
        (
            vec![
                DomChange::Inserted {
                    parent: id(body),
                    node: id(div),
                    previous: Some(id(first)),
                },
                DomChange::Attribute {
                    element: id(div),
                    name: title,
                },
                DomChange::Attribute {
                    element: id(div),
                    name: title,
                },
                DomChange::Inserted {
                    parent: id(div),
                    node: id(text),
                    previous: None,
                },
                DomChange::CharacterData { node: id(text) },
                DomChange::InlineStyle { element: id(div) },
                DomChange::ShadowAttached {
                    host: id(div),
                    root: id(root),
                },
                DomChange::Removed {
                    parent: id(body),
                    node: id(first),
                },
            ],
            cx.root(root),
        )
    });
    assert_eq!(dom.take_dom_changes(), expected);
    // Taken: none left.
    assert!(dom.take_dom_changes().is_empty());
    drop(root);

    // Noted, then not wanted: dropped.
    dom.mutate(|cx| {
        let body = body.get(cx.gc);
        cx.set_attribute(body, "class", "x");
    });
    dom.set_dom_changes_wanted(false);
    assert!(dom.take_dom_changes().is_empty());
}

#[test]
fn changes_console_notes_and_session_history_isolate_by_document_and_page() {
    let mut dom = Dom::new();
    dom.set_dom_changes_wanted(true);
    let (doc_a, doc_b, body_a, body_b) = dom.mutate(|cx| {
        let body_a = page(cx);
        let body_b = page(cx);
        let doc_a = cx.document_of(body_a);
        let doc_b = cx.document_of(body_b);
        // Pages 1 and 2.
        cx.set_frame_document(
            cx.create_frame(Some(cx.create_page(None, false, false))),
            doc_a,
        );
        cx.set_frame_document(
            cx.create_frame(Some(cx.create_page(None, false, false))),
            doc_b,
        );
        (
            cx.node_id(doc_a),
            cx.node_id(doc_b),
            cx.root(body_a),
            cx.root(body_b),
        )
    });
    let _ = dom.take_dom_changes();

    dom.mutate(|cx| {
        let a = body_a.get(cx.gc);
        let b = body_b.get(cx.gc);
        cx.set_attribute(a, "data-side", "a");
        cx.set_attribute(b, "data-side", "b");
        cx.warn_console(Some(doc_a), "note-a".to_owned());
        cx.warn_console(Some(doc_b), "note-b".to_owned());
        let (first, second) = (cx.page(1).unwrap(), cx.page(2).unwrap());
        cx.set_page_session_history(
            first,
            dom::SessionHistory {
                index: 2,
                length: 5,
            },
        );
        cx.set_page_session_history(
            second,
            dom::SessionHistory {
                index: 0,
                length: 1,
            },
        );
        cx.push_page_session_history_entry(second);
    });

    let changes_a = dom.take_dom_changes_for(|doc| doc == doc_a);
    assert_eq!(changes_a.len(), 1);
    let changes_b = dom.take_dom_changes_for(|doc| doc == doc_b);
    assert_eq!(changes_b.len(), 1);
    assert!(dom.take_dom_changes().is_empty());

    let notes_a = dom.take_console_notes_for(|doc| doc == Some(doc_a));
    assert_eq!(notes_a.len(), 1);
    assert_eq!(notes_a[0].text, "note-a");
    let notes_b = dom.take_console_notes_for(|doc| doc == Some(doc_b));
    assert_eq!(notes_b.len(), 1);
    assert_eq!(notes_b[0].text, "note-b");
    assert!(dom.take_console_notes().is_empty());

    dom.read(|cx| {
        let (a, b) = (body_a.get(cx.gc), body_b.get(cx.gc));
        assert_eq!(
            cx.document_session_history(cx.document_of(a)),
            dom::SessionHistory {
                index: 2,
                length: 5
            }
        );
        assert_eq!(
            cx.document_session_history(cx.document_of(b)),
            dom::SessionHistory {
                index: 1,
                length: 2
            }
        );
        // A closed page is no longer found by its number; a document of
        // it that is still held keeps it.
        cx.close_page(1);
        assert!(cx.page(1).is_none() && cx.page(2).is_some());
        assert_eq!(
            cx.pages()
                .iter()
                .map(|&p| cx.page_id(p))
                .collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(
            cx.document_session_history(cx.document_of(a)).length,
            5,
            "its document has it still"
        );
        // A document of no page reads a new page's.
        if let Some(frame) = cx.frame_of_document(cx.document_of(a)) {
            cx.detach_frame(frame);
        }
        assert_eq!(
            cx.document_session_history(cx.document_of(a)),
            dom::SessionHistory::default()
        );
    });
    drop(body_a);
    drop(body_b);
}
