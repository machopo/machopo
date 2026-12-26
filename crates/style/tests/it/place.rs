//! What is below an element whose place among its siblings changes
//! (`li:first-child a`, `.a + .b .c`): styled again as the rules say
//! (`invalidation`'s sets by place), and only that. Each change's styles
//! are what styling everything again with a new engine gives
//! (`Page::change`).

use dom::{Cx, NodeRef, QualName};

use crate::has::Random;
use crate::{Page, attach_shadow, find, restyled};

/// Three items, each with a link and another two levels down.
const LIST: &str = "<ul id=list>\
     <li id=a class=item><p id=ap><a id=al class=link></a><i id=ai></i></p></li>\
     <li id=b class=item><p id=bp><a id=bl class=link></a><i id=bi></i></p></li>\
     <li id=c class=item><p id=cp><a id=cl class=link></a><i id=ci></i></p></li></ul>";

fn page(css: &str) -> Page {
    Page::new(&format!("<!DOCTYPE html><style>{css}</style>{LIST}"))
}

/// What comes or goes in the list.
#[derive(Debug, Clone, Copy)]
enum Change {
    InsertFirst,
    InsertSecond,
    Append,
    /// Another tag, which `:nth-of-type()` doesn't count.
    AppendOther,
    RemoveFirst,
    RemoveSecond,
    RemoveLast,
}
use Change::*;

const CHANGES: [Change; 7] = [
    InsertFirst,
    InsertSecond,
    Append,
    AppendOther,
    RemoveFirst,
    RemoveSecond,
    RemoveLast,
];

fn make<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, change: Change) {
    let at = |id| find(cx, document, id).unwrap();
    let new = |tag| {
        let new = cx.create_element(document, QualName::html(tag));
        cx.set_attribute(new, "id", "new");
        cx.set_attribute(new, "class", "item");
        new
    };
    match change {
        InsertFirst => cx.insert(at("list"), new("li"), Some(at("a"))),
        InsertSecond => cx.insert(at("list"), new("li"), Some(at("b"))),
        Append => cx.insert(at("list"), new("li"), None),
        AppendOther => cx.insert(at("list"), new("div"), None),
        RemoveFirst => cx.remove(at("a")),
        RemoveSecond => cx.remove(at("b")),
        RemoveLast => cx.remove(at("c")),
    }
}

/// Each way to ask an ancestor its place, each way it changes: `check`ed,
/// and that some change styled a link again (that the rule is one that
/// matches here).
#[test]
fn what_is_below_an_element_that_moved_is_styled_again() {
    for selector in [
        "li:first-child a",
        "li:last-child a",
        "li:only-child a",
        "li:nth-child(2) a",
        "li:nth-child(odd) a",
        "li:nth-last-child(2) a",
        "li:first-of-type a",
        "li:last-of-type a",
        "li:nth-of-type(2) a",
        "li:nth-last-of-type(2) a",
        "li:nth-child(1 of li) a",
        "li:nth-child(2 of .item) a",
        "li:nth-last-child(1 of .item) a",
        ":first-child > p > a",
        "li:first-child > p > a",
        "li:first-child > * > *",
        "li:first-child p a",
        "ul :first-child > p a",
        "li:not(:first-child) a",
        "li:is(:first-child, .no) a",
        ":where(li:last-child) a",
        ":is(li:first-child p) a",
        "a:is(li:first-child *)",
        "a:not(li:first-child *)",
        "a:nth-child(1 of li:first-child *)",
        ":is(:is(li:first-child) > p) a",
        "li + li a",
        "li ~ li a",
        "li + li + li a",
        "li:first-child + li a",
        "li:first-child ~ li a",
        "li:nth-child(2) + li a",
        ":is(li + li) a",
        "li:not(li ~ li) a",
        "a:is(li + li *)",
        "li:first-child a::before",
        "li:nth-child(1 of :first-child) a",
        "li:nth-child(1 of li + li) a",
        "li:first-child .link",
        "li:first-child #bl",
        "li:first-child [class=link]",
        ".item:first-child a",
        "[class=item]:first-child a",
        "#b:first-child a",
        "@scope (li:first-child) { a { width: 1px } }",
        "@scope (li + li) { a { width: 1px } }",
        "@scope (ul) to (li:first-child) { a { width: 1px } }",
        "@scope (li:first-child p) { a { width: 1px } }",
        "@scope (li:nth-child(1 of .item)) { :scope a { width: 1px } }",
        "li:first-child { a { width: 1px } }",
    ] {
        let css = if selector.contains('{') {
            selector.to_owned()
        } else {
            format!("{selector} {{ content: 'c'; width: 1px }}")
        };
        let mut below = false;
        for change in CHANGES {
            println!("{css}: {change:?}");
            let mut page = page(&css);
            let restyled = page.change(|cx, document| make(cx, document, change));
            below |= restyled.iter().any(|id| id.ends_with('l'));
        }
        assert!(below, "{css}: nothing below, whatever changed");
    }
}

