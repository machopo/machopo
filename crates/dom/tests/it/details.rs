//! `<details>`: its UA shadow tree (a slot for its main summary, with one of
//! its own for a `<details>` without, a slot for the rest); which child is in
//! which, as summaries come and go and whatever their `slot` says; whose
//! summary an element is; one open at a time of a name in a tree, whichever
//! way another one opens, comes or is renamed.

use dom::{Cx, Dom, NodeRef, QualName, ShadowRootInit, ShadowRootMode, SlotAssignmentMode};
use elise::Gc;

/// The `<body>` of a document with a window.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    let html = add(cx, document, document, "html", &[]);
    add(cx, document, html, "body", &[])
}

/// A new element with `attributes`, last in `parent`.
fn add<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    parent: NodeRef<'gc>,
    name: &str,
    attributes: &[(&str, &str)],
) -> NodeRef<'gc> {
    let element = made(cx, document, name, attributes);
    cx.append_child(parent, element).unwrap();
    element
}

fn made<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    name: &str,
    attributes: &[(&str, &str)],
) -> NodeRef<'gc> {
    let element = cx.create_element(document, QualName::html(name));
    for (name, value) in attributes {
        cx.set_attribute(element, name, value);
    }
    element
}

fn same<'gc>(a: Option<NodeRef<'gc>>, b: NodeRef<'gc>) -> bool {
    a.is_some_and(|a| Gc::ptr_eq(a, b))
}

/// The slot of `details`' summary and that of the rest.
fn slots<'gc>(cx: &Cx<'_, 'gc>, details: NodeRef<'gc>) -> (NodeRef<'gc>, NodeRef<'gc>) {
    let root = cx.user_agent_shadow_root(details).expect("its tree");
    let summary = cx.first_child(root).expect("the summary's slot");
    let content = cx.next_sibling(summary).expect("the content's slot");
    assert!(cx.next_sibling(content).is_none());
    (summary, content)
}

/// The `id`s of the elements assigned to `slot`.
fn assigned<'gc>(cx: &Cx<'_, 'gc>, slot: NodeRef<'gc>) -> String {
    cx.assigned_nodes(slot)
        .into_iter()
        .map(|node| {
            cx.get_attribute(node, "id")
                .map_or("#text".to_owned(), |id| id.to_str().into_owned())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn its_tree_has_a_slot_for_the_summary_and_one_for_the_rest() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let details = made(cx, document, "details", &[]);
        cx.append_child(details, cx.create_text(document, "before"))
            .unwrap();
        // `slot`s of the page's, which name the tree's: ignored.
        let first = add(cx, document, details, "summary", &[("id", "s1")]);
        add(
            cx,
            document,
            details,
            "div",
            &[("id", "d"), ("slot", "summary")],
        );
        add(cx, document, details, "summary", &[("id", "s2")]);
        // Built once it is connected, before the next style update.
        cx.create_scheduled_shadow_trees();
        assert!(cx.user_agent_shadow_root(details).is_none());
        cx.append_child(body, details).unwrap();
        cx.create_scheduled_shadow_trees();
        let (summary, content) = slots(cx, details);
        assert!(same(cx.details_content(details), content));
        assert_eq!(
            cx.shadow_pseudo_id(content).unwrap().to_str(),
            "details-content"
        );
        assert_eq!(assigned(cx, summary), "s1");
        assert_eq!(assigned(cx, content), "#text d s2");
        // Its own summary, shown by the slot while it has no other.
        let own = cx.first_child(summary).expect("its own summary");
        let text = cx.first_child(own).and_then(|text| cx.data(text)).unwrap();
        assert_eq!(text.to_str(), "Details");

        // A summary before it takes its place, one after it doesn't; gone,
        // the next is the main one.
        let zero = made(cx, document, "summary", &[("id", "s0")]);
        cx.insert(details, zero, cx.first_child(details));
        assert_eq!(assigned(cx, summary), "s0");
        assert_eq!(assigned(cx, content), "#text s1 d s2");
        cx.remove(zero);
        assert_eq!(assigned(cx, summary), "s1");
        cx.set_attribute(first, "slot", "other");
        assert_eq!(assigned(cx, summary), "s1");
        cx.remove(first);
        assert_eq!(assigned(cx, summary), "s2");
        assert_eq!(assigned(cx, content), "#text d");

        // Only a child of its own.
        let within = cx.first_child(body).expect("the details");
        assert!(Gc::ptr_eq(within, details));
        // Another element has none.
        let div = add(cx, document, body, "div", &[]);
        assert!(cx.details_content(div).is_none());
    });
}

