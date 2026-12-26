//! `:has()` and the changes that count for it: one its arguments ask
//! nothing of styles what it would with no `:has()`; one they ask of, on an
//! element with the other names its compound asks for, styles the elements
//! whose `:has()` looked at it, and what their rules say of others. Each
//! change's outcome is what a new engine gives (`Page::change`).

use dom::{Cx, NodeRef, QualName};

use crate::{Page, attach_shadow, find, focus, open_init};

/// `#card` with `#item` in it (a span, `#text` and `#end` its children), an
/// empty `#gap` after it, `#next` and `#last`, all in `#section`; `#other`,
/// apart from them, stands for the rest of the document.
const BODY: &str = "<main><ul id=other></ul></main><section id=section><div id=card class=card><span id=item class=item><b id=text>t</b><i id=end></i></span></div>\
    <p id=gap></p><p id=next class=next></p><p id=last></p></section>";

fn page(argument: &str) -> Page {
    page_with(&format!(":is(section, div, p):has({argument})"))
}

fn page_with(selector: &str) -> Page {
    Page::new(&format!(
        "<!DOCTYPE html><style>{selector} {{ width: 10px }}</style>{BODY}"
    ))
}

fn new<'gc>(cx: &Cx<'_, 'gc>, near: NodeRef<'gc>, name: &str, class: &str) -> NodeRef<'gc> {
    let element = cx.create_element(cx.document_of(near), QualName::html(name));
    if !class.is_empty() {
        cx.set_attribute(element, "class", class);
    }
    element
}

/// Whether an element that has `page`'s `:has()` is among those styled
/// again, `restyled`.
fn anchor_in(restyled: &[String]) -> bool {
    assert!(!restyled.contains(&"other".to_owned()), "{restyled:?}");
    ["section", "card", "gap", "next", "last"]
        .iter()
        .any(|id| restyled.iter().any(|restyled| restyled == id))
}

/// Whether `change`, of the element `#id` of a page with a `:has(argument)`,
/// styled an element that has it again.
fn counts(
    argument: &str,
    id: &str,
    change: impl for<'gc> FnOnce(&Cx<'_, 'gc>, NodeRef<'gc>),
) -> bool {
    anchor_in(&page(argument).change_at(id, change))
}

fn attribute_counts(argument: &str, id: &str, name: &str, value: &str) -> bool {
    counts(argument, id, |cx, element| {
        cx.set_attribute(element, name, value)
    })
}

#[test]
fn a_change_no_argument_asks_of_styles_no_other() {
    let mut page = page(".on");
    assert_eq!(
        page.change_at("item", |cx, item| cx.set_attribute(item, "class", "b")),
        Vec::<String>::new()
    );
    assert_eq!(
        page.change_at("item", |cx, item| cx.set_attribute(
            item,
            "style",
            "height: 1px"
        )),
        ["item"]
    );
    assert_eq!(
        page.change_at("item", |cx, item| {
            let new = new(cx, item, "u", "b");
            cx.set_attribute(new, "id", "new");
            cx.append_child(item, new).unwrap();
        }),
        ["new"]
    );
    assert_eq!(
        page.change_at("new", |cx, new| cx.remove(new)),
        Vec::<String>::new()
    );
}

#[test]
fn a_name_an_argument_asks_for_counts() {
    assert!(attribute_counts(".on", "item", "class", "item on"));
    assert!(
        attribute_counts(".item", "item", "class", "on"),
        "one that went"
    );
    assert!(
        !attribute_counts(".item", "item", "class", "on item"),
        "one kept"
    );
    assert!(attribute_counts("#on", "next", "id", "on"));
    assert!(attribute_counts("#next", "next", "id", "on"), "the old id");
    assert!(attribute_counts("[title]", "item", "title", "t"));
    assert!(attribute_counts("[title=T i]", "item", "title", "t"));
    assert!(
        attribute_counts("[class^=i]", "item", "class", "on"),
        "the old"
    );
    assert!(
        attribute_counts("[class^=o]", "item", "class", "on"),
        "the new"
    );
    assert!(!attribute_counts("[class^=x]", "item", "class", "on"));
    assert!(!attribute_counts("[title=t]", "item", "title", "u"));
    assert!(
        attribute_counts("[title=T]", "item", "title", "t"),
        "any case"
    );
    assert!(attribute_counts("[*|title=t]", "item", "title", "t"));
    assert!(!attribute_counts("[*|title=t]", "item", "title", "u"));
    assert!(attribute_counts("[*|title]", "item", "title", "u"));
    assert!(attribute_counts(":not([title=t])", "item", "title", "t"));
    assert!(!attribute_counts(":not([title=t])", "item", "title", "u"));
    assert!(!attribute_counts("[title=item]", "item", "lang", "en"));
    assert!(
        !attribute_counts(".on[title=item]", "item", "class", "item on"),
        "the id's"
    );
    // Not looked at in `style`: CSSOM leaves the attribute unwritten.
    assert!(counts("[style*=height]", "item", |cx, item| {
        let mut block = cx.take_inline_style(item);
        std::sync::Arc::make_mut(&mut block).set_property("height", "1px", "");
        cx.set_inline_style(item, block);
    }));
    assert!(attribute_counts(
        "[style*=x]",
        "item",
        "style",
        "height: 1px"
    ));
    assert!(!attribute_counts("[title]", "item", "lang", "en"));
    assert!(counts("[style]", "item", |cx, item| cx.set_attribute(
        item,
        "style",
        "height: 1px"
    )));
    assert!(attribute_counts(
        ".item :is(.a, [title])",
        "text",
        "title",
        "t"
    ));
    assert!(attribute_counts(
        ".item:not(.off)",
        "item",
        "class",
        "item off"
    ));
    let mut page = page("[title]");
    let mut change = |value: Option<&'static str>| {
        anchor_in(&page.change_at("item", |cx, item| match value {
            Some(value) => cx.set_attribute(item, "title", value),
            None => {
                cx.remove_attribute(item, "title");
            }
        }))
    };
    assert!(change(Some("t")));
    assert!(change(None), "the attribute itself went");
}

