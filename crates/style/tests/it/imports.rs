//! `@import`s: the rules of the sheet one imported are where it is, on its
//! conditions, in its layer and its scope; one that comes, or is edited,
//! styles again what its rules match and no more (each change checked
//! against styling everything again).

use std::sync::Arc;

use css::{ImportPrelude, StyleSheetContents};
use dom::{Cx, NodeRef, RuleParent, Rules};
use gfx::{Color, SizeF};

use crate::{Page, by_id, sheet};

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

/// The `@import` at `path` from the rules of `contents`: an index in each
/// sheet on the way.
fn prelude_at(contents: &StyleSheetContents, path: &[usize]) -> Arc<ImportPrelude> {
    let (first, rest) = path.split_first().expect("an @import's path");
    let import = contents.rules()[*first].as_import().expect("an @import");
    match import.contents() {
        Some(contents) if !rest.is_empty() => prelude_at(contents, rest),
        _ => {
            assert!(rest.is_empty(), "its sheet came");
            import.prelude.clone()
        }
    }
}

/// `css` as the sheet of the `@import` at `path` of `#s`'s, a `<style>`.
fn come<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, path: &[usize], css: &str) {
    let sheet = cx.owner_sheet(by_id(cx, document, "s").unwrap()).unwrap();
    let prelude = prelude_at(cx.style_sheet_contents(sheet), path);
    assert!(cx.set_imported_sheet(
        sheet,
        &prelude,
        &css::ImportedSheet::Loaded(crate::sheet(css))
    ));
}

/// [`come`], and what it styled again.
fn give(page: &mut Page, path: &[usize], css: &str) -> Vec<String> {
    page.change(|cx, document| come(cx, document, path, css))
}

/// The object of the sheet of the `@import` at `path` of `#s`'s.
fn imported<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    path: &[usize],
) -> elise::Gc<'gc, dom::CssStyleSheet> {
    let mut sheet = cx.owner_sheet(by_id(cx, document, "s").unwrap()).unwrap();
    for &index in path {
        let rule = cx.rule_at(RuleParent::Sheet(sheet), index).unwrap();
        sheet = cx.imported_sheet(rule).expect("its sheet came");
    }
    sheet
}

#[test]
fn imported_rules_are_before_their_sheets_own() {
    let mut page = Page::new(
        "<!doctype html><style>.late { color: red }</style>\
         <style id=s>@import 'a'; @import 'b'; .own { color: blue }</style>\
         <p id=one class='own a'>a</p><p id=two class='a b late'>a</p><p id=three>a</p>",
    );
    // The second one's first: the order is the rules', not their coming.
    assert_eq!(give(&mut page, &[1], ".b { color: green }"), ["two"]);
    assert_eq!(page.style("two").color, GREEN);
    assert_eq!(give(&mut page, &[0], ".a { color: red }"), ["one", "two"]);
    assert_eq!(page.style("one").color, BLUE, "its own rules are later");
    assert_eq!(page.style("two").color, GREEN, "the second import's are");
    // The sheet of an `@import` in an imported one.
    assert!(give(&mut page, &[0], "@import 'c'; .a { width: 1px }").contains(&"two".to_owned()));
    assert_eq!(
        give(&mut page, &[0, 0], "#three { color: green }"),
        ["three"]
    );
    assert_eq!(page.style("three").color, GREEN);
    // Nothing its rules match.
    assert!(
        give(&mut page, &[0, 0], "#three { color: green } .none {}")
            .iter()
            .all(|id| id == "three")
    );
}

