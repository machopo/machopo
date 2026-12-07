//! A fragment a parser just made by `Cx::append_new` (the pointers only,
//! none of an insertion's steps): its tree is linked as an inserted one's,
//! and once its children are moved into a tree (`replace_all_new`,
//! `replace_with_new`, `pre_insert_new`) or it is finished
//! (`finish_new_fragment`), everything an insertion works out is as it is
//! for nodes that were inserted one by one.

use computed_style::Direction;
use dom::{Cx, Dom, MutationObserver, NewFragment, NodeKind, NodeRef, ObserveOptions, QualName};
use elise::Gc;

use crate::{children, children_backwards};

/// How a new fragment's nodes are put in it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    Inserted,
    Appended,
}

fn element<'gc>(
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

/// A document with `<body><form><fieldset disabled dir=rtl>`, the
/// fieldset holding a checked radio button of the group `g` and a `<b>`:
/// the document, the form, the fieldset (where fragments go), the radio
/// button and the `<b>`.
struct Page<'gc> {
    document: NodeRef<'gc>,
    form: NodeRef<'gc>,
    target: NodeRef<'gc>,
    radio: NodeRef<'gc>,
    old: NodeRef<'gc>,
}

fn page<'gc>(cx: &Cx<'_, 'gc>) -> Page<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    let html = element(cx, document, "html", &[]);
    cx.append_child(document, html).unwrap();
    let body = element(cx, document, "body", &[]);
    cx.append_child(html, body).unwrap();
    let form = element(cx, document, "form", &[]);
    cx.append_child(body, form).unwrap();
    let target = element(
        cx,
        document,
        "fieldset",
        &[("disabled", ""), ("dir", "rtl")],
    );
    cx.append_child(form, target).unwrap();
    let radio = element(
        cx,
        document,
        "input",
        &[("type", "radio"), ("name", "g"), ("checked", "")],
    );
    cx.append_child(target, radio).unwrap();
    let old = element(cx, document, "b", &[]);
    cx.append_child(target, old).unwrap();
    Page {
        document,
        form,
        target,
        radio,
        old,
    }
}

/// A new fragment of `document`, as the markup
/// `<li id=a><div><input type=radio name=g checked><label>x</label>
/// <button></button></div><input id=i>t</li><p dir=ltr><span>y</span></p>`
/// parses, each node put in its parent once its own children are in it.
fn fragment<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, how: How) -> NewFragment<'gc> {
    let put = |parent: NodeRef<'gc>, node: NodeRef<'gc>| match how {
        How::Inserted => cx.insert(parent, node, None),
        How::Appended => cx.append_new(parent, node),
    };
    let fragment = cx.create_document_fragment(document);
    let li = element(cx, document, "li", &[("id", "a")]);
    let div = element(cx, document, "div", &[]);
    put(
        div,
        element(
            cx,
            document,
            "input",
            &[("type", "radio"), ("name", "g"), ("checked", "")],
        ),
    );
    let label = element(cx, document, "label", &[]);
    put(label, cx.create_text(document, "x"));
    put(div, label);
    put(div, element(cx, document, "button", &[]));
    put(li, div);
    put(li, element(cx, document, "input", &[("id", "i")]));
    put(li, cx.create_text(document, "t"));
    put(fragment, li);
    let p = element(cx, document, "p", &[("dir", "ltr")]);
    let span = element(cx, document, "span", &[]);
    put(span, cx.create_text(document, "y"));
    put(p, span);
    put(fragment, p);
    match how {
        How::Inserted => NewFragment::inserted(fragment),
        How::Appended => NewFragment::appended(fragment),
    }
}

/// What an insertion works out for each element under `root`, in tree
/// order: whether it is connected, has a form owner, is `rtl`, is a
/// disabled control, is checked.
fn state<'gc>(cx: &Cx<'_, 'gc>, root: NodeRef<'gc>) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element {
            out.push(format!(
                "{} connected={} owner={} rtl={} disabled={} checked={}",
                cx.node_name(node),
                cx.is_connected(node),
                cx.form_owner(node).is_some(),
                cx.directionality(node) == Direction::Rtl,
                cx.is_disabled_form_control(node),
                cx.checkedness(node),
            ));
        }
        let mut kids = Vec::new();
        let mut child = cx.first_child(node);
        while let Some(at) = child {
            kids.push(at);
            child = cx.next_sibling(at);
        }
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// Every node's children, forwards and backwards, under `root`.
fn links<'gc>(cx: &Cx<'_, 'gc>, root: NodeRef<'gc>) -> Vec<(Vec<String>, Vec<String>)> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        out.push((children(cx, node), children_backwards(cx, node)));
        let mut child = cx.first_child(node);
        while let Some(at) = child {
            assert!(
                cx.parent(at).is_some_and(|parent| Gc::ptr_eq(parent, node)),
                "a child's parent"
            );
            stack.push(at);
            child = cx.next_sibling(at);
        }
    }
    out
}