/// The other names of the compound: an element without them matches it
/// neither before nor after.
#[test]
fn an_element_without_the_compounds_other_names_doesnt_count() {
    assert!(!attribute_counts("b.on", "item", "class", "item on"));
    assert!(attribute_counts("span.on", "item", "class", "item on"));
    assert!(!attribute_counts("#text.on", "item", "class", "item on"));
    assert!(attribute_counts("#item.on", "item", "class", "item on"));
    assert!(!attribute_counts("[title].on", "item", "class", "item on"));
    assert!(attribute_counts("[class].on", "item", "class", "item on"));
    assert!(attribute_counts("[id=item].on", "item", "class", "item on"));
    assert!(!attribute_counts("[id=t].on", "item", "class", "item on"));
    assert!(!attribute_counts(".a.on", "item", "class", "item on"));
    assert!(
        attribute_counts(".a.on", "item", "class", "a on"),
        "both came"
    );
    assert!(
        attribute_counts(".item.on", "item", "class", "on"),
        "one came"
    );
    assert!(!attribute_counts(
        "b:is(.on, .off)",
        "item",
        "class",
        "item on"
    ));
    assert!(attribute_counts(
        "span:is(.on, .off)",
        "item",
        "class",
        "item on"
    ));
    assert!(!attribute_counts("b:not(.on)", "item", "class", "item on"));
    assert!(!attribute_counts(".a:not(.on)", "item", "class", "item on"));
    // Left of a combinator, or of a nested one, it is another element's.
    assert!(attribute_counts(".on b", "item", "class", "item on"));
    assert!(attribute_counts("b:is(.on *)", "item", "class", "item on"));
    assert!(attribute_counts("b:not(.on *)", "item", "class", "item on"));
}

#[test]
fn an_element_that_comes_or_goes_counts_by_its_names() {
    let come = |argument: &str, name: &str, class: &str| {
        counts(argument, "item", |cx, item| {
            let new = new(cx, item, name, class);
            cx.append_child(item, new).unwrap();
        })
    };
    assert!(come(".on", "u", "a on"));
    assert!(!come(".on", "u", "a"));
    assert!(come("u", "u", ""));
    assert!(!come("u", "s", ""));
    assert!(!come("u.on", "u", ""));
    assert!(!come("u.on", "s", "on"));
    assert!(come("[class]", "u", "a"));
    assert!(come("[class=a]", "u", "a"));
    assert!(!come("[class=b]", "u", "a"));
    assert!(!come(":is([class=b]:not([id]))", "u", "a"));
    assert!(come("*", "u", ""), "any");
    assert!(come(":not(.a)", "u", ""));
    assert!(come(":not(.a)", "u", "a"), "any too: it isn't matched");
    assert!(come(":is(u, s)", "s", ""));
    assert!(!come(":is(u, .on, :is(s, [title]))", "em", "a"));
    assert!(!come(":is(u, s):is(.a, .on)", "em", "on"));
    assert!(!come(":is(u, s):not(.on)", "em", "on"));
    assert!(!come(":hover", "u", ""), "none is in it as it comes");
    assert!(!come(":is(:focus, :active)", "u", ""));
    assert!(
        come("u:not(:checked)", "u", ""),
        "other states it may be in"
    );
    assert!(counts(":checked", "item", |cx, item| {
        let new = new(cx, item, "input", "");
        cx.set_attribute(new, "type", "checkbox");
        cx.set_attribute(new, "checked", "");
        cx.append_child(item, new).unwrap();
    }));
    // What is in it.
    assert!(counts(".on", "item", |cx, item| {
        let outer = new(cx, item, "u", "");
        cx.append_child(outer, new(cx, item, "u", "on")).unwrap();
        cx.append_child(item, outer).unwrap();
    }));
    let go = |argument: &str, id: &str| counts(argument, id, |cx, element| cx.remove(element));
    assert!(go("b", "text"));
    assert!(go("b", "item"), "what is in it");
    assert!(!go("b", "end"));
    assert!(go("#end", "end"));
    assert!(!go("#end", "text"));
}

/// The place among siblings of an element that stays.
#[test]
fn what_comes_beside_an_element_counts_for_its_place() {
    // A `<u>` before `#id`, or last in `#id`.
    let before = |argument: &str, id: &str| {
        counts(argument, id, |cx, element| {
            let new = new(cx, element, "u", "");
            cx.insert(cx.parent(element).unwrap(), new, Some(element));
        })
    };
    let last = |argument: &str, id: &str| {
        counts(argument, id, |cx, element| {
            let new = new(cx, element, "u", "");
            cx.append_child(element, new).unwrap();
        })
    };
    assert!(before("+ .next", "next"));
    assert!(before("+ p + .next", "next"));
    assert!(!before("+ .next", "last"));
    assert!(!before("~ .next", "next"), "it is after it still");
    assert!(before("i:is(b + *)", "end"));
    assert!(before("b:first-child", "text"));
    assert!(!before("b:first-child", "end"));
    assert!(!before("i:first-child", "text"), "the next only");
    assert!(!last("b:first-child", "item"));
    assert!(last("i:last-child", "item"));
    assert!(!before("i:last-child", "end"));
    assert!(!last("b:last-child", "item"), "the one before only");
    assert!(
        before("b:only-child", "end"),
        "no longer, or not yet, by the names"
    );
    assert!(before("b:nth-child(2)", "text"));
    assert!(!last("b:nth-child(2)", "item"));
    assert!(before("i:nth-child(2)", "text"), "not only the next");
    assert!(before("b:nth-last-child(2)", "end"));
    assert!(
        last("b:nth-last-child(2)", "item"),
        "not only the one before"
    );
    assert!(!before("b:nth-last-child(2)", "text"));
    assert!(before("i:first-of-type", "text"));
    assert!(last("b:last-of-type", "item"));
    assert!(before("b:only-of-type", "text"));
    assert!(last("b:only-of-type", "item"));
    assert!(before(":nth-child(1 of u)", "text"), "one that is counted");
    assert!(before("b:nth-child(1 of u, b)", "text"));
    assert!(!before("b:nth-child(1 of .a)", "text"), "one that isn't");
    // One that comes to be before it, not next to it.
    assert!(before("i:not(u ~ *)", "text"));
    let text_before = |argument: &str, id: &str| {
        counts(argument, id, |cx, element| {
            let text = cx.create_text(cx.document_of(element), "t");
            cx.insert(cx.parent(element).unwrap(), text, Some(element));
        })
    };
    assert!(!text_before("+ .next", "next"), "text has no place");
    assert!(!text_before("b:first-child", "text"));
    // One that goes.
    let go = |argument: &str, id: &str| counts(argument, id, |cx, element| cx.remove(element));
    assert!(go("+ .next", "gap"));
    assert!(!go("+ .next", "last"));
    assert!(go("i:first-child", "text"));
    assert!(go("b:last-child", "end"));
}