/// Not what no rule asks for: neither the rest of an element that moved,
/// nor what is below one the rule isn't of.
#[test]
fn nothing_else_below_an_element_that_moved_is_styled_again() {
    for (css, change, expected) in [
        ("li:first-child a", InsertFirst, &["a", "al", "new"][..]),
        ("li:first-child a", RemoveFirst, &["b", "bl"]),
        ("li:last-child .link", Append, &["c", "cl", "new"]),
        ("li + li a", InsertFirst, &["a", "al", "new"]),
        ("li:first-child > *", RemoveFirst, &["b", "bi", "bl", "bp"]),
        // Another element's place.
        ("li:first-child, .no:first-child a", RemoveFirst, &["b"]),
        ("li:first-child, #a:first-child a", RemoveFirst, &["b"]),
        ("li:first-child, .no:first-child a + i", RemoveFirst, &["b"]),
        ("li:first-child, div:first-child a", RemoveFirst, &["b"]),
        ("li:first-child, [title]:first-child a", RemoveFirst, &["b"]),
        // Its own place, and an ancestor's that has none.
        ("li:first-child", RemoveFirst, &["b"]),
        ("ul li:first-child", RemoveFirst, &["b"]),
        ("ul:first-child li:first-child", RemoveFirst, &["b"]),
        ("li:first-child, li a", RemoveFirst, &["b"]),
        ("li:first-child, ul li a", RemoveFirst, &["b"]),
        ("li:first-child, li p:first-child a", RemoveFirst, &["b"]),
        ("li:first-child, li:is(ul li) a", RemoveFirst, &["b"]),
        (
            "@scope (li) { a { width: 1px } } li:first-child",
            RemoveFirst,
            &["b"],
        ),
        // The place is asked of an earlier sibling: it is the later one's
        // descendants the rule is for.
        (
            "i:first-child + li a, li:first-child",
            RemoveFirst,
            &["b", "bl", "c", "cl"],
        ),
    ] {
        let mut page = page(&format!("{css} {{ width: 1px }}"));
        let restyled = page.change(|cx, document| make(cx, document, change));
        assert_eq!(restyled, expected, "{css}");
    }
}

/// The siblings a changed name moves among those a position counts
/// (`:nth-child(… of S)`), or that a list says are after it: what is below
/// them too.
#[test]
fn what_is_below_the_siblings_after_a_change_is_styled_again() {
    for (selector, id, class) in [
        ("li:nth-child(1 of .x) a", "a", "x"),
        ("li:nth-child(2 of .item) a", "a", ""),
        (":is(.x, .y) ~ li a", "a", "x"),
        (":is(.x, .y) + li a", "a", "x"),
        ("li:is(.x ~ li) a", "a", "x"),
        ("a:is(.x ~ li *)", "a", "x"),
        ("li:not(.x + li) a", "a", "x"),
        ("li:nth-child(2 of :not(.x)) .link", "a", "x"),
    ] {
        let mut page = page(&format!(
            "{selector} {{ width: 1px }} li:nth-child(1 of .z) {{ width: 2px }}"
        ));
        println!("{selector}");
        let restyled = page.change(|cx, document| {
            cx.set_attribute(find(cx, document, id).unwrap(), "class", class);
        });
        assert!(
            restyled.iter().any(|id| id == "bl"),
            "{selector}: {restyled:?}"
        );
        assert!(
            !restyled.iter().any(|id| id == "bi"),
            "{selector}: {restyled:?}"
        );
    }
}

