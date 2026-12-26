//! `:has()` and the changes that count for it: one its arguments ask
//! nothing of styles what it would with no `:has()`; one they ask of, on an
//! element with the other names its compound asks for, styles the whole tree
//! again. Each change's outcome is what a new engine gives (`Page::change`).

use dom::{Cx, NodeRef, QualName};

use crate::{Page, attach_shadow, find, focus, open_init};

/// `#card` with `#item` in it (a span, `#text` and `#end` its children), an
/// empty `#gap` after it, `#next` and `#last`; `#other`, apart from them,
/// stands for the rest of the document: styled again only with everything.
const BODY: &str = "<main><ul id=other></ul></main><section><div id=card class=card><span id=item class=item><b id=text>t</b><i id=end></i></span></div>\
    <p id=gap></p><p id=next class=next></p><p id=last></p></section>";

fn page(argument: &str) -> Page {
    Page::new(&format!(
        "<!DOCTYPE html><style>:is(div, p):has({argument}) {{ width: 10px }}</style>{BODY}"
    ))
}

fn new<'gc>(cx: &Cx<'_, 'gc>, near: NodeRef<'gc>, name: &str, class: &str) -> NodeRef<'gc> {
    let element = cx.create_element(cx.document_of(near), QualName::html(name));
    if !class.is_empty() {
        cx.set_attribute(element, "class", class);
    }
    element
}