/// Past some siblings, all are taken to count: each one appended would look
/// at all before it.
#[test]
fn a_place_among_many_siblings_counts() {
    let append = |siblings: usize| {
        let mut page = Page::new(&format!(
            "<!DOCTYPE html><style>div:has(b:nth-last-child(2)) {{ width: 1px }}</style>\
             <div id=out><section id=list><i id=first></i>{}</section></div><p id=other></p>",
            "<i></i>".repeat(siblings - 1)
        ));
        page.change_at("list", |cx, list| {
            let new = new(cx, list, "u", "");
            cx.append_child(list, new).unwrap();
        })
    };
    assert_eq!(append(32), Vec::<String>::new());
    assert_eq!(append(33), ["first", "list", "out"]);
}

#[test]
fn text_counts_for_an_empty_parent_only() {
    let text = |argument: &str, id: &str| {
        counts(argument, id, |cx, element| {
            let text = cx.create_text(cx.document_of(element), "t");
            cx.append_child(element, text).unwrap();
        })
    };
    assert!(text("i:empty", "end"));
    assert!(text("i:not(:empty)", "end"));
    assert!(!text("i:empty", "text"));
    assert!(!text("b:empty", "text"), "it has some text");
    assert!(!text("span:empty", "item"), "it had children");
    assert!(!text("i", "end"));
    let mut page = page("b:empty");
    assert!(!anchor_in(&page.change_at("text", |cx, b| {
        let text = cx.create_text(cx.document_of(b), "t");
        cx.insert(cx.parent(b).unwrap(), text, Some(b));
    })));
    let mut set = |data: &'static str| {
        anchor_in(&page.change_at("text", |cx, b| {
            cx.set_data(cx.first_child(b).unwrap(), data)
        }))
    };
    assert!(!set("other"));
    assert!(set(""));
    assert!(set("back"));
    drop(page);
    let element = |id: &str| {
        counts("p:empty", id, |cx, element| {
            let new = new(cx, element, "u", "");
            cx.append_child(element, new).unwrap();
        })
    };
    assert!(element("gap"));
    assert!(!element("item"));
}

#[test]
fn a_state_an_argument_asks_for_counts() {
    let hover = |argument: &str, id: &str| {
        counts(argument, id, |cx, element| {
            cx.set_hover_element(cx.document_of(element), Some(element))
        })
    };
    assert!(hover(":hover", "text"));
    assert!(hover("b:hover", "text"));
    assert!(!hover("i:hover", "text"));
    assert!(!hover(":active", "text"));
    assert!(!hover("b:active, i:hover", "text"));
    let mut page = page("b:hover");
    page.change_at("text", |cx, b| {
        cx.set_hover_element(cx.document_of(b), Some(b))
    });
    assert!(
        anchor_in(&page.change_at("text", |cx, b| cx.remove(b))),
        "one that goes in it"
    );
    drop(page);
    let mut page = self::page(":focus-within");
    let document = page.document.clone();
    let mut change = |id: &'static str, remove: bool| {
        anchor_in(&page.change(|cx, _| {
            let document = document.get(cx.gc);
            let element = find(cx, document, id).unwrap();
            if remove {
                cx.remove(element);
            } else {
                focus(cx, document, Some(element), true, false);
            }
        }))
    };
    assert!(change("text", false));
    assert!(!change("end", true), "one that isn't in it");
    assert!(change("text", true), "one that goes with it");
}

/// A state the DOM works out only if some rule asks for it: a radio
/// button's `:indeterminate` as another of its group is checked, a
/// fieldset's `:invalid` as a control in it changes.
#[test]
fn a_state_worked_out_when_asked_for_counts() {
    let mut page = Page::new(
        "<!DOCTYPE html><style>form:has(#b:indeterminate) { width: 1px }\
         div:has(#f:invalid) { height: 1px }</style>\
         <form id=form><input type=radio name=r id=a><input type=radio name=r id=b></form>\
         <div id=div><fieldset id=f><input id=i required></fieldset></div>",
    );
    let restyled = page.change_at("a", |cx, a| cx.set_checked(a, true));
    assert!(restyled.contains(&"form".to_owned()), "{restyled:?}");
    let restyled = page.change_at("i", |cx, i| {
        cx.remove_attribute(i, "required");
    });
    assert!(restyled.contains(&"div".to_owned()), "{restyled:?}");
}

/// What decides it is an ancestor's attribute.
#[test]
fn an_ancestors_attribute_counts() {
    assert!(attribute_counts("b:lang(fr)", "card", "lang", "fr"));
    assert!(attribute_counts("b:dir(rtl)", "card", "dir", "rtl"));
    assert!(attribute_counts(
        "b:read-write",
        "card",
        "contenteditable",
        "true"
    ));
    // Its own subtree is, whatever the rules.
    let restyled = page("b").change_at("card", |cx, card| cx.set_attribute(card, "lang", "fr"));
    assert_eq!(restyled, ["card", "end", "item", "text"]);
}

/// The element with the `:has()` may be the one whose attribute decides it:
/// what is after it is styled again too, not only its subtree.
#[test]
fn an_attribute_of_the_element_with_the_has_counts_after_it() {
    for (asked, name, value) in [
        (":lang(fr)", "lang", "fr"),
        (":dir(rtl)", "dir", "rtl"),
        (":read-write", "contenteditable", "true"),
        (":disabled", "disabled", ""),
    ] {
        for after in ["+ p", "~ p", "+ p b", "~ i"] {
            println!("{asked} {after}");
            let mut page = Page::new(&format!(
                "<!DOCTYPE html><style>fieldset:has({asked}) {after} {{ width: 1px }}</style>\
                 <div><fieldset id=f><button><u></u></button></fieldset>\
                 <p id=p><b id=b></b></p><i id=i></i></div>",
            ));
            page.recalc();
            let subject = &after[after.len() - 1..];
            for wide in [true, false] {
                page.change_at("f", |cx, f| match wide {
                    true => cx.set_attribute(f, name, value),
                    false => {
                        cx.remove_attribute(f, name);
                    }
                });
                let style = page.style(subject);
                assert_eq!(style.box_data.width == computed_style::Size::Px(1.0), wide);
            }
        }
    }
    // Or a sibling of one it looked at, which it didn't.
    for (asked, name, value) in [
        (":lang(fr)", "lang", "fr"),
        (":read-write", "contenteditable", "true"),
    ] {
        let mut page = Page::new(&format!(
            "<!DOCTYPE html><style>div:has(+ p:nth-last-child(1 of {asked})) {{ width: 1px }}\
             </style><main><div id=d></div><p id=p {name}={value}></p><p id=q></p></main>",
        ));
        page.recalc();
        assert_eq!(
            page.style("d").box_data.width,
            computed_style::Size::Px(1.0)
        );
        page.change_at("q", |cx, q| cx.set_attribute(q, name, value));
        assert_eq!(page.style("d").box_data.width, computed_style::Size::Auto);
    }
}