/// The earlier siblings, for a position counted from the end: the walk is
/// past them, and has them styled again whole.
#[test]
fn what_is_below_the_siblings_before_a_change_is_styled_again() {
    let mut page = page("li:nth-last-child(1 of .item) a { width: 1px }");
    let restyled = page.change_at("c", |cx, c| cx.set_attribute(c, "class", ""));
    assert!(restyled.iter().any(|id| id == "bl"), "{restyled:?}");
}

/// The same as one after them has something in it, or nothing any more.
#[test]
fn a_position_among_the_empty_is_found_again() {
    for (css, first, last) in [
        ("p:nth-last-child(1 of :empty) { width: 1px }", true, false),
        (
            "p:nth-last-child(1 of :is(b, :empty)) { width: 1px }",
            true,
            false,
        ),
        (
            "p:nth-last-child(2 of :not(:empty)) { width: 1px }",
            false,
            false,
        ),
        ("p:nth-child(2 of :empty) { width: 1px }", false, false),
        (
            "@scope (p:nth-last-child(1 of :empty)) { :scope { width: 1px } }",
            true,
            false,
        ),
    ] {
        println!("{css}");
        let mut page = Page::new(&format!(
            "<!DOCTYPE html><style>{css}</style><div><p id=a></p><p id=b></p></div>"
        ));
        page.recalc();
        page.change_at("b", |cx, b| {
            let text = cx.create_text(cx.document_of(b), "t");
            cx.append_child(b, text).unwrap();
        });
        let mut wide = |id| page.style(id).box_data.width == computed_style::Size::Px(1.0);
        assert_eq!((wide("a"), wide("b")), (first, last));
        page.change_at("b", |cx, b| cx.remove(cx.first_child(b).unwrap()));
    }
}

/// A host that moved: what its shadow tree's rules say of below it
/// (`:host(:first-child) a`), and its own tree's of what a slot shows.
#[test]
fn what_is_below_a_host_that_moved_is_styled_again() {
    for (document, shadow) in [
        ("", ":host(:first-child) a { width: 1px }"),
        ("", ":host(:nth-child(1 of div)) a { width: 1px }"),
        ("", ":host(:first-child) ::slotted(b) { width: 1px }"),
        ("", "@scope (:host(:first-child)) { a { width: 1px } }"),
        ("", "@scope (:host(:first-child) p) { a { width: 1px } }"),
        ("div:first-child b { width: 1px }", ""),
        ("p + div b { width: 1px }", ""),
        // In the shadow tree itself.
        ("", "p:first-child a { width: 1px }"),
        ("", "u + p a { width: 1px }"),
        ("", "slot:first-child::slotted(b) { width: 1px }"),
        ("", "p:first-child slot::slotted(b) { width: 1px }"),
    ] {
        let html = format!(
            "<!DOCTYPE html><style>{document}</style><main id=main><p id=first></p>\
             <div id=host><b id=light><i id=li></i></b><b id=named slot=s></b></div></main>"
        );
        let shadow = format!(
            "<style>{shadow}</style><u id=u></u><p id=p><a id=l></a><slot id=in></slot></p>\
             <slot id=slot name=s></slot>"
        );
        println!("{html}{shadow}");
        for gone in [&["first"][..], &["u"], &["u", "p"], &["first", "u"]] {
            let mut page = Page::with_shadows(&html, &[("host", &shadow)]);
            page.change(|cx, document| {
                for id in gone {
                    cx.remove(find(cx, document, id).unwrap());
                }
            });
        }
    }
}