/// What its own summary says is in the language the user reads.
#[test]
fn its_own_summary_is_in_the_users_language() {
    for (language, text) in [
        ("en-GB", "Details"),
        ("zh-TW", "詳細資料"),
        ("zh-CN", "详情"),
        ("ja-JP", "詳細"),
        ("ko", "세부정보"),
        // Nothing is translated to it yet.
        ("de", "Details"),
    ] {
        let mut dom = Dom::new();
        crate::user_reads(&mut dom, language);
        dom.mutate(|cx| {
            let body = page(cx);
            let document = cx.document_of(body);
            let details = add(cx, document, body, "details", &[]);
            cx.create_scheduled_shadow_trees();
            let (summary, _) = slots(cx, details);
            let own = cx.first_child(summary).expect("its own summary");
            let shown = cx.first_child(own).and_then(|text| cx.data(text)).unwrap();
            assert_eq!(shown.to_str(), text, "{language}");
        });
    }
}

/// What a slot's assignment changing marks: the child that moved is styled
/// again (the UA's rules for a main summary are for the main one alone), and
/// the slot it left as the one it came to have their boxes built again.
#[test]
fn a_summary_that_moves_is_styled_again() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let details = add(cx, document, body, "details", &[]);
        let first = add(cx, document, details, "summary", &[]);
        cx.create_scheduled_shadow_trees();
        let (summary, content) = slots(cx, details);
        cx.recalc_slot_assignments();
        for node in [first, summary, content] {
            cx.clear_style_flags(node);
            cx.clear_layout_tree_flags(node);
        }
        let new = made(cx, document, "summary", &[]);
        cx.insert(details, new, Some(first));
        cx.recalc_slot_assignments();
        assert!(
            cx.style_flags(first)
                .contains(dom::StyleFlags::NEEDS_STYLE_RECALC)
        );
        for slot in [summary, content] {
            assert!(!cx.layout_tree_flags(slot).is_clean());
        }
        // Its `slot` moves nothing.
        for slot in [summary, content] {
            cx.clear_layout_tree_flags(slot);
        }
        cx.set_attribute(first, "slot", "summary");
        cx.recalc_slot_assignments();
        for slot in [summary, content] {
            assert!(cx.layout_tree_flags(slot).is_clean());
        }
    });
}

#[test]
fn whose_summary_an_element_is() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let details = add(cx, document, body, "details", &[]);
        cx.create_scheduled_shadow_trees();
        let (summary, _) = slots(cx, details);
        let own = cx.first_child(summary).expect("its own summary");
        assert!(same(cx.details_of_summary(own), details));
        let first = add(cx, document, details, "summary", &[]);
        let second = add(cx, document, details, "summary", &[]);
        assert!(same(cx.main_summary(details), first));
        assert!(same(cx.details_of_summary(first), details));
        assert!(cx.details_of_summary(second).is_none());
        // Not while the page's is there.
        assert!(cx.details_of_summary(own).is_none());
        // Not in anything else, not a child's child, nor another element.
        let alone = add(cx, document, body, "summary", &[]);
        let div = add(cx, document, details, "div", &[]);
        let below = add(cx, document, div, "summary", &[]);
        for node in [alone, below, div, details] {
            assert!(cx.details_of_summary(node).is_none());
        }
        // In a shadow tree of the page's, it is no summary of the host's.
        let root = shadow(cx, add(cx, document, body, "div", &[]));
        let inside = add(cx, document, root, "summary", &[]);
        assert!(cx.details_of_summary(inside).is_none());
    });
}