/// Whether `change`, of the element `#id` of a page with a `:has(argument)`,
/// styled everything again.
fn counts(
    argument: &str,
    id: &str,
    change: impl for<'gc> FnOnce(&Cx<'_, 'gc>, NodeRef<'gc>),
) -> bool {
    page(argument)
        .change_at(id, change)
        .contains(&"other".to_owned())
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
        page.change_at("item", |cx, item| match value {
            Some(value) => cx.set_attribute(item, "title", value),
            None => {
                cx.remove_attribute(item, "title");
            }
        })
        .contains(&"other".to_owned())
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

/// Past some siblings, all is taken to count: each one appended would look
/// at all before it.
#[test]
fn a_place_among_many_siblings_counts() {
    let append = |siblings: usize| {
        let mut page = Page::new(&format!(
            "<!DOCTYPE html><style>div:has(b:nth-last-child(2)) {{ width: 1px }}</style>\
             <div id=list>{}</div><p id=other></p>",
            "<i></i>".repeat(siblings)
        ));
        page.change_at("list", |cx, list| {
            let new = new(cx, list, "u", "");
            cx.append_child(list, new).unwrap();
        })
        .contains(&"other".to_owned())
    };
    assert!(!append(32));
    assert!(append(33));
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
    assert!(
        !page
            .change_at("text", |cx, b| {
                let text = cx.create_text(cx.document_of(b), "t");
                cx.insert(cx.parent(b).unwrap(), text, Some(b));
            })
            .contains(&"other".to_owned())
    );
    let mut set = |data: &'static str| {
        page.change_at("text", |cx, b| {
            cx.set_data(cx.first_child(b).unwrap(), data)
        })
        .contains(&"other".to_owned())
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
    let mut page = page("b:hover");
    page.change_at("text", |cx, b| {
        cx.set_hover_element(cx.document_of(b), Some(b))
    });
    assert!(
        page.change_at("text", |cx, b| cx.remove(b))
            .contains(&"other".to_owned()),
        "one that goes in it"
    );
    drop(page);
    let mut page = self::page(":focus-within");
    let document = page.document.clone();
    let mut change = |id: &'static str, remove: bool| {
        page.change(|cx, _| {
            let document = document.get(cx.gc);
            let element = find(cx, document, id).unwrap();
            if remove {
                cx.remove(element);
            } else {
                focus(cx, document, Some(element), true, false);
            }
        })
        .contains(&"other".to_owned())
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
    let body = "<main><ul id=other></ul></main><form><input type=radio name=r id=a>\
        <input type=radio name=r id=b></form>\
        <fieldset id=f><input id=i required></fieldset>";
    let mut page = Page::new(&format!(
        "<!DOCTYPE html><style>form:has(#b:indeterminate) {{ width: 1px }}\
         body:has(#f:invalid) {{ height: 1px }}</style>{body}"
    ));
    assert!(
        page.change_at("a", |cx, a| cx.set_checked(a, true))
            .contains(&"other".to_owned())
    );
    assert!(
        page.change_at("i", |cx, i| {
            cx.remove_attribute(i, "required");
        })
        .contains(&"other".to_owned())
    );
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
    assert!(!attribute_counts("b", "card", "lang", "fr"));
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

/// Wherever the `:has()` is in the selector, or in a `@scope`.
#[test]
fn a_has_anywhere_in_a_selector_counts() {
    for css in [
        "div:has(.on) ~ p { width: 1px }",
        "div:has(.on) ~ p b { width: 1px }",
        "p:not(:has(.on) ~ p) { width: 1px }",
        "p:nth-child(2 of :has(.on), p) { width: 1px }",
        "@scope (div:has(.on)) { b { width: 1px } }",
        "@scope (body) to (div:has(.on)) { b { width: 1px } }",
    ] {
        let mut page = Page::new(&format!("<!DOCTYPE html><style>{css}</style>{BODY}"));
        for class in ["on", "off"] {
            let restyled =
                page.change_at("item", |cx, item| cx.set_attribute(item, "class", class));
            assert!(
                restyled.contains(&"other".to_owned()),
                "{css}: {restyled:?}"
            );
        }
    }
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

    /// Its own tree's changes style its host's subtree; the document's
    /// don't count for it.
    #[test]
    fn a_shadow_trees_has_is_its_own_trees() {
        let mut page = page("", "div:has(.on) { width: 1px }");
        assert_eq!(
            set_class(&mut page, "deep", "on"),
            ["deep", "host", "inner", "light", "sheet"]
        );
        assert_eq!(set_class(&mut page, "light", "on"), Vec::<String>::new());
        assert_eq!(set_class(&mut page, "other", "on"), Vec::<String>::new());
        assert_eq!(set_class(&mut page, "deep", "off").len(), 5);
    }

    #[test]
    fn a_documents_has_isnt_a_shadow_trees() {
        let mut page = page("<style>div:has(.on) { width: 1px }</style>", "");
        assert_eq!(set_class(&mut page, "deep", "on"), Vec::<String>::new());
        assert!(set_class(&mut page, "light", "on").contains(&"other".to_owned()));
    }

    /// `:host(:has())` and `::slotted(:has())` look at the host's tree.
    #[test]
    fn a_shadow_trees_host_is_looked_at_in_its_own_tree() {
        for css in [
            ":host(:has(.on)) { width: 1px }",
            ":host(:has(.on)) b { width: 1px }",
            ":host:has(.on) { width: 1px }",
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
        // Not of one that comes: a host comes with its tree.
        let mut page = page("", "div:has(:is(:host(.on) b)) { width: 1px }");
        let restyled = page.change_at("inner", |cx, inner| {
            let new = new(cx, inner, "u", "on");
            cx.append_child(inner, new).unwrap();
        });
        assert!(!restyled.contains(&"inner".to_owned()), "{restyled:?}");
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
            .contains(&"other".to_owned())
        };
        assert!(!come("on"));
        assert!(come("off"), "its light tree is");
    }
}

/// Changes at random of a page whose rules have `:has()`s made at random:
/// after each, the styles are what a new engine gives. A change that was
/// to count and didn't shows here.
#[test]
fn any_change_styles_what_a_new_engine_does() {
    for seed in 0..600 {
        Random::new(seed).run(30);
    }
}

struct Random {
    /// The rules are a shadow tree's.
    shadow: bool,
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
                    let of = self.compound(depth - 1);
                    compound += &format!(":nth-child(2 of {of})");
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
                _ => {
                    compound += self.pick(&[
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
            }
        }
        compound
    }

    fn complex(&mut self, depth: usize) -> String {
        let mut complex = self.compound(depth);
        for _ in 0..self.below(3) {
            complex += self.pick(&[" ", " > ", " + ", " ~ "]);
            complex += &self.compound(depth);
        }
        complex
    }

    fn css(&mut self) -> String {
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
                let selector = match self.below(8) {
                    0 => format!("{has} i"),
                    1 => format!("{has} + *"),
                    2 => format!("{has} ~ div b"),
                    3 => format!("div:not({has})"),
                    4 => format!("b:nth-child(1 of {has})"),
                    5 => format!("{has}::before"),
                    6 if self.shadow => format!(":host({has}) b"),
                    _ => has,
                };
                let property = ["width", "height", "margin-left"][rule];
                format!(
                    "{selector} {{ {property}: {}px; content: 'c' }}\n",
                    rule + 1
                )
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

    fn run(&mut self, changes: usize) {
        let css = self.css();
        // In the document, or in a shadow tree.
        let content = format!("<style>{css}</style><div id=root></div>");
        let mut page = if self.shadow {
            Page::with_shadows(
                "<!DOCTYPE html><div id=host><div id=light></div></div>",
                &[("host", &content)],
            )
        } else {
            Page::new(&format!("<!DOCTYPE html>{content}"))
        };
        for change in 0..changes {
            println!("seed {} change {change}:\n{css}", self.seed);
            page.change(|cx, document| {
                for _ in 0..=self.below(2) {
                    self.change(cx, document);
                }
            });
        }
    }
}