/// An element to be styled whole anyway (it just came) is asked of too:
/// what is above it isn't.
#[test]
fn a_change_of_an_element_that_just_came_counts() {
    let mut page = page(".on");
    let restyled = page.change_at("item", |cx, item| {
        let new = new(cx, item, "u", "");
        cx.append_child(item, new).unwrap();
        cx.set_attribute(new, "class", "on");
    });
    assert!(restyled.contains(&"card".to_owned()), "{restyled:?}");
}

/// Wherever the `:has()` is in the selector, or in a `@scope`: it styles
/// again what a class of the element in its place would.
#[test]
fn a_has_anywhere_in_a_selector_counts() {
    let restyled = |css: &str, place: &str, id: &str| {
        let css = css.replace("HERE", place);
        let mut page = Page::new(&format!("<!DOCTYPE html><style>{css}</style>{BODY}"));
        ["on", "off"].map(|class| {
            page.change_at(id, |cx, element| cx.set_attribute(element, "class", class))
        })
    };
    for css in [
        "divHERE { width: 1px }",
        "divHERE::before { content: 'c' }",
        "divHERE b { width: 1px }",
        "divHERE + p { width: 1px }",
        "divHERE ~ .next { width: 1px }",
        "p:is(divHERE + *) { width: 1px }",
        "i:is(divHERE *) { width: 1px }",
        "p:not(HERE ~ p) { width: 1px }",
        "p:nth-child(2 of HERE, p) { width: 1px }",
        "div:nth-last-child(1 of HERE) { width: 1px }",
        "@scope (divHERE) { b { width: 1px } }",
        "@scope (divHERE) { :scope { width: 1px } }",
        "@scope (section) to (divHERE) { b { width: 1px } }",
    ] {
        let has = restyled(css, ":has(.on)", "item");
        assert!(has[0].contains(&"card".to_owned()), "{css}: {has:?}");
        assert_eq!(has, restyled(css, ".on", "card"), "{css}");
    }
    // No `b` is in a `p`: none was looked at for its `:has()`.
    let css = "divHERE ~ p b { width: 1px }";
    assert_eq!(
        restyled(css, ":has(.on)", "item"),
        [const { Vec::<String>::new() }; 2]
    );
}

/// Only an element whose `:has()` looked at what changed is styled again:
/// not one beside it with the same rule, nor any for what none looked at.
#[test]
fn an_element_whose_has_didnt_look_isnt_styled_again() {
    let html = "<!DOCTYPE html><style>div:has(.on) { width: 1px } p:has(+ .next) { width: 1px }</style>\
        <div id=out><div id=a><i id=in-a></i></div><div id=b><i id=in-b></i></div></div>\
        <section><p id=one></p><p id=two></p><p id=three></p><ul><li id=li></li></ul></section>";
    let mut page = Page::new(html);
    let mut set = |id: &str, class: &'static str| {
        page.change_at(id, |cx, element| cx.set_attribute(element, "class", class))
    };
    assert_eq!(set("in-a", "on"), ["a", "out"]);
    assert_eq!(set("in-b", "on"), ["b", "out"]);
    assert_eq!(set("in-a", ""), ["a", "out"]);
    assert_eq!(set("li", "on"), Vec::<String>::new());
    // Of the siblings, those before it.
    assert_eq!(set("three", "next"), ["one", "two"]);
    assert_eq!(set("one", "next"), Vec::<String>::new());
    drop(page);
    // One after what the search found: none looked at it, or one above it
    // alone.
    let last = |selector: &str, class: &str| {
        page_with(selector).change_at("last", |cx, last| cx.set_attribute(last, "class", class))
    };
    assert_eq!(last("div:has(~ .next)", "next"), Vec::<String>::new());
    assert_eq!(
        last("div:has(~ .next), section:has(.on)", "on"),
        ["section"]
    );
    // One that looked below itself, not after; and one that looked at the
    // parent, not below it.
    let html = "<!DOCTYPE html><style>div:has(.on) { width: 1px } p:has(+ .on) { width: 1px }\
        main:has(> section) { width: 1px }</style>\
        <main id=main><section id=section><div id=div><i></i></div><p id=one></p><p id=two></p></section></main>";
    let two = Page::new(html).change_at("two", |cx, two| cx.set_attribute(two, "class", "on"));
    assert_eq!(two, ["one"]);
}

/// What comes where a `:has()` looks, and counts for nothing yet, is known
/// to be there as it changes.
#[test]
fn what_came_where_a_has_looks_counts_as_it_changes() {
    // `argument`, where `#new` comes (into `parent`, before `before`), and
    // what then changes to match: it, or `#in` below it.
    let restyled = |argument: &str, parent: &str, before: Option<&str>, on: &str| {
        let mut page = page(argument);
        // Not `Page::change`, whose new engine leaves on them what it looks
        // at anew.
        page.with_document(|cx, document| {
            let parent = find(cx, document, parent).unwrap();
            let above = new(cx, parent, "u", "");
            cx.set_attribute(above, "id", "new");
            let middle = new(cx, parent, "u", "");
            let below = new(cx, parent, "u", "");
            cx.set_attribute(below, "id", "in");
            cx.append_child(middle, below).unwrap();
            cx.append_child(above, middle).unwrap();
            let before = before.map(|id| find(cx, document, id).unwrap());
            cx.insert(parent, above, before);
        });
        page.recalc();
        page.change_at(on, |cx, element| cx.set_attribute(element, "class", "on"))
    };
    for on in ["new", "in"] {
        assert_eq!(restyled(".on", "item", None, on), ["card", "section"]);
        assert_eq!(restyled(".on", "gap", None, on), ["gap", "section"]);
        assert_eq!(restyled(".on", "other", None, on), Vec::<String>::new());
    }
    // After the last of those looked at, or between them.
    for before in [None, Some("next")] {
        let anchors: &[&str] = match before {
            None => &["card", "gap", "last", "next"],
            Some(_) => &["card", "gap"],
        };
        assert_eq!(
            restyled("~ .on", "section", before, "in"),
            Vec::<String>::new()
        );
        assert_eq!(restyled("~ .on", "section", before, "new"), anchors);
        // Below it, for one that matches from then on.
        let below = "~ .on .on";
        assert_eq!(
            restyled(below, "section", before, "in"),
            Vec::<String>::new()
        );
        assert_eq!(restyled(below, "section", before, "new"), anchors);
    }
}