/// A host or slot that is empty has elements below it all the same: its
/// shadow tree's, and those it shows.
#[test]
fn what_is_below_an_empty_host_is_styled_again() {
    for shadow in [
        ":host(:empty) a { width: 1px }",
        ":host(div:not(:empty)) p > a { width: 1px }",
        "@scope (:host(:empty)) { a { width: 1px } }",
        "slot:empty::slotted(b) { width: 1px }",
    ] {
        let shadow = format!(
            "<style>{shadow}</style><p id=p><a id=l></a><i id=i></i></p>\
             <slot id=slot name=s></slot>"
        );
        println!("{shadow}");
        let mut page = Page::with_shadows(
            "<!DOCTYPE html><div id=host></div><div id=other><b id=light slot=s></b></div>",
            &[("host", &shadow)],
        );
        let restyled = page.change(|cx, document| {
            let at = |id| find(cx, document, id).unwrap();
            cx.append_child(at("host"), cx.create_text(document, "t"))
                .unwrap();
        });
        // What a scope's root is, the sets don't say of a host.
        assert!(
            shadow.contains("@scope") || !restyled.contains(&"i".to_owned()),
            "{restyled:?}"
        );
        page.change(|cx, document| {
            let at = |id| find(cx, document, id).unwrap();
            cx.append_child(at("host"), at("light")).unwrap();
        });
        for _ in 0..2 {
            page.change(|cx, document| {
                let slot = find(cx, document, "slot").unwrap();
                match cx.first_child(slot) {
                    Some(text) => cx.remove(text),
                    None => {
                        cx.append_child(slot, cx.create_text(document, "t"))
                            .unwrap();
                    }
                }
            });
        }
    }
}

/// What a slot shows of another slot's.
#[test]
fn what_an_empty_slot_shows_of_another_is_styled_again() {
    let mut page = Page::parsed("<!DOCTYPE html><div id=host><b id=light></b></div>");
    for (host, shadow) in [
        ("host", "<div id=inner><slot id=outer></slot></div>"),
        (
            "inner",
            "<style>slot:empty::slotted(b) { width: 1px }</style><slot id=slot></slot>",
        ),
    ] {
        page.with(host, |cx, host| {
            attach_shadow(cx, host, shadow);
        });
    }
    page.recalc();
    assert_eq!(
        page.style("light").box_data.width,
        computed_style::Size::Px(1.0)
    );
    page.change_at("slot", |cx, slot| {
        let text = cx.create_text(cx.document_of(slot), "t");
        cx.append_child(slot, text).unwrap();
    });
    assert_eq!(
        page.style("light").box_data.width,
        computed_style::Size::Auto
    );
}

/// A control's UA shadow tree, whose parts a rule finds from the control.
#[test]
fn a_moved_controls_parts_are_styled_again() {
    let mut page = Page::with_ua_trees(
        "<!DOCTYPE html><style>li:first-child input::placeholder { color: red }</style>\
         <ul id=list><li id=a></li><li id=b><input id=input placeholder=p></li></ul>",
    );
    let color = |page: &mut Page| {
        let Page {
            dom,
            document,
            token,
            ..
        } = page;
        dom.read(|cx| {
            let input = find(cx, document.get(cx.gc), "input").unwrap();
            let part = cx.placeholder_element(input).unwrap();
            cx.computed_style(part, token).unwrap().color.to_srgb()
        })
    };
    let red = gfx::Color::rgb(255, 0, 0);
    assert_ne!(color(&mut page), red);
    page.change_at("a", |cx, a| cx.remove(a));
    assert_eq!(color(&mut page), red);
}

