//! What elements' sheets import, as their host fetches it: which elements
//! are looked at for it, each once; which `@import`s are to be asked for,
//! and which never are; the element's `load` or `error` once all have
//! come, or gone; what an `@import` blocks; one that is gone is wanted no
//! more. And a `<style>`'s `load` with nothing to import, one task for
//! those that came together.

use std::sync::Arc;

use css::{ImportedSheet, PendingImport, StyleSheetContents};
use dom::names::event::{ERROR, LOAD};
use dom::{
    CssStyleSheet, Cx, Dom, ElementTaskKind, ListenerFlags, NodeId, NodeRef, QualName, RuleParent,
    Rules, ScriptFlags, SentImport, SentSheet, ShadowRootInit, ShadowRootMode, SlotAssignmentMode,
    TargetRef,
};
use elise::Gc;

const SVG: &str = "http://www.w3.org/2000/svg";

/// A document at `https://example.test/` with a window and a `<body>`:
/// the `<body>`.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, "https://example.test/");
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    body
}

/// A `<style>` of `text`, connected to nothing.
fn detached<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, text: &str) -> NodeRef<'gc> {
    let document = cx.document_of(body);
    let style = cx.create_element(document, QualName::html("style"));
    cx.append_child(style, cx.create_text(document, text))
        .unwrap();
    style
}

/// A `<style>` of `text` in `body`.
fn style<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, text: &str) -> NodeRef<'gc> {
    let style = detached(cx, body, text);
    cx.append_child(body, style).unwrap();
    style
}

/// A `<link rel=stylesheet>` in `body`.
fn link<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>) -> NodeRef<'gc> {
    let link = cx.create_element(cx.document_of(body), QualName::html("link"));
    cx.set_attribute(link, "rel", "stylesheet");
    cx.set_attribute(link, "href", "a.css");
    cx.append_child(body, link).unwrap();
    link
}

/// The sheet of `css` at `url`.
fn contents(url: &str, css: &str) -> Arc<StyleSheetContents> {
    let context = css::UrlContext::new(url.parse().unwrap(), url);
    Arc::new(StyleSheetContents::parse(css, Some(context)))
}

/// Whether what `document` lists to be looked at is `owners`, taken.
fn listed<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, owners: &[NodeRef<'gc>]) -> bool {
    let document = cx.document_of(body);
    assert_eq!(cx.has_sheets_to_load(document), !owners.is_empty());
    let taken = cx.take_sheets_to_load(document);
    assert!(!cx.has_sheets_to_load(document), "taken");
    taken.len() == owners.len()
        && taken
            .iter()
            .zip(owners)
            .all(|(taken, owner)| Gc::ptr_eq(taken.node, *owner))
}

/// `import` of `owner`'s sheet sent as `request_id`, blocking what the
/// document has.
fn send<'gc>(cx: &Cx<'_, 'gc>, owner: NodeRef<'gc>, request_id: u64, import: &PendingImport) {
    cx.sheet_sent(
        owner,
        request_id,
        SentSheet {
            owner: cx.node_id(owner),
            import: Some(SentImport {
                place: import.place.clone(),
                charset: None,
            }),
            document: cx.node_id(cx.document_of(owner)),
            url: import.url.as_ref().unwrap().to_string(),
            blocks_render: true,
            blocks_scripts: true,
            metadata: Default::default(),
            integrity: String::new(),
            request: None,
        },
    );
}

/// The URLs of what `owner`'s sheet asks for now, each sent, numbered from
/// `first`.
fn ask<'gc>(cx: &Cx<'_, 'gc>, owner: NodeRef<'gc>, first: u64) -> Vec<String> {
    (first..)
        .zip(cx.take_imports_to_load(owner))
        .map(|(request_id, import)| {
            send(cx, owner, request_id, &import);
            import.url.unwrap().to_string()
        })
        .collect()
}

/// The response of the request numbered `request_id`: `sheet`.
fn come(cx: &Cx<'_, '_>, request_id: u64, sheet: &ImportedSheet) {
    let (sent, owner) = cx.take_sent_sheets(request_id).pop().expect("sent");
    cx.import_came(owner.unwrap(), &sent.import.unwrap().place, sheet);
}