/// The pointers `append_new` writes are the ones `insert` does: each
/// node's children forwards and backwards, each child's parent, and the
/// subtree's bloom at the top.
#[test]
fn appended_nodes_are_linked_as_inserted_ones() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let inserted = fragment(cx, document, How::Inserted).node();
        let appended = fragment(cx, document, How::Appended).node();
        let expected = links(cx, inserted);
        assert_eq!(links(cx, appended), expected);
        assert_eq!(expected[0].0, ["LI", "P"]);
        assert_eq!(expected[0].0, expected[0].1);
        assert_ne!(cx.subtree_bloom(appended), 0);
        assert_eq!(cx.subtree_bloom(appended), cx.subtree_bloom(inserted));
    });
}

/// `innerHTML`'s move: what the target's insertion works out for the
/// nodes appended is what it does for nodes inserted (connected, the form
/// owner, the fieldset's disabledness, the inherited `rtl` down to where
/// a `dir` stops it, the radio group's one checked button, the ids), and
/// the fragment is left empty, its children in order in the target.
#[test]
fn replacing_all_with_appended_nodes_registers_them() {
    let run = |how| {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let page = page(cx);
            let new = fragment(cx, page.document, how);
            cx.replace_all_new(page.target, new);
            assert_eq!(children(cx, new.node()), [] as [&str; 0]);
            assert_eq!(children(cx, page.target), ["LI", "P"]);
            assert_eq!(children_backwards(cx, page.target), ["LI", "P"]);
            assert!(cx.parent(page.old).is_none());
            let found = |id| {
                cx.element_by_id(page.document, id)
                    .map(|at| cx.node_name(at).to_string())
            };
            assert_eq!(found("a").as_deref(), Some("LI"), "{how:?}");
            assert_eq!(found("i").as_deref(), Some("INPUT"), "{how:?}");
            let input = cx.element_by_id(page.document, "i").unwrap();
            assert!(
                cx.form_owner(input)
                    .is_some_and(|owner| Gc::ptr_eq(owner, page.form)),
                "{how:?}"
            );
            state(cx, page.target)
        })
    };
    let appended = run(How::Appended);
    assert_eq!(
        appended,
        [
            "FIELDSET connected=true owner=true rtl=true disabled=true checked=false",
            "LI connected=true owner=false rtl=true disabled=false checked=false",
            "DIV connected=true owner=false rtl=true disabled=false checked=false",
            "INPUT connected=true owner=true rtl=true disabled=true checked=true",
            "LABEL connected=true owner=false rtl=true disabled=false checked=false",
            "BUTTON connected=true owner=true rtl=true disabled=true checked=false",
            "INPUT connected=true owner=true rtl=true disabled=true checked=false",
            "P connected=true owner=false rtl=false disabled=false checked=false",
            "SPAN connected=true owner=false rtl=false disabled=false checked=false",
        ]
    );
    assert_eq!(appended, run(How::Inserted));
}

/// A checked radio button that comes into a group unchecks the one that
/// was checked there, appended or inserted.
#[test]
fn an_appended_checked_radio_button_unchecks_its_group() {
    for how in [How::Appended, How::Inserted] {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let page = page(cx);
            assert!(cx.checkedness(page.radio));
            let new = fragment(cx, page.document, how);
            cx.pre_insert_new(page.target, new, Some(page.old)).unwrap();
            assert_eq!(
                children(cx, page.target),
                ["INPUT", "LI", "P", "B"],
                "{how:?}"
            );
            assert_eq!(
                children_backwards(cx, page.target),
                ["INPUT", "LI", "P", "B"],
                "{how:?}"
            );
            assert!(!cx.checkedness(page.radio), "{how:?}");
        });
    }
}

/// `outerHTML`'s replacement and a mutation observer's record of it: the
/// nodes appended are recorded as the nodes inserted are.
#[test]
fn replacing_a_child_with_appended_nodes_records_them() {
    let run = |how| {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let page = page(cx);
            let observer: Gc<'_, MutationObserver> = cx.create_mutation_observer();
            let options = ObserveOptions {
                child_list: true,
                ..ObserveOptions::default()
            };
            cx.observe(observer, page.target, options, None);
            cx.replace_with_new(page.old, fragment(cx, page.document, how));
            let records = cx.take_records(observer);
            assert_eq!(records.len(), 1, "{how:?}");
            let added = cx.record_added(records[0]);
            let names: Vec<String> = (0..cx.node_list_length(added))
                .filter_map(|index| cx.node_list_item(added, index))
                .map(|node| cx.node_name(node).to_string())
                .collect();
            (names, children(cx, page.target), state(cx, page.target))
        })
    };
    let appended = run(How::Appended);
    assert_eq!(appended.0, ["LI", "P"]);
    assert_eq!(appended.1, ["INPUT", "LI", "P"]);
    assert_eq!(appended, run(How::Inserted));
}