/// An element that goes from between one with a `:has()` and what matches
/// it, which none looked at until then.
#[test]
fn what_a_removal_brings_beside_an_element_counts() {
    let mut page = page("+ .next");
    assert_eq!(page.change_at("gap", |cx, gap| cx.remove(gap)), ["card"]);
    drop(page);
    // One that matches nothing yet. (Not `Page::change` first, as above.)
    let mut page = page_with("div:has(+ .on)");
    page.with("gap", |cx, gap| cx.remove(gap));
    page.recalc();
    assert_eq!(
        page.change_at("next", |cx, next| cx.set_attribute(next, "class", "on")),
        ["card"]
    );
    drop(page);
    // In front of the element itself: the place of what it looks at.
    let mut page = page_with("p:has(+ p:nth-child(4))");
    assert_eq!(
        page.change_at("card", |cx, card| cx.remove(card)),
        ["gap", "next"]
    );
}

/// A list nested in an argument may ask of what is above the element with
/// the `:has()`, or beside it: what is below or beside what changed is
/// styled again, and what looked at it.
#[test]
fn what_a_nested_list_asks_of_may_be_elsewhere() {
    let class = |selector: &str, id: &str| {
        page_with(selector).change_at(id, |cx, element| cx.set_attribute(element, "class", "on"))
    };
    let below_section = [
        "card", "end", "gap", "item", "last", "next", "section", "text",
    ];
    // Above it, and it itself.
    assert_eq!(class("div:has(:is(.on b))", "section"), below_section);
    assert_eq!(
        class("div:has(:is(.on b))", "card"),
        ["card", "end", "item", "text"]
    );
    assert_eq!(
        class("div:has(:is(.on b))", "gap"),
        ["gap"],
        "nothing is below it"
    );
    assert_eq!(class("div:has(:not(.on b))", "section"), below_section);
    // With an argument that asks the same of what is looked at.
    assert_eq!(class("div:has(.on, :is(.on b))", "section"), below_section);
    // Beside one above it.
    assert_eq!(class("p:has(+ :is(.on ~ p))", "card"), below_section);
    assert_eq!(class("p:has(+ :is(.on + p + p))", "gap"), below_section);
    // One the search stopped before: `#next` was the last but one of the
    // list, and found.
    assert_eq!(
        class("div:has(+ p:nth-last-child(1 of .on, #gap))", "last"),
        below_section
    );
    // The same of one that comes, or goes.
    let mut page = page_with("div:has(+ p:nth-last-child(1 of .on, #gap))");
    let width = |page: &mut Page| page.style("card").box_data.width.clone();
    assert_eq!(width(&mut page), computed_style::Size::Px(10.0));
    let restyled = page.change_at("section", |cx, section| {
        let new = new(cx, section, "u", "on");
        cx.set_attribute(new, "id", "new");
        cx.append_child(section, new).unwrap();
    });
    assert!(restyled.contains(&"card".to_owned()), "{restyled:?}");
    assert_eq!(width(&mut page), computed_style::Size::Auto);
    let restyled = page.change_at("new", |cx, new| cx.remove(new));
    assert!(restyled.contains(&"card".to_owned()), "{restyled:?}");
    drop(page);
    // Asked by its local name alone, and after one none looked at.
    let mut page = Page::new(
        "<!DOCTYPE html><style>div:has(+ p:nth-last-child(1 of p, b)) { width: 1px }</style>\
         <section id=section><div id=div></div><p></p><i></i></section>",
    );
    let restyled = page.change_at("section", |cx, section| {
        cx.append_child(section, new(cx, section, "b", "")).unwrap();
    });
    assert!(restyled.contains(&"div".to_owned()), "{restyled:?}");
    drop(page);
    // With no list, an argument's are all where the search goes.
    assert_eq!(class("div:has(.on b)", "section"), Vec::<String>::new());
    assert_eq!(class("div:has(.on b)", "item"), ["card"]);
}

/// The element with the `:has()` changed too, and is styled again with all
/// below it for that: what the `:has()` says of its siblings still counts.
#[test]
fn a_has_of_an_element_already_to_be_styled_again_counts() {
    let mut page = page_with("div:has(.on) + p");
    let restyled = page.change(|cx, document| {
        cx.set_needs_style_recalc(find(cx, document, "card").unwrap());
        let item = find(cx, document, "item").unwrap();
        cx.set_attribute(item, "class", "on");
    });
    assert_eq!(restyled, ["card", "end", "gap", "item", "text"]);
}

/// What an argument asks of an element says nothing of how that one is
/// styled, nor its siblings: only the element with the `:has()` is.
#[test]
fn an_element_an_argument_asks_of_isnt_styled_again() {
    let hover = page_with("div:has(b:hover)").change_at("text", |cx, b| {
        cx.set_hover_element(cx.document_of(b), Some(b));
    });
    assert_eq!(hover, ["card"]);
    let empty = page_with("div:has(b:empty)").change_at("text", |cx, b| {
        cx.set_data(cx.first_child(b).unwrap(), "");
    });
    assert_eq!(empty, ["card"]);
    // The first and the last, had they been asked their place themselves.
    let edge = page_with("div:has(~ p:last-child)").change_at("last", |cx, last| cx.remove(last));
    assert_eq!(edge, ["card"]);
    // Those after it, had they been asked what is before them. (`u ~ u`
    // makes it all of them.)
    for selector in ["div:has(~ p + .next)", "div:has(~ p:nth-child(3))"] {
        let after =
            page_with(&format!("u ~ u, {selector}")).change_at("next", |cx, next| cx.remove(next));
        assert_eq!(after, ["card"], "{selector}");
    }
}