fn shadow<'gc>(cx: &Cx<'_, 'gc>, host: NodeRef<'gc>) -> NodeRef<'gc> {
    cx.attach_shadow(
        host,
        ShadowRootInit {
            mode: ShadowRootMode::Open,
            delegates_focus: false,
            slot_assignment: SlotAssignmentMode::Named,
            clonable: false,
            serializable: false,
        },
    )
}

/// Which of `details` are open, `1` or `0` each.
fn open<'gc>(cx: &Cx<'_, 'gc>, details: &[NodeRef<'gc>]) -> String {
    details
        .iter()
        .map(|&details| {
            if cx.is_open_details(details) {
                '1'
            } else {
                '0'
            }
        })
        .collect()
}

#[test]
fn one_opened_closes_the_others_of_its_name() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let named = |parent, name| add(cx, document, parent, "details", &[("name", name)]);
        let div = add(cx, document, body, "div", &[]);
        let below = add(cx, document, div, "p", &[]);
        let all = [
            named(body, "a"),
            named(below, "a"),
            named(body, "b"),
            named(body, "A"),
            named(body, ""),
            named(body, ""),
            named(shadow(cx, div), "a"),
        ];
        for &details in &all[1..] {
            cx.toggle_details(details);
        }
        // By its exact name; none is a group; a shadow tree's are its own.
        assert_eq!(open(cx, &all), "0111111");
        cx.toggle_details(all[0]);
        assert_eq!(open(cx, &all), "1011111");
        // Again, though it is open: nothing (HTML's old and new are not null).
        cx.set_attribute(all[0], "open", "x");
        assert_eq!(open(cx, &all), "1011111");
        cx.toggle_details(all[0]);
        assert_eq!(open(cx, &all), "0011111");
        // An element of another name with both isn't one of them.
        let dialog = add(cx, document, body, "dialog", &[("name", "a"), ("open", "")]);
        cx.toggle_details(all[0]);
        assert!(cx.get_attribute(dialog, "open").is_some());

        // Renamed into a group with an open one, it closes itself; into one
        // with closed ones only, or while closed, nothing.
        cx.set_attribute(all[2], "name", "a");
        assert_eq!(open(cx, &all), "1001111");
        cx.set_attribute(all[2], "name", "b");
        cx.set_attribute(all[3], "name", "b");
        assert_eq!(open(cx, &all), "1001111");
        cx.set_attribute(all[1], "name", "b");
        assert_eq!(open(cx, &all), "1001111");
        // The same name again: it isn't renamed.
        cx.set_attribute(all[3], "name", "b");
        assert_eq!(open(cx, &all), "1001111");
    });
}

#[test]
fn an_open_one_put_in_closes_if_its_name_has_one() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        // In a document, and in a tree of no document.
        for parent in [body, made(cx, document, "div", &[])] {
            let there = add(
                cx,
                document,
                parent,
                "details",
                &[("open", ""), ("name", "a")],
            );
            assert!(cx.is_open_details(there));
            let holder = made(cx, document, "div", &[]);
            let host = add(cx, document, holder, "div", &[]);
            let own = add(
                cx,
                document,
                shadow(cx, host),
                "details",
                &[("name", "a"), ("open", "")],
            );
            let [one, other, free] =
                [("a", "one"), ("b", "other"), ("", "free")].map(|(name, id)| {
                    add(
                        cx,
                        document,
                        holder,
                        "details",
                        &[("name", name), ("open", ""), ("id", id)],
                    )
                });
            assert_eq!(open(cx, &[there, own, one, other, free]), "11111");
            cx.append_child(parent, holder).unwrap();
            assert_eq!(open(cx, &[there, own, one, other, free]), "11011");
        }
        // A fragment is a tree too.
        let fragment = cx.create_document_fragment(document);
        let pair = [(); 2].map(|()| {
            let below = add(cx, document, fragment, "p", &[]);
            add(
                cx,
                document,
                below,
                "details",
                &[("name", "z"), ("open", "")],
            )
        });
        assert_eq!(open(cx, &pair), "10");
    });
}