/// A rule gone in the same update as what it matched by: what it matched is
/// what the elements were then.
#[test]
fn what_a_rule_gone_with_a_change_matched_is_styled_again() {
    for (css, change) in [
        (".x a", "#b"),
        (".x *", "#b"),
        (".x + *", "#b"),
        (".x + * *", "#b"),
        (".x ~ * > *", "#b"),
        ("[title] *", "#b"),
        ("#b *", "#b"),
        (":is(.x, .y) *", "#b"),
        (".x:nth-child(2) *", "#b"),
        ("*:nth-child(2 of .x, .item) *", "#a"),
        (".x + *", "remove #b"),
        (".x + * *", "remove #b"),
        (".x + * + * > *", "remove #b"),
        (".x ~ *", "remove #b"),
        ("#b:nth-child(2) *", "remove #a"),
        ("#b:first-child *", "insert"),
    ] {
        println!("{css}: {change}");
        for sheet in ["", "i { height: 1px }", ".x + p { height: 1px }"] {
            for shadow in [false, true] {
                let content = format!("<style id=sheet>{css} {{ width: 1px }}</style>{LIST}");
                let mut page = if shadow {
                    Page::with_shadows("<!DOCTYPE html><div id=host></div>", &[("host", &content)])
                } else {
                    Page::new(&format!("<!DOCTYPE html>{content}"))
                };
                let edit = |page: &mut Page, second: bool| {
                    page.with_document(|cx, document| {
                        let at = |id| find(cx, document, id).unwrap();
                        if second {
                            let text = cx.first_child(at("sheet")).unwrap();
                            cx.set_data(text, sheet);
                        }
                        match change {
                            "remove #a" => cx.remove(at("a")),
                            "remove #b" if second => cx.remove(at("b")),
                            "remove #b" => cx.set_attribute(at("b"), "class", "x"),
                            "insert" if second => {
                                let new = cx.create_element(document, QualName::html("li"));
                                cx.insert(at("list"), new, Some(at("b")));
                            }
                            "insert" => cx.remove(at("a")),
                            _ if second => {
                                cx.set_attribute(at("b"), "class", "");
                                cx.remove_attribute(at("b"), "title");
                                cx.set_attribute(at("b"), "id", "other");
                            }
                            _ => {
                                cx.set_attribute(at("b"), "class", "x");
                                cx.set_attribute(at("b"), "title", "t");
                            }
                        }
                    });
                    page.recalc();
                };
                if change != "remove #a" {
                    edit(&mut page, false);
                }
                edit(&mut page, true);
                page.check();
            }
        }
    }
}

/// The same of a shadow tree's rule, what it asked of the host gone too.
#[test]
fn what_a_rule_gone_with_its_hosts_change_matched_is_styled_again() {
    for (css, move_host) in [
        (":host(.x) *", false),
        (":host([title]) p", false),
        (":host(:first-child) *", true),
    ] {
        println!("{css}");
        let shadow = format!("<style>{css} {{ width: 1px }}</style><p id=p><b id=b></b></p>");
        let mut page = Page::with_shadows(
            "<!DOCTYPE html><div id=outer><div id=host class=x title=t></div></div>",
            &[("host", &shadow)],
        );
        page.recalc();
        page.with_document(|cx, document| {
            let host = find(cx, document, "host").unwrap();
            let root = cx.shadow_root(host).unwrap();
            cx.remove(cx.first_child(root).unwrap());
            if move_host {
                let new = cx.create_element(document, QualName::html("div"));
                cx.insert(cx.parent(host).unwrap(), new, Some(host));
            } else {
                cx.set_attribute(host, "class", "");
                cx.remove_attribute(host, "title");
            }
        });
        page.recalc();
        page.check();
    }
}

/// A name as the document has it, not as the rule or the sets do.
#[test]
fn a_name_that_moved_is_found_in_either_case() {
    for (doctype, css) in [
        ("<!DOCTYPE html>", "#Big:first-child b { width: 1px }"),
        ("<!DOCTYPE html>", ".Big:first-child b { width: 1px }"),
        ("", "#bIG:first-child b { width: 1px }"),
        ("", ".bIG:first-child b { width: 1px }"),
    ] {
        println!("{doctype}{css}");
        let mut page = Page::parsed(&format!(
            "{doctype}<style>{css}</style><ul><li id=a></li>\
             <li id=Big class=Big><b id=b></b></li></ul>",
        ));
        page.recalc();
        page.change_at("a", |cx, a| cx.remove(a));
        assert_eq!(
            page.style("b").box_data.width,
            computed_style::Size::Px(1.0)
        );
    }
}

/// Without the debug build's check, which walks down to what it checks.
#[test]
fn the_walk_goes_down_for_a_place() {
    let mut page = page("li:first-child a { width: 1px }");
    page.engine.set_verify_for_testing(false);
    let restyled = restyled(&mut page, |cx, document| make(cx, document, RemoveFirst));
    assert_eq!(restyled, ["b", "bl"]);
}

/// Rules made at random, of places most of them, and changes at random
/// (`has::any_change_styles_what_a_new_engine_does`'s).
#[test]
fn any_change_styles_what_a_new_engine_does() {
    for seed in 0..1200 {
        Random::of_places(seed).run(30);
    }
}