/// A fragment kept (handed to script) is finished: the steps of its
/// children's insertion run then, so a control appended under a form of
/// the fragment has it as its owner, as one inserted does.
#[test]
fn finishing_runs_the_insertion_steps_of_appended_nodes() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let build = |how: How| {
            let fragment = cx.create_document_fragment(document);
            let form = element(cx, document, "form", &[("dir", "rtl")]);
            let div = element(cx, document, "div", &[]);
            let input = element(cx, document, "input", &[]);
            match how {
                How::Inserted => {
                    cx.insert(div, input, None);
                    cx.insert(form, div, None);
                    cx.insert(fragment, form, None);
                    (NewFragment::inserted(fragment), form, input)
                }
                How::Appended => {
                    cx.append_new(div, input);
                    cx.append_new(form, div);
                    cx.append_new(fragment, form);
                    (NewFragment::appended(fragment), form, input)
                }
            }
        };
        for how in [How::Appended, How::Inserted] {
            let (new, form, input) = build(how);
            let fragment = cx.finish_new_fragment(new);
            assert!(Gc::ptr_eq(fragment, new.node()));
            assert!(
                cx.form_owner(input)
                    .is_some_and(|owner| Gc::ptr_eq(owner, form)),
                "{how:?}"
            );
            // What each element has of its parent's was worked out as
            // it was appended.
            assert_eq!(cx.directionality(input), Direction::Rtl, "{how:?}");
            // An ordinary fragment from here on.
            let other = element(cx, document, "section", &[]);
            cx.append_child(other, fragment).unwrap();
            assert_eq!(children(cx, other), ["FORM"], "{how:?}");
            assert!(cx.first_child(fragment).is_none(), "{how:?}");
        }
    });
}

/// A fragment that isn't new (script's own, or one finished) has its
/// children removed as any node is: a live range in it and its
/// `childNodes` follow.
#[test]
fn an_ordinary_fragments_children_are_removed_from_it() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        for finished in [false, true] {
            let fragment = if finished {
                cx.finish_new_fragment(fragment(cx, document, How::Appended))
            } else {
                let fragment = cx.create_document_fragment(document);
                cx.append_child(fragment, element(cx, document, "li", &[]))
                    .unwrap();
                cx.append_child(fragment, element(cx, document, "p", &[]))
                    .unwrap();
                fragment
            };
            let list = cx.child_nodes(fragment);
            assert_eq!(cx.node_list_length(list), 2);
            let range = cx.create_range((fragment, 2), (fragment, 2));
            let target = element(cx, document, "div", &[]);
            cx.append_child(target, fragment).unwrap();
            assert_eq!(children(cx, target), ["LI", "P"]);
            assert_eq!(cx.node_list_length(list), 0, "finished: {finished}");
            let (node, offset) = cx.range_start(range);
            assert!(Gc::ptr_eq(node, fragment));
            assert_eq!(offset, 0, "finished: {finished}");
        }
    });
}

/// A new fragment is checked as any node is before it is inserted: not
/// before a node that isn't the parent's child, not in a text.
#[test]
fn a_new_fragments_insertion_is_checked() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = page(cx);
        let stranger = element(cx, page.document, "s", &[]);
        let new = fragment(cx, page.document, How::Appended);
        assert!(cx.pre_insert_new(page.target, new, Some(stranger)).is_err());
        let text = cx.create_text(page.document, "t");
        assert!(cx.pre_insert_new(text, new, None).is_err());
        // Nothing moved.
        assert_eq!(children(cx, new.node()), ["LI", "P"]);
        assert_eq!(children(cx, page.target), ["INPUT", "B"]);
        assert!(cx.first_child(text).is_none());
    });
}

/// Appended nodes moved into another document's tree are adopted, as the
/// fragment's children are when it is inserted.
#[test]
fn appended_nodes_are_adopted_into_the_targets_document() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let other = cx.create_document(true);
        let target = element(cx, other, "div", &[]);
        let new = fragment(cx, document, How::Appended);
        cx.replace_all_new(target, new);
        let mut stack = vec![target];
        let mut seen = 0;
        while let Some(node) = stack.pop() {
            assert!(Gc::ptr_eq(cx.document_of(node), other));
            seen += 1;
            let mut child = cx.first_child(node);
            while let Some(at) = child {
                stack.push(at);
                child = cx.next_sibling(at);
            }
        }
        assert_eq!(seen, 12);
    });
}