/// The events queued at elements, taken, and how many tasks of `<style>`s'
/// `load`s.
fn queued<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>) -> (Vec<dom::NameId>, usize) {
    let window = cx.window_of(cx.document_of(body)).unwrap();
    let mut events = Vec::new();
    let mut loads = 0;
    for (_, kind, _) in crate::run::take_element_tasks(cx, &[cx.window_context(window)]) {
        match kind {
            ElementTaskKind::Fire(event) => events.push(event),
            ElementTaskKind::StyleLoads => loads += 1,
            _ => {}
        }
    }
    (events, loads)
}

/// Checks that the `<style>`s whose `load` is to fire, taken, are `styles`.
fn loaded<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, styles: &[NodeRef<'gc>]) {
    let taken = cx.take_loaded_styles(cx.document_of(body));
    let ids = |nodes: &[NodeRef<'gc>]| -> Vec<NodeId> {
        nodes.iter().map(|&node| cx.node_id(node)).collect()
    };
    assert_eq!(ids(&taken), ids(styles));
}

/// A `load` listener at `node`.
fn hear<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>, capture: bool) {
    let flags = ListenerFlags {
        capture,
        ..ListenerFlags::default()
    };
    cx.add_listener(TargetRef::Node(node), LOAD, flags);
}

fn unwanted(cx: &Cx<'_, '_>) -> Vec<u64> {
    let mut taken = cx.take_unwanted_loads(|_| true).requests;
    taken.sort_unstable();
    taken
}

/// What may have a sheet to ask for is looked at once it comes or changes,
/// whatever style made of it meanwhile: `<link>`s of stylesheets, and
/// `<style>`s whose text may have an `@import`.
#[test]
fn what_may_have_a_sheet_to_load_is_listed_as_it_comes() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        assert!(listed(cx, body, &[]));

        let first = link(cx, body);
        let icon = cx.create_element(document, QualName::html("link"));
        cx.set_attribute(icon, "rel", "icon");
        cx.set_attribute(icon, "href", "a.css");
        cx.append_child(body, icon).unwrap();
        let importing = style(cx, body, "@import 'a.css';");
        style(cx, body, "p {}");
        let second = link(cx, body);
        cx.set_attribute(first, "media", "print");
        cx.clear_style_flags(document);
        assert!(
            listed(cx, body, &[first, importing, second]),
            "each once, in the order they came"
        );

        // What makes a `<link>` one of a stylesheet, and a `<style>`'s text.
        cx.set_attribute(icon, "rel", "stylesheet");
        let changed = style(cx, body, "p {}");
        let text = cx.first_child(changed).unwrap();
        cx.set_data(text, "@import 'b.css'; p {}");
        assert!(listed(cx, body, &[icon, changed]));
        cx.set_attribute(changed, "type", "text/plain");
        assert!(listed(cx, body, &[]));
        cx.remove_attribute(changed, "type");
        assert!(listed(cx, body, &[changed]));

        // In a shadow tree too; not one in no document, gone again or in
        // another by the time it is looked at.
        let host = cx.create_element(document, QualName::html("div"));
        cx.append_child(body, host).unwrap();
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
        let inside = link(cx, shadow);
        let gone = link(cx, body);
        cx.remove(gone);
        let moved = style(cx, body, "@import 'c.css';");
        let elsewhere = page(cx);
        cx.adopt_node(moved, cx.document_of(elsewhere));
        cx.append_child(elsewhere, moved).unwrap();
        detached(cx, body, "@import 'd.css';");
        assert!(listed(cx, body, &[inside]));
        assert!(listed(cx, elsewhere, &[moved]));

        // No window shows it: its sheets aren't fetched.
        let windowless = cx.create_document(true);
        let html = cx.create_element(windowless, QualName::html("html"));
        cx.append_child(windowless, html).unwrap();
        link(cx, html);
        style(cx, html, "@import 'e.css';");
        assert!(listed(cx, html, &[]));
    });
}