/// Sheets that come and go with their `:has()`s: what the new one looks at
/// counts from then on.
#[test]
fn a_sheet_that_comes_has_its_has_looked_at() {
    let mut page = Page::new(&format!("<!DOCTYPE html><style id=sheet></style>{BODY}"));
    let mut change = |css: Option<&'static str>, class: &'static str| {
        page.change(|cx, document| match css {
            Some(css) => {
                let sheet = find(cx, document, "sheet").unwrap();
                cx.insert(sheet, cx.create_text(document, css), None);
            }
            None => {
                let item = find(cx, document, "item").unwrap();
                cx.set_attribute(item, "class", class);
            }
        })
    };
    assert_eq!(change(None, "on"), Vec::<String>::new());
    assert_eq!(change(None, ""), Vec::<String>::new());
    assert!(change(Some("div:has(.on) { width: 1px }"), "").contains(&"card".to_owned()));
    assert_eq!(change(None, "on"), ["card"]);
    assert!(
        change(Some("p:has(~ .z), section:has(.z) { width: 2px }"), "")
            .contains(&"section".to_owned())
    );
    assert_eq!(change(None, "z"), ["card", "section"]);
}

/// A `:has()` with `:window-inactive` in it is the page's focus' too.
#[test]
fn a_window_that_loses_the_focus_styles_an_argument_again() {
    let mut page = Page::new(
        "<!DOCTYPE html><style>div:has(:window-inactive) { width: 1px }</style>\
         <div id=d><b></b></div>",
    );
    let mut set = |focused: bool| {
        page.change(|cx, document| focus(cx, document, None, focused, false));
        page.style("d").box_data.width.clone()
    };
    assert_eq!(set(true), computed_style::Size::Auto);
    assert_eq!(set(false), computed_style::Size::Px(1.0));
}

mod shadow {
    use super::*;

    const TREE: &str = "<div id=inner><b id=deep></b></div>";

    /// A document whose `#host` has a shadow tree of `TREE` and `css`.
    fn page(document: &str, css: &str) -> Page {
        Page::with_shadows(
            &format!(
                "<!DOCTYPE html>{document}<div id=out><div id=host><i id=light></i></div></div>\
                 <p id=other></p>"
            ),
            &[("host", &format!("<style id=sheet>{css}</style>{TREE}"))],
        )
    }

    fn set_class(page: &mut Page, id: &str, class: &str) -> Vec<String> {
        page.change_at(id, |cx, element| cx.set_attribute(element, "class", class))
    }

    /// Its own tree's changes count for it, the document's don't.
    #[test]
    fn a_shadow_trees_has_is_its_own_trees() {
        let mut page = page("", "div:has(.on) { width: 1px }");
        assert_eq!(set_class(&mut page, "deep", "on"), ["inner"]);
        assert_eq!(set_class(&mut page, "light", "on"), Vec::<String>::new());
        assert_eq!(set_class(&mut page, "other", "on"), Vec::<String>::new());
        assert_eq!(set_class(&mut page, "deep", "off"), ["inner"]);
    }

    #[test]
    fn a_documents_has_isnt_a_shadow_trees() {
        let mut page = page("<style>div:has(.on) { width: 1px }</style>", "");
        assert_eq!(set_class(&mut page, "deep", "on"), Vec::<String>::new());
        assert_eq!(set_class(&mut page, "light", "on"), ["host", "out"]);
    }

    /// `:host(:has())` and `::slotted(:has())` look at the host's tree.
    #[test]
    fn a_shadow_trees_host_is_looked_at_in_its_own_tree() {
        for css in [
            ":host(:has(.on)) { width: 1px }",
            ":host(:has(.on)) b { width: 1px }",
        ] {
            let mut page = page("", css);
            assert!(
                set_class(&mut page, "light", "on").contains(&"host".to_owned()),
                "{css}"
            );
            assert!(set_class(&mut page, "light", "").contains(&"host".to_owned()));
        }
        let mut page = page("", "::slotted(:has(.on)) { width: 1px }");
        page.change_at("inner", |cx, inner| {
            let slot = new(cx, inner, "slot", "");
            cx.append_child(inner, slot).unwrap();
        });
        page.change_at("light", |cx, light| {
            let new = new(cx, light, "u", "");
            cx.set_attribute(new, "id", "in-light");
            cx.append_child(light, new).unwrap();
        });
        assert!(set_class(&mut page, "in-light", "on").contains(&"light".to_owned()));
        assert_eq!(
            page.style("light").box_data.width,
            computed_style::Size::Px(1.0)
        );
        drop(page);
        // Nested: the host's tree is a shadow tree too.
        let mut page = Page::with_shadows(
            "<!DOCTYPE html><div id=outer></div><p id=other></p>",
            &[("outer", "<div id=host><i id=light></i></div>")],
        );
        page.change_at("host", |cx, host| {
            attach_shadow(cx, host, "<style>:host(:has(.on)) { width: 1px }</style>");
        });
        assert!(set_class(&mut page, "light", "on").contains(&"host".to_owned()));
    }

    /// An argument may ask of the host, which is in another tree.
    #[test]
    fn an_argument_asks_of_the_host() {
        for argument in [
            ":is(:host(.on) b)",
            ":is(:host(.on) > b, i)",
            ":not(:host(.on) *)",
            ":is(:host(:not(.a, .on)) b)",
            ":is(:host([class=on]) b)",
        ] {
            let mut page = page("", &format!("div:has({argument}) {{ width: 1px }}"));
            assert!(
                set_class(&mut page, "host", "on").contains(&"inner".to_owned()),
                "{argument}"
            );
        }
        // Of its state, or its id, alone.
        let mut page = page("", "div:has(:is(:host(:hover) b)) { width: 1px }");
        let restyled = page.change_at("host", |cx, host| {
            cx.set_hover_element(cx.document_of(host), Some(host));
        });
        assert!(restyled.contains(&"inner".to_owned()), "{restyled:?}");
        drop(page);
        let mut page = self::page("", "div:has(:is(:host(#on) b)) { width: 1px }");
        let restyled = page.change_at("host", |cx, host| cx.set_attribute(host, "id", "on"));
        assert!(restyled.contains(&"inner".to_owned()), "{restyled:?}");
        drop(page);
        // Not of one that comes: a host comes with its tree.
        for argument in [":is(:host(.on) b)", ":is(:host b)"] {
            let mut page = self::page("", &format!("div:has({argument}) {{ width: 1px }}"));
            let restyled = page.change_at("inner", |cx, inner| {
                let new = new(cx, inner, "u", "on");
                cx.append_child(inner, new).unwrap();
            });
            assert!(!restyled.contains(&"inner".to_owned()), "{restyled:?}");
        }
    }