#[test]
fn an_imports_media_follow_the_viewport() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a' (min-width: 500px); @import 'b' print;\
         @import 'c' supports(not (color: red));</style><p id=p>a</p>",
    );
    page.set_viewport(SizeF::new(400.0, 300.0), 1.0);
    assert!(give(&mut page, &[1], "p { color: red }").is_empty());
    give(&mut page, &[0], "p { color: green }");
    assert_ne!(page.style("p").color, GREEN);
    page.set_viewport(SizeF::new(600.0, 300.0), 1.0);
    page.recalc();
    assert_eq!(page.style("p").color, GREEN);
    page.check();
    page.set_viewport(SizeF::new(400.0, 300.0), 1.0);
    page.recalc();
    assert_ne!(page.style("p").color, GREEN);
    page.check();
    // Its media changed, through its rule's object.
    let restyled = page.change(|cx, document| {
        let sheet = cx.owner_sheet(by_id(cx, document, "s").unwrap()).unwrap();
        let rule = cx.rule_at(RuleParent::Sheet(sheet), 1).unwrap();
        let screen = cx
            .css_rule(rule)
            .with_media(css::media::MediaQueryList::parse("screen"));
        cx.set_css_rule(rule, screen);
    });
    assert_eq!(restyled, ["p"]);
    assert_eq!(page.style("p").color, RED);
}

/// A layer an `@import` names is in order from the start: its sheet coming
/// changes no other rule's.
#[test]
fn imported_rules_are_in_layers() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a' layer(a); @import 'b' layer; @import 'c';\
         @layer z, a { } @layer z { #p, #q { color: red } }</style>\
         <p id=p>a</p><p id=q>a</p><p id=r>a</p>",
    );
    assert_eq!(page.style("p").color, RED);
    // In `a`, before `z` in order: any specificity loses to it.
    assert_eq!(
        give(&mut page, &[0], "html #p, #r { color: green }"),
        ["p", "r"]
    );
    assert_eq!(page.style("p").color, RED);
    assert_eq!(page.style("r").color, GREEN);
    // The anonymous one is after `a`, before `z`.
    give(&mut page, &[1], "p { color: blue }");
    assert_eq!(page.style("r").color, BLUE);
    assert_eq!(page.style("q").color, RED);
    // In no layer: over all of them.
    give(&mut page, &[2], "p { color: green }");
    for id in ["p", "q", "r"] {
        assert_eq!(page.style(id).color, GREEN, "{id}");
    }
    // A layer in an imported sheet is one in its `@import`'s: `a.z`.
    give(&mut page, &[2], "");
    give(&mut page, &[0], "@layer z { #q { color: blue } }");
    assert_eq!(page.style("q").color, RED);
}

/// Rules imported with `scope()` match in the scope alone; with no start it
/// is the element the outermost sheet's is in.
#[test]
fn imported_rules_are_in_scopes() {
    let mut page = Page::new(
        "<!doctype html><p id=out>a</p><div id=card class=card><p id=in>a</p>\
         <div class=slot><p id=slotted>a</p></div></div>\
         <section id=section><style id=s>@import 'a' scope((.card) to (.slot)); @import 'b' scope();</style>\
         <p id=near>a</p></section>",
    );
    let restyled = give(&mut page, &[0], "p { color: green } :scope { width: 1px }");
    // What its selectors match, in the scope or not, as an `@scope`'s.
    assert_eq!(restyled, ["card", "in", "near", "out", "slotted"]);
    assert_eq!(page.style("in").color, GREEN);
    for id in ["out", "slotted", "near"] {
        assert_ne!(page.style(id).color, GREEN, "{id}");
    }
    assert_eq!(
        page.style("card").box_data.width,
        computed_style::Size::Px(1.0)
    );

    give(&mut page, &[1], "p { color: blue } :scope { width: 2px }");
    assert_eq!(page.style("near").color, BLUE);
    for id in ["out", "in", "slotted"] {
        assert_ne!(page.style(id).color, BLUE, "{id}");
    }
    assert_eq!(
        page.style("section").box_data.width,
        computed_style::Size::Px(2.0)
    );
    // Its rules' elements come and go with what is in the scope.
    page.change_at("out", |cx, out| cx.set_attribute(out, "class", "card"));
    page.change_at("card", |cx, card| cx.set_attribute(card, "class", ""));
    assert_ne!(page.style("in").color, GREEN);
}