/// `load` at the `<style>`s with nothing to wait for: in one task for all
/// that came before it, however often each changed; none if nothing could
/// hear it, nor at one of another type or an SVG one.
#[test]
fn styles_with_no_imports_load_in_one_task() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let first = style(cx, body, "p {}");
        assert_eq!(queued(cx, body), (vec![], 1));
        loaded(cx, body, &[]);

        // One that doesn't capture, and isn't at a `<style>`, hears none.
        hear(cx, body, false);
        cx.set_data(cx.first_child(first).unwrap(), "q {}");
        assert_eq!(queued(cx, body), (vec![], 1));
        loaded(cx, body, &[]);

        hear(cx, first, false);
        cx.set_data(cx.first_child(first).unwrap(), "p {}");
        cx.set_data(cx.first_child(first).unwrap(), "p { color: red }");
        let second = style(cx, body, "");
        let plain = detached(cx, body, "p {}");
        cx.set_attribute(plain, "type", "text/plain");
        cx.append_child(body, plain).unwrap();
        let svg = cx.create_element(
            document,
            QualName {
                namespace: Some(SVG),
                prefix: None,
                local: "style",
            },
        );
        cx.append_child(body, svg).unwrap();
        // Its changes after the first are looked at once, for `@import`s.
        assert!(listed(cx, body, &[first]));
        assert!(cx.take_imports_to_load(first).is_empty());
        assert_eq!(queued(cx, body), (vec![], 1));
        loaded(cx, body, &[first, second]);
        assert_eq!(queued(cx, body), (vec![], 0));

        // Again once it changes after that.
        cx.set_data(cx.first_child(first).unwrap(), "p {}");
        assert_eq!(queued(cx, body), (vec![], 1));
        loaded(cx, body, &[first]);

        // One listed as its text may have had an `@import`, which it hasn't.
        let none = style(cx, body, "/* @import */ p {}");
        assert_eq!(queued(cx, body), (vec![], 0));
        assert!(listed(cx, body, &[none]));
        assert!(cx.take_imports_to_load(none).is_empty());
        assert_eq!(queued(cx, body), (vec![], 1));
        loaded(cx, body, &[none]);
        assert_eq!(cx.take_imports_event(none), None);
    });
    // A capturing one hears it from anywhere above.
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        hear(cx, cx.document_of(body), true);
        style(cx, body, "p {}");
        assert_eq!(cx.take_loaded_styles(cx.document_of(body)).len(), 1);
    });
}

/// Each `@import` is asked for once, and what a sheet that came imports;
/// the element's event comes when all have.
#[test]
fn an_elements_event_waits_for_all_it_imports() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let css = "@import 'a.css'; @import 'b.css'; p {}";
        let style = style(cx, body, css);
        assert!(listed(cx, body, &[style]));
        assert_eq!(
            ask(cx, style, 1),
            ["https://example.test/a.css", "https://example.test/b.css"]
        );
        assert!(ask(cx, style, 9).is_empty(), "asked for");
        cx.queue_imports_event(style);
        assert_eq!(queued(cx, body), (vec![], 0));

        let nested = contents("https://example.test/x/a.css", "@import 'c.css';");
        come(cx, 1, &ImportedSheet::Loaded(nested));
        assert!(listed(cx, body, &[style]));
        assert_eq!(ask(cx, style, 3), ["https://example.test/x/c.css"]);
        come(
            cx,
            2,
            &ImportedSheet::Loaded(contents("https://example.test/b.css", "q {}")),
        );
        assert!(listed(cx, body, &[]), "it imports nothing");
        assert_eq!(cx.take_imports_event(style), None);
        come(
            cx,
            3,
            &ImportedSheet::Loaded(contents("https://example.test/x/c.css", "")),
        );
        assert_eq!(cx.take_imports_event(style), Some(LOAD));
        assert_eq!(cx.take_imports_event(style), None, "once");

        // Any that failed, at any depth.
        for (failed, event) in [(1, ERROR), (2, ERROR), (3, LOAD)] {
            let style = self::style(cx, body, "@import 'd.css';");
            ask(cx, style, 1);
            let sheet = |request_id, css| {
                if failed == request_id {
                    ImportedSheet::failed()
                } else {
                    ImportedSheet::Loaded(contents("https://example.test/d.css", css))
                }
            };
            come(cx, 1, &sheet(1, "@import 'e.css';"));
            if failed != 1 {
                ask(cx, style, 2);
                come(cx, 2, &sheet(2, ""));
            }
            assert_eq!(cx.take_imports_event(style), Some(event));
            cx.remove(style);
        }
    });
}