    /// Once the sheet with it went, none counts.
    #[test]
    fn a_shadow_trees_has_goes_with_its_sheet() {
        let mut page = page("", "div:has(.on) { width: 1px }");
        page.change_at("sheet", |cx, sheet| cx.remove(sheet));
        assert_eq!(set_class(&mut page, "deep", "on"), Vec::<String>::new());
    }

    /// What is in a shadow tree that comes with its host is no other
    /// tree's.
    #[test]
    fn a_hosts_shadow_tree_that_comes_isnt_the_documents() {
        let mut page = page("<style>div:has(.on) { width: 1px }</style>", "");
        let mut come = |class: &'static str| {
            page.change_at("out", |cx, out| {
                let host = new(cx, out, "div", "");
                let root = cx.attach_shadow(host, open_init());
                cx.append_child(root, new(cx, out, "u", class)).unwrap();
                if class == "off" {
                    cx.append_child(host, new(cx, out, "u", "on")).unwrap();
                }
                cx.append_child(out, host).unwrap();
            })
            .contains(&"out".to_owned())
        };
        assert!(!come("on"));
        assert!(come("off"), "its light tree is");
    }
}

/// Changes at random of a page whose rules have `:has()`s made at random:
/// after each, the styles are what a new engine gives (the debug build's
/// check of what wasn't styled again, for most, as a new engine leaves on
/// the elements what this one may have missed). A change that was to count
/// and didn't, or whose way back to a `:has()` was lost, shows here.
#[test]
fn any_change_styles_what_a_new_engine_does() {
    for seed in 0..1200 {
        Random::new(seed).run(30);
    }
}

pub(crate) struct Random {
    /// The rules are a shadow tree's.
    shadow: bool,
    /// The rules are of places, not `:has()` (`place`'s).
    places: bool,
    state: u64,
    /// Numbers the elements made.
    made: u32,
    seed: u64,
}

const TAGS: [&str; 5] = ["div", "b", "i", "fieldset", "input"];
const CLASSES: [&str; 3] = ["x", "y", "z"];