/// A `<scope-start>` with `:has()`: every element may be concerned.
#[test]
fn an_import_scoped_by_has_applies() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a' scope((div:has(.on)));</style>\
         <div><p id=p class=on>a</p></div><div><p id=q>a</p></div>",
    );
    give(&mut page, &[0], "p { color: green }");
    assert_eq!(page.style("p").color, GREEN);
    assert_ne!(page.style("q").color, GREEN);
    page.change_at("q", |cx, q| cx.set_attribute(q, "class", "on"));
    assert_eq!(page.style("q").color, GREEN);
}

/// What isn't a style rule comes with a sheet too.
#[test]
fn imported_keyframes_and_properties_apply() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a'; #p { animation: k 1s; color: var(--c) }</style>\
         <p id=p>a</p><p id=q>a</p>",
    );
    give(
        &mut page,
        &[0],
        "@keyframes k { from { opacity: 0 } }\
         @property --c { syntax: '<color>'; inherits: false; initial-value: green }",
    );
    assert_eq!(page.style("p").color, GREEN);
}

/// An edit of an imported sheet, through its object (`styleSheet`), is the
/// outermost one's: what its rule matches is styled again.
#[test]
fn an_edit_of_an_imported_sheet_applies() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a'; .own { color: blue }</style>\
         <p id=one class=a>a</p><p id=two>a</p><p id=three class=own>a</p>",
    );
    give(&mut page, &[0], "@import 'b'; .a { color: red }");
    give(&mut page, &[0, 0], "#two { color: red }");
    // A rule put in the innermost one.
    let restyled = page.change(|cx, document| {
        let inner = imported(cx, document, &[0, 0]);
        let edited = cx
            .style_sheet_contents(inner)
            .insert_rule("#three { width: 1px }", 1);
        cx.css_rule_inserted(RuleParent::Sheet(inner), Rules::Sheet(edited.unwrap()), 1);
    });
    assert_eq!(restyled, ["three"]);
    // A rule of the outer one of the two, changed.
    let restyled = page.change(|cx, document| {
        let rule = cx
            .rule_at(RuleParent::Sheet(imported(cx, document, &[0])), 1)
            .unwrap();
        cx.set_css_rule(rule, sheet(".a { color: green }").rules()[0].clone());
    });
    assert_eq!(restyled, ["one"]);
    assert_eq!(page.style("one").color, GREEN);
    // One that comes after the objects were made is in them.
    give(&mut page, &[0, 0], "#two { color: green }");
    page.with_document(|cx, document| {
        let inner = imported(cx, document, &[0, 0]);
        assert_eq!(cx.style_sheet_contents(inner).rules().len(), 1);
    });
    // The `@import` out: its rules with it.
    let restyled = page.change(|cx, document| {
        let outer = imported(cx, document, &[]);
        let contents = cx.style_sheet_contents(outer).delete_rule(0).unwrap();
        cx.css_rule_deleted(RuleParent::Sheet(outer), Rules::Sheet(contents), 0);
    });
    assert!(restyled.contains(&"one".to_owned()) && restyled.contains(&"two".to_owned()));
    assert_ne!(page.style("two").color, GREEN);
}

/// A sheet large with the rules it imports has its own index, which a change
/// of another sheet leaves as it is.
#[test]
fn a_sheet_that_imports_many_rules_is_a_large_one() {
    let mut page = Page::new(
        "<!doctype html><style id=s>@import 'a';</style>\
         <style id=small>#p { color: red }</style><p id=p>a</p>",
    );
    let many: String = (0..3000)
        .map(|i| format!(".c{i} {{ width: 1px }}"))
        .collect();
    give(&mut page, &[0], &many);
    let (before, _) = page.engine.document_rules_indexed_for_testing();
    page.with_document(|cx, document| {
        let style = by_id(cx, document, "small").unwrap();
        let text = cx.first_child(style).unwrap();
        cx.set_data(text, "#p { color: green }");
    });
    page.recalc();
    let (after, _) = page.engine.document_rules_indexed_for_testing();
    assert!(after - before < 100, "{before} to {after}");
    assert_eq!(page.style("p").color, GREEN);
}