/// What is never fetched: one that would import a sheet it is in, which is
/// no failure, and one whose URL doesn't parse, which is. The event is
/// queued then, unless a response that was for the element is being handled.
#[test]
fn what_is_never_fetched_is_settled_at_once() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let itself = style(cx, body, "@import ''; @import 'https://example.test/#a';");
        assert!(ask(cx, itself, 1).is_empty());
        cx.set_answered_sheets([cx.node_id(itself)].into());
        cx.queue_imports_event(itself);
        assert_eq!(queued(cx, body), (vec![], 0));
        cx.set_answered_sheets(Default::default());
        cx.queue_imports_event(itself);
        assert_eq!(queued(cx, body), (vec![LOAD], 0));
        assert!(cx.take_failed_loads(document).is_empty());

        let broken = style(cx, body, "@import 'http://['; @import 'a.css';");
        assert_eq!(ask(cx, broken, 1), ["https://example.test/a.css"]);
        assert_eq!(cx.take_failed_loads(document), ["http://["]);
        come(
            cx,
            1,
            &ImportedSheet::Loaded(contents("https://example.test/a.css", "")),
        );
        cx.queue_imports_event(broken);
        assert_eq!(queued(cx, body), (vec![ERROR], 0));

        // An SVG `<style>` gets `error`, no `load` (as in Blink).
        for (css, event) in [
            ("@import '';", vec![]),
            ("@import 'http://[';", vec![ERROR]),
        ] {
            let svg = cx.create_element(
                document,
                QualName {
                    namespace: Some(SVG),
                    prefix: None,
                    local: "style",
                },
            );
            cx.append_child(svg, cx.create_text(document, css)).unwrap();
            cx.append_child(body, svg).unwrap();
            assert!(ask(cx, svg, 1).is_empty());
            cx.queue_imports_event(svg);
            assert_eq!(queued(cx, body), (event, 0));
        }
    });
}

/// An `@import` still loading is wanted while it is in its element's
/// sheet: not once that is out of its document or of other text, or the
/// rule is deleted; back within the task, it is.
#[test]
fn an_import_is_unwanted_once_it_is_gone() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let style = style(cx, body, "@import 'a.css'; @import 'b.css';");
        ask(cx, style, 1);
        assert!(unwanted(cx).is_empty());
        cx.remove(style);
        assert!(!cx.sheets_block_scripts(document));
        cx.append_child(body, style).unwrap();
        assert!(cx.sheets_block_scripts(document));
        assert!(ask(cx, style, 9).is_empty(), "the same text's");
        assert!(unwanted(cx).is_empty(), "back within the task");

        // One rule gone: the other's sheet is what is left to wait for.
        let sheet = cx.owner_sheet(style).unwrap();
        delete(cx, sheet, 0);
        assert_eq!(unwanted(cx), [1]);
        assert_eq!(queued(cx, body), (vec![], 0));
        delete(cx, sheet, 0);
        assert_eq!(unwanted(cx), [2]);
        assert_eq!(queued(cx, body), (vec![LOAD], 0), "none left");
        assert!(!cx.has_load_requests(document));

        // Another text: its own event, not the old one's.
        cx.set_data(cx.first_child(style).unwrap(), "@import 'c.css';");
        ask(cx, style, 3);
        cx.set_data(cx.first_child(style).unwrap(), "p {}");
        assert_eq!(unwanted(cx), [3]);
        assert_eq!(queued(cx, body), (vec![], 1));

        cx.set_data(cx.first_child(style).unwrap(), "@import 'd.css';");
        ask(cx, style, 4);
        cx.remove(style);
        assert_eq!(unwanted(cx), [4]);
        assert_eq!(queued(cx, body), (vec![], 0), "it is gone");
    });
}

/// `css` put in `sheet` at `index` (`insertRule`).
fn insert<'gc>(cx: &Cx<'_, 'gc>, sheet: Gc<'gc, CssStyleSheet>, css: &str, index: usize) {
    let edited = cx.style_sheet_contents(sheet).insert_rule(css, index);
    let edited = Rules::Sheet(edited.unwrap());
    cx.css_rule_inserted(RuleParent::Sheet(sheet), edited, index);
}