impl Random {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            made: 0,
            seed,
            shadow: seed.is_multiple_of(4),
            places: false,
        }
    }

    /// One whose rules ask an ancestor its place among its siblings.
    pub(crate) fn of_places(seed: u64) -> Self {
        Self {
            places: true,
            ..Self::new(seed)
        }
    }

    /// Up to `n`, not it (xorshift).
    fn below(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 16) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn compound(&mut self, depth: usize) -> String {
        let mut compound = String::new();
        if self.below(3) == 0 {
            compound += self.pick(&TAGS);
        }
        for _ in 0..self.below(3) {
            compound += ".";
            compound += self.pick(&CLASSES);
        }
        if self.below(5) == 0 {
            compound += self.pick(&[
                "[title]",
                "[title=t]",
                "[title=T i]",
                "[title|=u]",
                "[class]",
                "[class*=x]",
                "[class~=y]",
                "[class$=z]",
                "[style]",
                "[style*=red]",
                "#n3",
                "[id=n5]",
            ]);
        }
        if compound.is_empty() || self.below(3) == 0 {
            match self.below(8) {
                0 if depth > 0 => {
                    compound += &format!(":not({})", self.complex(depth - 1));
                }
                1 if depth > 0 => {
                    let (one, two) = (self.complex(depth - 1), self.complex(depth - 1));
                    compound += &format!(":is({one}, {two})");
                }
                2 if depth > 0 => {
                    let of = self.complex(depth - 1);
                    let nth = self.pick(&["nth-child(2", "nth-last-child(2", "nth-last-child(1"]);
                    compound += &format!(":{nth} of {of})");
                }
                3 => compound += self.pick(&[":hover", ":focus", ":focus-within", ":active"]),
                4 => {
                    compound += self.pick(&[
                        ":lang(fr)",
                        ":dir(rtl)",
                        ":disabled",
                        ":enabled",
                        ":read-write",
                    ])
                }
                _ => compound += self.place(),
            }
        }
        compound
    }

    fn place(&mut self) -> &'static str {
        self.pick(&[
            ":first-child",
            ":last-child",
            ":only-child",
            ":nth-child(2)",
            ":nth-last-child(2)",
            ":first-of-type",
            ":last-of-type",
            ":only-of-type",
            ":empty",
        ])
    }

    fn complex(&mut self, depth: usize) -> String {
        let mut complex = self.compound(depth);
        for _ in 0..self.below(3) {
            complex += self.pick(&[" ", " > ", " + ", " ~ "]);
            complex += &self.compound(depth);
        }
        complex
    }

    /// Rules that ask an ancestor its place, or a sibling of it.
    fn css_of_places(&mut self) -> String {
        (0..=self.below(2))
            .map(|rule| {
                let mut above = self.compound(1);
                if self.below(2) == 0 {
                    above += self.place();
                } else {
                    above += self.pick(&[" + ", " ~ "]);
                    above += &self.compound(1);
                }
                let below = self.pick(&[" ", " ", " > ", " > * ", " + * "]);
                let selector = format!("{above}{below}{}", self.complex(1));
                let property = ["width", "height", "margin-left"][rule];
                let block = format!("{{ {property}: {}px; content: 'c' }}", rule + 1);
                let selector = match self.below(12) {
                    0 => return format!("@scope ({above}) {{ b {block} :scope {block} }}\n"),
                    1 => return format!("@scope ({selector}) {{ b {block} }}\n"),
                    2 => return format!("@scope (div) to ({selector}) {{ b {block} }}\n"),
                    3 => format!("div:is({selector}, .x)"),
                    4 => format!(":not({selector}) b"),
                    5 => format!("b:nth-child(1 of {selector})"),
                    6 => format!("div:nth-child(2 of {above}) i"),
                    7 => format!("{selector}::before"),
                    8 if self.shadow => format!(":host({above}) b"),
                    _ => selector,
                };
                format!("{selector} {block}\n")
            })
            .collect()
    }

    fn css(&mut self) -> String {
        if self.places {
            return self.css_of_places();
        }
        (0..=self.below(2))
            .map(|rule| {
                let lead = self.pick(&["", "", "> ", "+ ", "~ "]);
                let mut argument = self.complex(1);
                if self.shadow && self.below(4) == 0 {
                    let (host, below) = (self.compound(1), self.complex(0));
                    argument = format!("{argument}:is(:host({host}) {below})");
                }
                let tag = self.pick(&["div", "b", ":is(div, i)", "*"]);
                let has = match tag {
                    "*" => format!(":has({lead}{argument})"),
                    tag => format!("{tag}:has({lead}{argument})"),
                };
                let property = ["width", "height", "margin-left"][rule];
                let block = format!("{{ {property}: {}px; content: 'c' }}", rule + 1);
                let selector = match self.below(20) {
                    0 => format!("{has} i"),
                    1 => format!("{has} + *"),
                    2 => format!("{has} ~ div b"),
                    3 => format!("div:not({has})"),
                    4 => format!("b:nth-child(1 of {has})"),
                    5 => format!("{has}::before"),
                    6 => format!("div:nth-last-child(1 of {has})"),
                    7 => format!(":is({has} *, i)"),
                    8 => format!("div:not({has} ~ *)"),
                    9 => format!("{has} > * + i"),
                    10 => return format!("@scope ({has}) {{ b {block} :scope {block} }}\n"),
                    11 => return format!("@scope (div) to ({has}) {{ b {block} }}\n"),
                    12 => format!("{has}:first-child b"),
                    13 => format!("{has}:nth-last-child(2) > i"),
                    14 => format!("b:nth-child(1 of {has}) *"),
                    15 | 16 if self.shadow => format!(":host({has}) b"),
                    _ => has,
                };
                format!("{selector} {block}\n")
            })
            .collect()
    }

    /// A new element, with some in it.
    fn element<'gc>(
        &mut self,
        cx: &Cx<'_, 'gc>,
        document: NodeRef<'gc>,
        depth: usize,
    ) -> NodeRef<'gc> {
        let element = cx.create_element(document, QualName::html(self.pick(&TAGS)));
        self.made += 1;
        cx.set_attribute(element, "id", &format!("n{}", self.made));
        if self.below(2) == 0 {
            cx.set_attribute(element, "class", self.pick(&CLASSES));
        }
        if self.below(4) == 0 {
            cx.set_attribute(element, "title", self.pick(&["t", "u"]));
        }
        if depth > 0 {
            for _ in 0..self.below(4) {
                let child = if self.below(5) == 0 {
                    cx.create_text(document, self.pick(&["", "t"]))
                } else {
                    self.element(cx, document, depth - 1)
                };
                cx.append_child(element, child).unwrap();
            }
        }
        element
    }

    fn change<'gc>(&mut self, cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) {
        // The shadow tree's, or the host and what it has of its own tree.
        let root = match self.below(4) {
            0 if self.shadow => "host",
            _ => "root",
        };
        let root = find(cx, document, root).unwrap();
        let mut nodes = Vec::new();
        let mut at = vec![root];
        while let Some(node) = at.pop() {
            nodes.push(node);
            let mut child = cx.first_child(node);
            while let Some(node) = child {
                at.push(node);
                child = cx.next_sibling(node);
            }
        }
        let node = nodes[self.below(nodes.len())];
        if cx.kind(node) == dom::NodeKind::Text {
            if self.below(3) == 0 {
                cx.remove(node);
            } else {
                cx.set_data(node, self.pick(&["", "t"]));
            }
            return;
        }
        let is_root = elise::Gc::ptr_eq(node, root);
        match self.below(12) {
            0..=2 => {
                let mut classes = String::new();
                for _ in 0..self.below(4) {
                    classes += self.pick(&CLASSES);
                    classes += " ";
                }
                cx.set_attribute(node, "class", &classes);
            }
            3 => {
                let name = self.pick(&[
                    "title",
                    "lang",
                    "dir",
                    "disabled",
                    "style",
                    "contenteditable",
                ]);
                let value = match name {
                    "title" => self.pick(&["t", "u"]),
                    "lang" => self.pick(&["fr", "en"]),
                    "dir" => self.pick(&["rtl", "ltr", "auto"]),
                    "style" => "color: red",
                    _ => "true",
                };
                cx.set_attribute(node, name, value);
            }
            4 => {
                let name = self.pick(&["title", "lang", "dir", "disabled", "style", "class"]);
                cx.remove_attribute(node, name);
            }
            5 | 6 if !is_root => cx.remove(node),
            7 => cx.set_hover_element(document, (self.below(4) > 0).then_some(node)),
            8 => {
                let element = (self.below(4) > 0).then_some(node);
                focus(cx, document, element, true, false);
            }
            _ => {
                // A new one, or one moved, among its children.
                let moved = nodes[self.below(nodes.len())];
                let inside = std::iter::successors(Some(node), |&node| cx.parent(node))
                    .any(|above| elise::Gc::ptr_eq(above, moved));
                let new = if inside || self.below(2) == 0 {
                    self.element(cx, document, 2)
                } else {
                    moved
                };
                let mut before = cx.first_child(node);
                for _ in 0..self.below(4) {
                    before = before.and_then(|node| cx.next_sibling(node));
                }
                let before = before.filter(|&node| !elise::Gc::ptr_eq(node, new));
                cx.insert(node, new, before);
            }
        }
    }

    pub(crate) fn run(&mut self, changes: usize) {
        let mut css = self.css();
        // In the document, or in a shadow tree.
        let content = format!("<style id=sheet>{css}</style><div id=root></div>");
        let mut page = if self.shadow {
            Page::with_shadows(
                "<!DOCTYPE html><div id=host><div id=light></div></div>",
                &[("host", &content)],
            )
        } else {
            Page::new(&format!("<!DOCTYPE html>{content}"))
        };
        // For some without the debug build's check, which has the walk go
        // where it may not have.
        page.engine
            .set_verify_for_testing(!self.seed.is_multiple_of(3));
        for change in 0..changes {
            println!("seed {} change {change}:\n{css}", self.seed);
            page.with_document(|cx, document| {
                for _ in 0..=self.below(2) {
                    self.change(cx, document);
                }
                // Other rules, among the changes of elements.
                if self.below(12) == 0 {
                    css = self.css();
                    let sheet = find(cx, document, "sheet").unwrap();
                    cx.set_data(cx.first_child(sheet).unwrap(), &css);
                    self.change(cx, document);
                }
            });
            page.recalc();
            if self.below(10) == 0 {
                page.check();
            }
        }
        page.check();
    }
}