/// `sheet`'s rule at `index` taken out (`deleteRule`).
fn delete<'gc>(cx: &Cx<'_, 'gc>, sheet: Gc<'gc, CssStyleSheet>, index: usize) {
    let without = cx.style_sheet_contents(sheet).delete_rule(index).unwrap();
    cx.css_rule_deleted(RuleParent::Sheet(sheet), Rules::Sheet(without), index);
}

/// An `@import` that script puts in an element's sheet, or in one that
/// imports, is asked for as those written in it are, and the element has
/// its event again once it came (as in Blink). None is for one put in where
/// no element's sheet is, or gone again by the time it is looked at.
#[test]
fn an_import_script_puts_in_is_asked_for() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let style = style(cx, body, "p {}");
        let sheet = cx.owner_sheet(style).unwrap();
        assert_eq!(queued(cx, body), (vec![], 1), "its text's");
        loaded(cx, body, &[]);

        insert(cx, sheet, "q {}", 0);
        insert(cx, sheet, "@import 'no.css' supports(not (top: 0));", 0);
        assert!(listed(cx, body, &[]), "nothing to ask for");
        insert(cx, sheet, "@import 'a.css';", 0);
        assert!(listed(cx, body, &[style]));
        assert_eq!(ask(cx, style, 1), ["https://example.test/a.css"]);
        let a = contents("https://example.test/x/a.css", "a {}");
        come(cx, 1, &ImportedSheet::Loaded(a));
        assert_eq!(cx.take_imports_event(style), Some(LOAD));

        // In the imported sheet: its URL against that one's.
        let rule = cx.rule_at(RuleParent::Sheet(sheet), 0).unwrap();
        let imported = cx.imported_sheet(rule).unwrap();
        insert(cx, imported, "@import 'b.css';", 0);
        assert!(listed(cx, body, &[style]));
        assert_eq!(ask(cx, style, 2), ["https://example.test/x/b.css"]);
        come(cx, 2, &ImportedSheet::failed());
        assert_eq!(cx.take_imports_event(style), Some(ERROR));

        // Taken out again before it is looked at: there is no event of it.
        insert(cx, sheet, "@import 'c.css';", 0);
        delete(cx, sheet, 0);
        assert!(listed(cx, body, &[style]));
        assert!(ask(cx, style, 3).is_empty());
        cx.queue_imports_event(style);
        assert_eq!(queued(cx, body), (vec![], 0));

        // The `@import` it came by gone, or its element.
        delete(cx, sheet, 0);
        insert(cx, imported, "@import 'd.css';", 0);
        assert!(listed(cx, body, &[]));
        cx.remove(style);
        insert(cx, sheet, "@import 'e.css';", 0);
        cx.append_child(body, link(cx, body)).unwrap();
        assert!(
            !cx.take_sheets_to_load(cx.document_of(body))
                .iter()
                .any(|owner| Gc::ptr_eq(owner.node, style))
        );

        // Its text's, all taken out by script before it is looked at: it
        // has loaded.
        let emptied = self::style(cx, body, "@import 'f.css';");
        delete(cx, cx.owner_sheet(emptied).unwrap(), 0);
        assert!(ask(cx, emptied, 4).is_empty());
        assert_eq!(queued(cx, body), (vec![], 1));
    });
}

/// A `<link>`'s sheet's: asked for once it came. Taken out of its document
/// and put back, the `<link>` has what came already, and asks for the rest
/// again, not for its own.
#[test]
fn a_link_keeps_what_its_sheet_imported() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let body = page(cx);
        let link = link(cx, body);
        assert!(listed(cx, body, &[link]));
        cx.set_sheet_requested(link);
        let url = "https://example.test/a.css";
        cx.set_link_sheet(
            link,
            contents(
                url,
                "@import 'b.css'; @import 'c.css'; @import 'a.css'; p {}",
            ),
            url,
            true,
        );
        assert!(listed(cx, body, &[link]));
        assert_eq!(
            ask(cx, link, 1),
            ["https://example.test/b.css", "https://example.test/c.css"]
        );
        come(
            cx,
            1,
            &ImportedSheet::Loaded(contents("https://example.test/b.css", "b {}")),
        );
        cx.remove(link);
        assert_eq!(unwanted(cx), [2]);
        assert!(cx.sheet_requested(link), "its own isn't asked for again");
        cx.append_child(body, link).unwrap();
        assert!(listed(cx, body, &[link]));
        assert_eq!(ask(cx, link, 3), ["https://example.test/c.css"]);
        // Script's edit is of that sheet alone; what comes, of both.
        let sheet = cx.owner_sheet(link).unwrap();
        delete(cx, sheet, 3);
        come(
            cx,
            3,
            &ImportedSheet::Loaded(contents("https://example.test/c.css", "c {}")),
        );
        assert_eq!(cx.take_imports_event(link), Some(LOAD));
        cx.remove(link);
        cx.append_child(body, link).unwrap();
        let back = cx.style_sheet_contents(cx.owner_sheet(link).unwrap());
        assert_eq!(back.rules().len(), 4);
        let loaded: Vec<usize> = css::imports_of(back.rules())
            .map(|(_, import)| import.rules().len())
            .collect();
        assert_eq!(loaded, [1, 1, 0]);
        assert!(listed(cx, body, &[link]));
        assert!(ask(cx, link, 9).is_empty());
        cx.queue_imports_event(link);
        assert_eq!(queued(cx, body), (vec![], 0), "it loaded before");

        // A new sheet of it that imports nothing: no event of its imports.
        cx.set_link_sheet(link, contents(url, "p {}"), url, true);
        assert!(listed(cx, body, &[]));
        assert_eq!(cx.take_imports_event(link), None);
    });
}

/// It blocks the parser's scripts as its element's own sheet would.
#[test]
fn an_import_blocks_scripts_while_its_element_is_in_the_document() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let style = style(cx, body, "@import 'a.css';");
        cx.set_script_flags(
            style,
            ScriptFlags {
                parser_inserted: true,
                ..ScriptFlags::default()
            },
        );
        assert!(cx.script_flags(style).parser_inserted);
        assert!(cx.owner_sheet(style).is_some(), "not refused");
        ask(cx, style, 1);
        assert!(cx.sheets_block_scripts(document));
        assert!(cx.render_blocking_sheet_loading(document));
        cx.set_attribute(style, "type", "text/plain");
        assert!(!cx.sheets_block_scripts(document), "no stylesheet");
        cx.remove_attribute(style, "type");
        assert!(cx.sheets_block_scripts(document));
        cx.take_sent_sheets(1).pop().unwrap();
        assert!(!cx.sheets_block_scripts(document));
        assert!(!cx.render_blocking_sheet_loading(document));
    });
}

/// `<style>`s of the same text, which share what it was parsed into, each
/// ask for what it imports, and each have what came for them.
#[test]
fn styles_of_one_text_each_have_their_imports() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let text = "@import 'a.css';";
        let (one, other) = (style(cx, body, text), style(cx, body, text));
        let url = "https://example.test/a.css";
        assert_eq!(ask(cx, one, 1), [url]);
        assert_eq!(ask(cx, other, 2), [url]);
        assert!(ask(cx, one, 3).is_empty() && ask(cx, other, 3).is_empty());

        come(cx, 1, &ImportedSheet::Loaded(contents(url, "p {}")));
        assert_eq!(cx.take_imports_event(one), Some(LOAD));
        assert_eq!(cx.take_imports_event(other), None);
        assert!(unwanted(cx).is_empty(), "the other's still comes");
        come(cx, 2, &ImportedSheet::failed());
        assert_eq!(cx.take_imports_event(other), Some(ERROR));
    });
}

/// Of what `owner`'s sheet is now.
fn contents_of<'gc>(cx: &Cx<'_, 'gc>, owner: NodeRef<'gc>) -> Arc<StyleSheetContents> {
    cx.style_sheet_contents(cx.owner_sheet(owner).unwrap())
        .clone()
}

/// `<style>`s that wait for the same response share their contents after it
/// too, for style to index their rules once: at each of their `@import`s,
/// two of one URL among them, at what those import, and at what is never
/// fetched. One of another text, or edited by script, is of its own, with
/// the same imported sheet, before and after what that imports comes.
#[test]
fn sheets_that_wait_for_one_response_stay_of_one_contents() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let text = "@import 'a.css'; @import ''; @import 'a.css'; @import 'http://['; p {}";
        let (one, other) = (style(cx, body, text), style(cx, body, text));
        let edited = style(cx, body, text);
        let another = style(cx, body, "@import 'a.css'; b {}");
        insert(cx, cx.owner_sheet(edited).unwrap(), "i {}", 4);
        let all = [one, other, edited, another];
        let same = |[a, b]: [_; 2]| Arc::ptr_eq(&contents_of(cx, a), &contents_of(cx, b));
        assert!(same([one, other]) && !same([one, edited]));

        let ask = |request_id: u64, imports: usize| {
            for owner in all {
                for import in cx.take_imports_to_load(owner) {
                    send(cx, owner, request_id, &import);
                }
            }
            let waiting = cx.take_sent_sheets(request_id);
            assert_eq!(waiting.len(), imports);
            waiting
                .into_iter()
                .map(|(sent, owner)| (owner.unwrap(), sent.import.unwrap().place))
                .collect::<Vec<_>>()
        };
        let came = |waiting: Vec<(_, css::ImportPlace)>, sheet: &Arc<StyleSheetContents>| {
            for (owner, place) in waiting {
                cx.import_came(owner, &place, &ImportedSheet::Loaded(sheet.clone()));
            }
        };
        let waiting = ask(1, 7);
        assert!(same([one, other]), "as what isn't fetched is settled");
        let a = contents("https://example.test/a.css", "@import 'c.css'; u {}");
        came(waiting, &a);
        assert!(same([one, other]) && !same([one, edited]) && !same([one, another]));
        assert_eq!(contents_of(cx, one).rules().len(), 5);
        assert_eq!(contents_of(cx, edited).rules().len(), 6);
        let imported = |owner, at: usize| {
            let contents = contents_of(cx, owner);
            contents.rules()[at]
                .as_import()
                .unwrap()
                .contents()
                .cloned()
        };
        for owner in all {
            assert!(imported(owner, 0).is_some_and(|sheet| Arc::ptr_eq(&sheet, &a)));
        }
        assert!(imported(one, 2).is_some_and(|sheet| Arc::ptr_eq(&sheet, &a)));
        // Each is to be looked at for what that imports.
        assert!(listed(cx, body, &all));

        // At each of an owner's two places too, both then of the same.
        let waiting = ask(2, 7);
        let c = contents("https://example.test/c.css", "s {}");
        came(waiting, &c);
        assert!(same([one, other]));
        let a = imported(one, 0).unwrap();
        assert_eq!(a.rules()[0].as_import().unwrap().rules().len(), 1);
        assert!(imported(one, 2).is_some_and(|sheet| Arc::ptr_eq(&sheet, &a)));
        for owner in all {
            assert!(imported(owner, 0).is_some_and(|sheet| Arc::ptr_eq(&sheet, &a)));
            // All but `another` have one whose URL doesn't parse.
            let event = if Gc::ptr_eq(owner, another) {
                LOAD
            } else {
                ERROR
            };
            assert_eq!(cx.take_imports_event(owner), Some(event));
        }
    });
}

/// `<style>`s of the same text put in one after another, each once the one
/// before has all it imports, are of the same contents as it then: style
/// indexes their rules once.
#[test]
fn sheets_given_the_same_one_after_another_are_of_one_contents() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let a = contents("https://example.test/a.css", "@import 'b.css'; u {}");
        let b = contents("https://example.test/b.css", "s {}");
        let add = |text: &str| {
            let style = style(cx, body, text);
            for sheet in [&a, &b] {
                for import in cx.take_imports_to_load(style) {
                    cx.import_came(style, &import.place, &ImportedSheet::Loaded(sheet.clone()));
                }
            }
            contents_of(cx, style)
        };
        let text = "@import 'a.css'; @import 'http://['; p {}";
        let first = add(text);
        assert!(!first.has_pending_imports());
        for _ in 0..3 {
            assert!(Arc::ptr_eq(&first, &add(text)));
        }
        let other = add("@import 'a.css'; b {}");
        let imported = |contents: &StyleSheetContents| {
            let import = contents.rules()[0].as_import().unwrap();
            import.contents().unwrap().clone()
        };
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(Arc::ptr_eq(&imported(&first), &imported(&other)));
    });
}
