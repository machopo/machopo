//! Style sheets from script: `new CSSStyleSheet(options)`, its members
//! (the legacy ones too), `replaceSync`, `replace`'s promise, `disabled`;
//! `cssRules` and its rules (the same objects, keeping their expandos
//! through GC; `CSSStyleRule` under `CSSGroupingRule`, and
//! `CSSNestedDeclarations` under `CSSRule`), the errors as `DOMException`s, a rule's `style` with
//! `[PutForwards=cssText]`, group rules and `MediaList`s, `@keyframes`;
//! `adoptedStyleSheets`, an observable array (an array, the same one each
//! time, changed in place through `push`, an index, `length`, `splice`,
//! assigned a sequence), taking only the document's own constructed
//! sheets; a `<style>`'s and a `<link>`'s `sheet` and a tree scope's
//! `styleSheets`, as Chrome has them; `CSSImportRule` and the sheet it
//! imported, whose loading the test does itself.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine};

use crate::env::Env;

fn page() -> Env {
    let mut env = Env::window("about:blank");
    env.eval(
        "var html = document.documentElement || document.appendChild(document.createElement('html')); \
         var host = html.appendChild(document.createElement('div')); \
         var root = host.attachShadow({ mode: 'open' }); \
         var a = new CSSStyleSheet(); var b = new CSSStyleSheet({ disabled: true, media: 'print' }); 0",
    );
    env
}

fn check(env: &mut Env, cases: &[(&str, &str)]) {
    for (script, expected) in cases {
        assert_eq!(env.eval(script), *expected, "{script}");
    }
}

#[test]
fn a_constructed_sheet_replaces_its_rules() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "[a instanceof CSSStyleSheet, a instanceof StyleSheet, a.disabled, b.disabled, \
                  Object.getPrototypeOf(CSSStyleSheet.prototype) === StyleSheet.prototype].join()",
                "true,true,false,true,true",
            ),
            (
                "a.disabled = true; b.disabled = false; [a.disabled, b.disabled].join()",
                "true,false",
            ),
            ("String(a.replaceSync('p { color: red }'))", "undefined"),
            (
                "var replaced; var promise = a.replace('i {}'); promise.then(s => { replaced = s === a; }); \
                 promise instanceof Promise",
                "true",
            ),
        ],
    );
    env.checkpoint();
    check(&mut env, &[("String(replaced)", "true")]);
    // `this` of another interface.
    check(
        &mut env,
        &[(
            "try { CSSStyleSheet.prototype.replaceSync.call(document, ''); 'no' } catch (e) { e.name }",
            "TypeError",
        )],
    );
}

#[test]
fn adopted_style_sheets_is_an_observable_array() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var list = document.adoptedStyleSheets; \
                 [Array.isArray(list), list === document.adoptedStyleSheets, list.length].join()",
                "true,true,0",
            ),
            (
                "list.push(a, b); [list.length, list[0] === a, list[1] === b].join()",
                "2,true,true",
            ),
            ("list[0] = b; [list.length, list[0] === b].join()", "2,true"),
            ("list.length = 1; [list.length, list[1]].join()", "1,"),
            ("list.pop() === b && list.length", "0"),
            (
                "document.adoptedStyleSheets = [a, b, a]; [list.length, list[2] === a].join()",
                "3,true",
            ),
            (
                "document.adoptedStyleSheets = [b]; [list.length, list[0] === b].join()",
                "1,true",
            ),
            (
                "[Reflect.set(list, 'length', 5), Reflect.set(list, 2, a), list.length, \
                  Reflect.preventExtensions(list)].join()",
                "false,false,1,false",
            ),
            ("document.adoptedStyleSheets = [a, b, a]; list.length", "3"),
            (
                "list.splice(1, 1); [list.length, list[0] === a, list[1] === a].join()",
                "2,true,true",
            ),
            (
                "[Object.keys(list).join(), 'length' in list, 2 in list].join()",
                "0,1,true,false",
            ),
            ("list.length = 0; list.length", "0"),
            // Each tree scope its own.
            (
                "root.adoptedStyleSheets.push(b); [root.adoptedStyleSheets.length, list.length].join()",
                "1,0",
            ),
            // Its backing list's operations aren't members.
            (
                "['setAdoptedStyleSheet' in document, 'deleteAdoptedStyleSheet' in root].join()",
                "false,false",
            ),
        ],
    );
}

/// A shadow root's adopted sheets go when its host moves to another
/// document (the same array, emptied), but not into or out of a
/// `<template>`'s contents (its document's template document), nested
/// ones too.
#[test]
fn a_shadow_roots_adopted_sheets_and_adoption() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "root.adoptedStyleSheets = [a]; var list = root.adoptedStyleSheets; \
                 var t = html.appendChild(document.createElement('template')); \
                 var inner = t.content.appendChild(document.createElement('template')); \
                 t.content.append(host); var one = root.adoptedStyleSheets.length; \
                 html.append(host); var two = root.adoptedStyleSheets.length; \
                 inner.content.append(host); var three = root.adoptedStyleSheets.length; \
                 html.append(host); [one, two, three, root.adoptedStyleSheets.length, \
                 host.ownerDocument === document].join()",
                "1,1,1,1,true",
            ),
            (
                "var other = document.implementation.createHTMLDocument(''); other.body.append(host); \
                 [root.adoptedStyleSheets.length, list === root.adoptedStyleSheets].join()",
                "0,true",
            ),
        ],
    );
}

#[test]
fn adopted_style_sheets_takes_the_documents_own_sheets() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "try { document.adoptedStyleSheets.push(document); 'no' } catch (e) { e.name }",
                "TypeError",
            ),
            (
                "try { document.adoptedStyleSheets = [a, 1]; 'no' } catch (e) { e.name }",
                "TypeError",
            ),
            ("document.adoptedStyleSheets.length", "0"),
            (
                "var other = document.implementation.createHTMLDocument(''); \
                 try { other.adoptedStyleSheets.push(a); 'no' } catch (e) { e.name }",
                "NotAllowedError",
            ),
            (
                "try { Object.preventExtensions(document.adoptedStyleSheets); 'no' } catch (e) { e.name }",
                "TypeError",
            ),
        ],
    );
}

/// A window at `https://example.test/` whose document has `<html>`, as the
/// renderer makes one; `report(value)` gives what a test reads.
struct Page {
    document: dom::NodeRoot,
    engine: crate::TestEngine,
}

impl Page {
    fn new() -> Self {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let document = engine
            .create_window(engine.top_frame(), "https://example.test/", Instant::now())
            .expect("a window");
        let mut page = Self { document, engine };
        page.eval("document.appendChild(document.createElement('html')); 0");
        page
    }

    /// `source`'s completion value as a string (a global script's: its
    /// `var`s stay), or the name of what it throws, `!` first; then a
    /// microtask checkpoint.
    fn eval(&mut self, source: &str) -> String {
        let source = format!(
            "testRunner.reportHarnessResults((() => {{ try {{ return String((0, eval)({source:?})); }} \
             catch (e) {{ return '!' + e.name; }} }})())"
        );
        self.engine.run_classic_script(
            self.engine.top_frame(),
            &ClassicScript {
                source: &source,
                url: "https://example.test/",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
                nonce: "",
                parser_inserted: false,
            },
        );
        self.engine.perform_microtask_checkpoint();
        self.engine.take_harness_results().expect("reported")
    }

    fn check(&mut self, cases: &[(&str, &str)]) {
        for (script, expected) in cases {
            assert_eq!(self.eval(script), *expected, "{script}");
        }
    }

    /// `css` as the loaded sheet of the `<link>` whose id is `id`, from
    /// `href`, origin-clean or not.
    fn give_link_sheet(&mut self, id: &str, css: &str, href: &str, origin_clean: bool) {
        let document = &self.document;
        self.engine.dom_mut().mutate(|cx| {
            let link = cx.element_by_id(document.get(cx.gc), id).expect("the link");
            let contents = std::sync::Arc::new(css::StyleSheetContents::parse(css, None));
            cx.set_link_sheet(link, contents, href, origin_clean);
        });
    }

    /// `css`, from `url`, as the sheet of the `@import` at `path` of the
    /// sheet of the element whose id is `id`: an index in each sheet on the
    /// way.
    fn give_import(&mut self, id: &str, path: &[usize], css: &str, url: &str, origin_clean: bool) {
        let document = &self.document;
        self.engine.dom_mut().mutate(|cx| {
            let owner = cx
                .element_by_id(document.get(cx.gc), id)
                .expect("the owner");
            let sheet = cx.owner_sheet(owner).expect("its sheet");
            let (last, outer) = path.split_last().expect("an @import's path");
            let mut rules = cx.style_sheet_contents(sheet).rules();
            for &index in outer {
                rules = rules[index].as_import().expect("an @import").rules();
            }
            let prelude = rules[*last]
                .as_import()
                .expect("an @import")
                .prelude
                .clone();
            let context =
                css::UrlContext::new(url.parse().unwrap(), url).with_origin_clean(origin_clean);
            let contents = std::sync::Arc::new(css::StyleSheetContents::parse(css, Some(context)));
            assert!(cx.set_imported_sheet(sheet, &prelude, &css::ImportedSheet::Loaded(contents)));
        });
    }
}

#[test]
fn a_constructed_sheets_members() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet({ disabled: true, media: 'screen' }); \
                 [sheet.type, sheet.href, sheet.ownerNode, sheet.parentStyleSheet, sheet.title, \
                  sheet.ownerRule, sheet.disabled, sheet.cssRules.length, sheet.media.mediaText].join()",
                "text/css,,,,,,true,0,screen",
            ),
            // The legacy members, as Chrome's: `rules` is `cssRules`,
            // `addRule` returns -1.
            (
                "[sheet.rules === sheet.cssRules, sheet.addRule('.x', 'color: red'), \
                  sheet.cssRules[0].cssText, sheet.addRule('.y'), sheet.cssRules[1].cssText, \
                  sheet.addRule('.z', '', 0), sheet.cssRules[0].cssText, \
                  (sheet.removeRule(), sheet.cssRules[0].cssText), sheet.addRule()].join(' | ')",
                "true | -1 | .x { color: red; } | -1 | .y { } | -1 | .z { } | .x { color: red; } | -1",
            ),
            ("sheet.cssRules[2].cssText", "undefined { }"),
            (
                "[CSSStyleSheet.length, CSSStyleSheet.prototype.insertRule.length, String(sheet)].join()",
                "0,1,[object CSSStyleSheet]",
            ),
            (
                "try { new CSSStyleSheet({ baseURL: 'https://[' }); 'no' } catch (e) { e.name }",
                "NotAllowedError",
            ),
        ],
    );
}

#[test]
fn css_rules_and_their_rules() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet(); \
                 sheet.replaceSync('.a { color: red } @page { margin: 0 } .c {}'); \
                 var rules = sheet.cssRules; rules.mark = 'kept'; \
                 var a = rules[0]; a.mark = 'kept'; a.style.mark = 'kept'; \
                 [rules === sheet.cssRules, rules.length, rules.item(1).selectorText, \
                  rules[2], rules.item(2), String(rules[0])].join()",
                "true,2,.c,,,[object CSSStyleRule]",
            ),
            (
                "[a instanceof CSSStyleRule, a instanceof CSSRule, \
                  Object.getPrototypeOf(CSSStyleRule.prototype) === CSSGroupingRule.prototype, \
                  a instanceof CSSGroupingRule, 'insertRule' in a, 'cssRules' in a].join()",
                "true,true,true,true,true,true",
            ),
            (
                "[a.type, CSSRule.STYLE_RULE, a.STYLE_RULE, CSSRule.KEYFRAMES_RULE, \
                  a.parentStyleSheet === sheet, a.parentRule, a.style.parentRule === a, \
                  a.cssText, document.body ? 1 : 0].join()",
                "1,1,1,7,true,,true,.a { color: red; },0",
            ),
        ],
    );
    env.full_gc();
    env.full_gc();
    check(
        &mut env,
        &[(
            "[sheet.cssRules.mark, sheet.cssRules[0].mark, sheet.cssRules[0].style.mark, \
              sheet.cssRules[0] === a].join()",
            "kept,kept,kept,true",
        )],
    );
}

#[test]
fn editing_rules() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet(); sheet.replaceSync('.a {} .c {}'); \
                 var rules = sheet.cssRules; var a = rules[0]; \
                 a.style = 'margin: 1px'; a.style.backgroundColor = 'blue'; \
                 a.selectorText = 'p > .x'; a.selectorText = '!'; a.cssText = 'ignored {}'; \
                 var index = sheet.insertRule('.new { width: 2px }', 1); \
                 [a.cssText, index, rules.length, rules[1].cssText, rules[2].selectorText, \
                  sheet.insertRule('.first {}'), rules[1] === a].join('|')",
                "p > .x { margin: 1px; background-color: blue; }|1|3|.new { width: 2px; }|.c|0|true",
            ),
            (
                "try { sheet.insertRule('.x {}', 9); 'no' } catch (e) { e.name }",
                "IndexSizeError",
            ),
            (
                "try { sheet.insertRule('@page { margin: 0 }'); 'no' } catch (e) { e.name }",
                "SyntaxError",
            ),
            (
                "try { sheet.insertRule('.x {} .y {}'); 'no' } catch (e) { e.name }",
                "SyntaxError",
            ),
            (
                "try { sheet.deleteRule(9); 'no' } catch (e) { e.name }",
                "IndexSizeError",
            ),
            (
                "sheet.deleteRule(1); \
                 [rules.length, a.parentStyleSheet, a.selectorText, rules[1].selectorText].join()",
                "3,,p > .x,.new",
            ),
            // An edit of a rule taken out is its own.
            (
                "a.style.color = 'red'; [a.cssText, sheet.cssRules.length].join('|')",
                "p > .x { margin: 1px; background-color: blue; color: red; }|3",
            ),
        ],
    );
}

/// Group rules are `CSSGroupingRule`s and `CSSConditionRule`s with their
/// own `cssRules`, and their rules know them; media lists are live,
/// stringify as their text, and take it through the attribute that holds
/// them.
#[test]
fn group_rules_and_media_lists() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet({ media: 'SCREEN' }); \
                 sheet.replaceSync('@media screen { .a {} } @supports (color: red) { .b {} }'); \
                 var media = sheet.cssRules[0]; var supports = sheet.cssRules[1]; \
                 [String(media), String(supports), media.type, supports.type, \
                  CSSRule.SUPPORTS_RULE, media.conditionText, supports.conditionText].join()",
                "[object CSSMediaRule],[object CSSSupportsRule],4,12,12,screen,(color: red)",
            ),
            (
                "[Object.getPrototypeOf(CSSMediaRule.prototype) === CSSConditionRule.prototype, \
                  Object.getPrototypeOf(CSSSupportsRule.prototype) === CSSConditionRule.prototype, \
                  Object.getPrototypeOf(CSSConditionRule.prototype) === CSSGroupingRule.prototype, \
                  Object.getPrototypeOf(CSSGroupingRule.prototype) === CSSRule.prototype, \
                  'media' in supports].join()",
                "true,true,true,true,false",
            ),
            (
                "var inner = media.cssRules[0]; media.insertRule('.c { color: red }', 1); \
                 inner.style.color = 'blue'; \
                 [media.cssRules === media.cssRules, media.cssRules.length, \
                  inner.parentRule === media, inner.parentStyleSheet === sheet, \
                  media.parentRule, JSON.stringify(sheet.cssRules[0].cssText), \
                  sheet.cssRules[0] === media, media.cssRules[0] === inner].join('|')",
                "true|2|true|true||\"@media screen {\\n  .a { color: blue; }\\n  .c { color: red; }\\n}\"|true|true",
            ),
            (
                "try { media.insertRule('.x {}', 9); 'no' } catch (e) { e.name }",
                "IndexSizeError",
            ),
            (
                "try { media.deleteRule(9); 'no' } catch (e) { e.name }",
                "IndexSizeError",
            ),
            (
                "var list = sheet.media; list.appendMedium('print'); var appended = String(list); \
                 sheet.media = 'tv, (color)'; \
                 [appended, list === sheet.media, String(list), list.length, list[1], list.item(5), \
                  list instanceof MediaList].join('|')",
                "screen, print|true|tv, (color)|2|(color)||true",
            ),
            (
                "try { sheet.media.deleteMedium('print'); 'no' } catch (e) { e.name }",
                "NotFoundError",
            ),
            (
                "sheet.media.deleteMedium('tv'); var deleted = sheet.media.mediaText; \
                 media.media = 'print'; sheet.media.mediaText = null; \
                 [deleted, media.conditionText, media.media.length, sheet.media.length, \
                  sheet.cssRules[0] === media].join()",
                "(color),print,1,0,true",
            ),
            // A rule in a group rule taken out: no sheet, nor are its own.
            (
                "media.deleteRule(0); [inner.parentRule === media, inner.parentStyleSheet].join()",
                "false,",
            ),
            (
                "var nested = new CSSStyleSheet(); nested.replaceSync('@media print { @supports (color: red) { .d {} } }'); \
                 var outer = nested.cssRules[0]; var deep = outer.cssRules[0].cssRules[0]; \
                 nested.deleteRule(0); [deep.parentStyleSheet, deep.parentRule.parentRule === outer].join()",
                ",true",
            ),
        ],
    );
}

#[test]
fn keyframes_rules() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet(); \
                 sheet.insertRule('@keyframes cm-blink { 0% {} 50% { opacity: 0 } 100% {} }'); \
                 var keyframes = sheet.cssRules[0]; var half = keyframes.cssRules[1]; \
                 [String(keyframes), String(half), keyframes.type, half.type, keyframes.name, \
                  keyframes.cssRules.length, half.keyText, half.parentRule === keyframes, \
                  keyframes.cssRules === keyframes.cssRules].join()",
                "[object CSSKeyframesRule],[object CSSKeyframeRule],7,8,cm-blink,3,50%,true,true",
            ),
            (
                "[Object.getPrototypeOf(CSSKeyframesRule.prototype) === CSSRule.prototype, \
                  Object.getPrototypeOf(CSSKeyframeRule.prototype) === CSSRule.prototype, \
                  half.style === half.style, half.style.opacity, half.style.parentRule === half, \
                  'insertRule' in keyframes, 'appendRule' in keyframes].join()",
                "true,true,true,0,true,false,true",
            ),
            (
                "half.style.opacity = '1'; half.cssText",
                "50% { opacity: 1; }",
            ),
            (
                "half.style = 'color: red'; half.cssText",
                "50% { color: red; }",
            ),
            (
                "keyframes.name = 'b'; keyframes.appendRule('25% { top: 1px }'); \
                 keyframes.appendRule('nope'); keyframes.findRule('25%').keyText = '30%'; \
                 keyframes.deleteRule('100%'); \
                 [keyframes.length, keyframes[2].keyText, keyframes[3], keyframes.name, \
                  keyframes.findRule('50%') === half, keyframes.findRule('90%'), \
                  sheet.cssRules[0].cssRules[2] === keyframes[2]].join()",
                "3,30%,,b,true,,true",
            ),
            (
                "try { half.keyText = 'x'; 'no' } catch (e) { [e.name, half.keyText].join() }",
                "SyntaxError,50%",
            ),
        ],
    );
}

#[test]
fn layer_rules() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "var sheet = new CSSStyleSheet(); \
                 sheet.replaceSync('@layer a, b.c; @layer a { .x { color: red } } @layer { .y {} }'); \
                 var stmt = sheet.cssRules[0]; var named = sheet.cssRules[1]; var anon = sheet.cssRules[2]; \
                 [String(stmt), String(named), String(anon), stmt.type, named.type, anon.type, \
                  named.name, anon.name, stmt.nameList.join('|'), \
                  Object.isFrozen(stmt.nameList), stmt.nameList === stmt.nameList].join()",
                "[object CSSLayerStatementRule],[object CSSLayerBlockRule],[object CSSLayerBlockRule],\
                 0,0,0,a,,a|b.c,true,true",
            ),
            (
                "[Object.getPrototypeOf(CSSLayerBlockRule.prototype) === CSSGroupingRule.prototype, \
                  Object.getPrototypeOf(CSSLayerStatementRule.prototype) === CSSRule.prototype, \
                  named instanceof CSSGroupingRule, stmt instanceof CSSGroupingRule, \
                  stmt.cssText, JSON.stringify(named.cssText), JSON.stringify(anon.cssText)].join('|')",
                "true|true|true|false|@layer a, b.c;|\"@layer a {\\n  .x { color: red; }\\n}\"|\"@layer {\\n  .y { }\\n}\"",
            ),
            (
                "var child = named.cssRules[0]; \
                 named.insertRule('@layer sub { .z { color: green } }', 1); \
                 var sub = named.cssRules[1]; \
                 [child.parentRule === named, child.parentStyleSheet === sheet, \
                  sub instanceof CSSLayerBlockRule, sub.name, sub.parentRule === named, \
                  named.cssRules.length].join()",
                "true,true,true,sub,true,2",
            ),
            (
                "sheet.insertRule('@layer first, second', 0); \
                 named.deleteRule(0); \
                 [sheet.cssRules[0] instanceof CSSLayerStatementRule, \
                  sheet.cssRules[0].cssText, child.parentRule, child.parentStyleSheet, \
                  named.cssRules.length].join('|')",
                "true|@layer first, second;|||1",
            ),
            (
                "try { sheet.insertRule('@layer;', 0); 'no' } catch (e) { e.name }",
                "SyntaxError",
            ),
            (
                "try { sheet.insertRule('@layer a, b {}', 0); 'no' } catch (e) { e.name }",
                "SyntaxError",
            ),
        ],
    );
}

/// `replace` resolves with the sheet; the rules it took out keep theirs,
/// with no sheet; an element's sheet can't be replaced, nor adopted.
#[test]
fn replace_takes_the_rules_out() {
    let mut env = page();
    check(
        &mut env,
        &[(
            "var sheet = new CSSStyleSheet(); sheet.replaceSync('.a {}'); var old = sheet.cssRules[0]; \
             sheet.replaceSync('.d { margin: 0 }'); \
             [sheet.cssRules.length, sheet.cssRules[0].cssText, old.parentStyleSheet, old.cssText, \
              sheet.cssRules[0] === old].join()",
            "1,.d { margin: 0px; },,.a { },false",
        )],
    );
}

/// A `<style>`'s `sheet` and a tree scope's `styleSheets` (Chrome's):
/// `null` until connected; the same objects while the sheet is the
/// element's (`media` and `title` keep it, and an edit stays); the text
/// changing or the element going makes a new one, the old one with no
/// `ownerNode`; an element's sheet can't be replaced or adopted; adopted
/// sheets and a shadow tree's aren't the document's; an SVG `<style>` has
/// one, a `<style>` of another `type` none.
#[test]
fn element_sheets_and_style_sheets() {
    let mut page = Page::new();
    page.check(&[
        (
            "var s = document.createElement('style'); s.textContent = 'p { color: red } q {}'; s.sheet",
            "null",
        ),
        (
            "document.documentElement.append(s); [s.sheet instanceof CSSStyleSheet, s.sheet === s.sheet, \
             s.sheet.ownerNode === s, s.sheet.href, s.sheet.title, s.sheet.cssRules.length, s.sheet.type, \
             s.sheet.media.mediaText].map(String).join()",
            "true,true,true,null,null,2,text/css,",
        ),
        (
            "var l = document.styleSheets; [l instanceof StyleSheetList, l === document.styleSheets, l.length, \
             l[0] === s.sheet, l.item(0) === s.sheet, l.item(5), l[5], [...l].length].map(String).join()",
            "true,true,1,true,true,null,undefined,1",
        ),
        (
            "var sheet = s.sheet; s.media = 'print'; s.setAttribute('title', 't'); var titled = sheet.title; \
             s.setAttribute('title', ''); [s.sheet === sheet, sheet.media.mediaText, titled, String(sheet.title)].join()",
            "true,print,t,null",
        ),
        (
            "s.sheet.disabled = true; var d = s.disabled; s.disabled = false; [d, s.sheet.disabled].join()",
            "true,false",
        ),
        (
            "var sheet = s.sheet; sheet.insertRule('div {}', 0); var kept = s.sheet.cssRules.length; \
             s.append(' '); [kept, s.sheet === sheet, sheet.ownerNode, s.sheet.cssRules.length, \
             sheet.cssRules.length, s.sheet.media.mediaText].map(String).join()",
            "3,false,null,2,3,print",
        ),
        // A comment child's data changing: the element's children changed
        // steps, a new sheet; a comment outside it, none.
        (
            "var c = s.appendChild(new Comment()); var sheet = s.sheet; c.appendData('x'); var once = s.sheet; \
             var out = document.documentElement.appendChild(new Comment()); out.appendData('y'); out.remove(); \
             [sheet === once, once === s.sheet].join()",
            "false,true",
        ),
        (
            "var sheet = s.sheet; s.remove(); document.documentElement.append(s); \
             [s.sheet === sheet, sheet.ownerNode, s.sheet.ownerNode === s].map(String).join()",
            "false,null,true",
        ),
        (
            "var sheet = s.sheet; s.remove(); [s.sheet, sheet.ownerNode, document.styleSheets.length].map(String).join()",
            "null,null,0",
        ),
        ("document.documentElement.append(s); s.sheet.replaceSync('')", "!NotAllowedError"),
        // A rejected promise.
        (
            "var rejected; s.sheet.replace('').then(null, (e) => { rejected = e.name; }) instanceof Promise",
            "true",
        ),
        ("rejected", "NotAllowedError"),
        ("document.adoptedStyleSheets = [s.sheet]", "!NotAllowedError"),
        (
            "var c = new CSSStyleSheet(); document.adoptedStyleSheets = [c]; \
             [document.styleSheets.length, c.ownerNode, c.href, c.title].map(String).join()",
            "1,null,null,null",
        ),
        (
            "var host = document.createElement('div'); document.documentElement.append(host); \
             var root = host.attachShadow({mode: 'open'}); root.innerHTML = '<style>p {}</style>'; \
             [root.styleSheets.length, root.styleSheets[0].ownerNode === root.firstChild, \
              document.styleSheets.length, root.styleSheets === root.styleSheets].map(String).join()",
            "1,true,1,true",
        ),
        (
            "var svg = document.createElementNS('http://www.w3.org/2000/svg', 'style'); \
             document.documentElement.append(svg); var plain = document.createElement('style'); \
             plain.type = 'text/plain'; document.documentElement.append(plain); \
             [svg.sheet instanceof CSSStyleSheet, String(plain.sheet), document.styleSheets.length, \
              document.styleSheets[1] === svg.sheet].join()",
            "true,null,2,true",
        ),
    ]);
}

/// A `<link>`'s sheet once loaded: its `href` as asked for, the same
/// sheet while it is its, a new one of the same rules once it went and
/// came back; one from another origin without CORS isn't origin-clean;
/// `HTMLLinkElement`'s reflected attributes.
#[test]
fn link_sheets() {
    let mut page = Page::new();
    page.check(&[(
        "var link = document.createElement('link'); link.id = 'l'; link.rel = 'stylesheet'; \
         link.href = 'a.css'; document.documentElement.append(link); \
         [link.sheet, document.styleSheets.length, link instanceof HTMLLinkElement].map(String).join()",
        "null,0,true",
    )]);
    page.give_link_sheet(
        "l",
        "p { color: green }",
        "https://example.test/a.css",
        true,
    );
    page.check(&[
        (
            "var sheet = link.sheet; [sheet.href, sheet.ownerNode === link, sheet.cssRules[0].cssText, \
             document.styleSheets[0] === sheet, link.sheet === sheet].join()",
            "https://example.test/a.css,true,p { color: green; },true,true",
        ),
        (
            "sheet.insertRule('q {}'); link.remove(); document.documentElement.append(link); \
             [link.sheet === sheet, sheet.ownerNode, link.sheet.cssRules.length, link.sheet.href].map(String).join()",
            "false,null,1,https://example.test/a.css",
        ),
        (
            "var before = link.sheet; link.rel = 'icon'; var none = link.sheet; link.rel = 'stylesheet'; \
             [none, link.sheet === before, before.ownerNode].map(String).join()",
            "null,false,null",
        ),
        (
            "link.media = 'print'; link.sheet.media.mediaText",
            "print",
        ),
    ]);
    page.give_link_sheet("l", "p {}", "https://other.test/b.css", false);
    page.check(&[
        ("link.sheet.cssRules", "!SecurityError"),
        ("link.sheet.rules", "!SecurityError"),
        ("link.sheet.insertRule('p {}')", "!SecurityError"),
        ("link.sheet.deleteRule(0)", "!SecurityError"),
        ("link.sheet.addRule('p', '')", "!SecurityError"),
        ("link.sheet.href", "https://other.test/b.css"),
        (
            "link.crossOrigin = 'USE-credentials'; link.as = 'STYLE'; link.relList.add('preload'); \
             [link.crossOrigin, link.as, link.rel, link.href, link.disabled, link.integrity].join()",
            "use-credentials,style,stylesheet preload,https://example.test/a.css,false,",
        ),
        ("link.as = 'nope'; link.as", ""),
        (
            "[link.relList.supports('MODULEPRELOAD'), link.relList.supports('stylesheet'), \
              link.relList.supports('icon')].join()",
            "true,true,false",
        ),
    ]);
}

#[test]
fn nesting_cssom_and_url_arc_sync() {
    let mut page = Page::new();
    page.check(&[
        (
            "var s = new CSSStyleSheet({ baseURL: 'https://example.test/dir/app.css' }); \
             s.replaceSync('.a { color: red; .b { color: blue; } opacity: 0.5; @media all { z-index: 2; } }'); \
             var outer = s.cssRules[0]; \
             var inner = outer.cssRules[0]; \
             var trailing = outer.cssRules[1]; \
             var media = outer.cssRules[2]; \
             var mediaDecl = media.cssRules[0]; \
             [outer instanceof CSSGroupingRule, Object.getPrototypeOf(CSSStyleRule) === CSSGroupingRule, \
              trailing instanceof CSSNestedDeclarations, trailing instanceof CSSRule, \
              trailing.type, trailing.style === trailing.style, \
              inner.selectorText, trailing.cssText, mediaDecl instanceof CSSNestedDeclarations].join()",
            "true,true,true,true,0,true,& .b,opacity: 0.5;,true",
        ),
        (
            "trailing.style = 'opacity: 0.25;'; \
             var afterSet = trailing.cssText; \
             trailing.style = ''; \
             [afterSet, outer.cssRules.length, trailing.cssText, outer.cssText.includes('opacity')].join()",
            "opacity: 0.25;,3,,false",
        ),
        (
            "inner.selectorText = '.renamed'; \
             document.adoptedStyleSheets = [s]; \
             var idx = outer.insertRule('background-image: url(bg.png);', 0); \
             var inserted = outer.cssRules[0]; \
             inserted.style.color = 'green'; \
             [inner.selectorText, idx, inserted instanceof CSSNestedDeclarations, \
              outer.cssRules[0].cssText].join('|')",
            "& .renamed|0|true|background-image: url(\"bg.png\"); color: green;",
        ),
        ("outer.insertRule('@font-face {}')", "!HierarchyRequestError"),
        ("media.insertRule('@font-face {}')", "!HierarchyRequestError"),
        ("outer.insertRule('@layer a, b;')", "!HierarchyRequestError"),
        ("outer.insertRule('bogus: 1;')", "!SyntaxError"),
        ("outer.insertRule('')", "!SyntaxError"),
        ("outer.insertRule('.x {}', 99)", "!IndexSizeError"),
    ]);
    // Verify the owning `StyleSheetContents` actually received `inserted.style.color = 'green'`
    // (if `insertRule` deferred `url()` resolution to `with_rules`, `outer`'s cached `Arc` would go stale).
    let document = &page.document;
    let sheet_css = page.engine.dom_mut().read(|cx| {
        let adopted = cx.adopted_style_sheets(document.get(cx.gc));
        cx.style_sheet_contents(adopted[0]).rules()[0].css_text()
    });
    assert!(
        sheet_css.contains("color: green;"),
        "nested insertRule with url() broke Arc::ptr_eq sync: {sheet_css}"
    );
    page.check(&[("outer.deleteRule(0); outer.cssRules.length", "3")]);
}

#[test]
fn font_face_rule_and_descriptors() {
    let mut env = Page::new();
    env.check(&[
        (
            "var sheet = new CSSStyleSheet({ baseURL: 'https://example.com/dir/page.html' }); \
             sheet.replaceSync('@font-face { font-family: \"Inter\"; src: url(inter.woff2) format(woff2); font-stretch: condensed; } @media all {}'); \
             document.adoptedStyleSheets = [sheet]; \
             var rule = sheet.cssRules[0]; \
             var s = rule.style; \
             rule.mark = 'r'; s.mark = 's'; \
             [String(rule), rule instanceof CSSFontFaceRule, rule instanceof CSSRule, \
              rule instanceof CSSGroupingRule, rule.type, CSSRule.FONT_FACE_RULE, \
              rule.parentStyleSheet === sheet, rule.parentRule, s.parentRule === rule].join('|')",
            "[object CSSFontFaceRule]|true|true|false|5|5|true||true",
        ),
        (
            "[s === rule.style, s instanceof CSSFontFaceDescriptors, s instanceof CSSStyleDeclaration, \
              s instanceof CSSStyleProperties, 'cssFloat' in CSSFontFaceDescriptors.prototype, \
              typeof Object.getOwnPropertyDescriptor(CSSFontFaceDescriptors.prototype, 'fontFamily').get, \
              typeof Object.getOwnPropertyDescriptor(CSSFontFaceDescriptors.prototype, 'src').set].join('|')",
            "true|true|true|false|false|function|function",
        ),
        (
            "s.fontWidth = 'expanded'; \
             s.setProperty('font-display', 'swap'); \
             s.setProperty('font-display', 'block', 'important'); \
             s['unicode-range'] = 'u+0041-005a'; \
             s.color = 'red'; \
             [s.length, s[0], s.item(2), s.fontFamily, s['font-family'], s['FONT-FAMILY'], \
              s.fontStretch, s.fontWidth, s.getPropertyValue('FONT-STRETCH'), \
              s.getPropertyPriority('font-display'), s.fontDisplay, s.unicodeRange, s.color].join('|')",
            "5|font-family|font-stretch|Inter|Inter||expanded|expanded|expanded||swap|U+41-5A|red",
        ),
        (
            "var removed = s.removeProperty('font-display'); \
             s.src = null; \
             s.fontWeight = '900 100'; \
             s.fontStyle = 'oblique 15deg'; \
             [removed, s.src, s.fontDisplay, s.getPropertyValue('font-weight'), s.fontStyle, rule.cssText].join('|')",
            "swap|||900 100|oblique 15deg|@font-face { font-family: Inter; font-stretch: expanded; unicode-range: U+41-5A; font-weight: 900 100; font-style: oblique 15deg; }",
        ),
        (
            "rule.style = 'font-family: Updated; src: url(../fonts/u.woff2) format(\"woff2-variations\");'; \
             rule.style.fontDisplay = 'fallback'; \
             var media = sheet.cssRules[1]; \
             media.insertRule('@font-face { font-family: NestedMedia; src: url(m.woff2); }', 0); \
             [rule.cssText, media.cssRules[0] instanceof CSSFontFaceRule, media.cssRules[0].parentRule === media].join('|')",
            "@font-face { font-family: Updated; src: url(\"../fonts/u.woff2\") format(\"woff2-variations\"); font-display: fallback; }|true|true",
        ),
    ]);
    let (resolved, display) = env.engine.dom_mut().read(|cx| {
        let adopted = cx.adopted_style_sheets(env.document.get(cx.gc));
        let css::CssRule::FontFace(rule) = &cx.style_sheet_contents(adopted[0]).rules()[0] else {
            panic!("expected CSSFontFaceRule");
        };
        let css::FontFaceSource::Url { url, .. } = &rule.src.as_deref().unwrap()[0] else {
            panic!("expected url source");
        };
        (
            url.absolute()
                .map(std::sync::Arc::as_ref)
                .unwrap_or("")
                .to_owned(),
            rule.descriptor_value("font-display"),
        )
    });
    assert_eq!(resolved, "https://example.com/fonts/u.woff2");
    assert_eq!(
        display, "fallback",
        "subsequent edit after font-face set_css_text with relative url() must stay Arc-synced"
    );
    let mut gc_env = Env::window("about:blank");
    gc_env.eval(
        "var sheet = new CSSStyleSheet(); \
         sheet.replaceSync('@font-face { font-family: Kept; src: url(k.woff2); }'); \
         sheet.cssRules[0].mark = 'r'; sheet.cssRules[0].style.mark = 's'; 0",
    );
    gc_env.full_gc();
    gc_env.full_gc();
    check(
        &mut gc_env,
        &[(
            "[sheet.cssRules[0].mark, sheet.cssRules[0].style.mark].join()",
            "r,s",
        )],
    );
}

#[test]
fn container_rule_cssom() {
    let mut env = Page::new();
    env.check(&[
        (
            "[CSS.supports('container-type: size'), CSS.supports('container-type: inline-size'), \
              CSS.supports('container-type: normal'), CSS.supports('container-type: scroll-state'), \
              CSS.supports('container: foo / size'), CSS.supports('width: 10cqw')].join('|')",
            "true|true|true|false|true|true",
        ),
        (
            "var sheet = new CSSStyleSheet(); \
             sheet.replaceSync(\
               '@container Name (width > 300px) { @container \\\\!-inner (inline-size >= 100px) { .a { color: lime; } } } \
                @container (width > 300px), Name (height < 200px) { .b { color: red; } } \
                @container Solo {} \
                @container STYLE(--x: 1) {} \
                @container UNKNOWN(foo) {}'\
             ); \
             var r0 = sheet.cssRules[0]; \
             var r1 = sheet.cssRules[1]; \
             var r2 = sheet.cssRules[2]; \
             var r3 = sheet.cssRules[3]; \
             var r4 = sheet.cssRules[4]; \
             [String(r0), r0 instanceof CSSContainerRule, r0 instanceof CSSConditionRule, \
              r0 instanceof CSSGroupingRule, r0 instanceof CSSRule, r0.type, \
              Object.getPrototypeOf(CSSContainerRule.prototype) === CSSConditionRule.prototype].join('|')",
            "[object CSSContainerRule]|true|true|true|true|0|true",
        ),
        (
            "[r0.conditionText, r0.containerName, r0.containerQuery, \
              r0.conditions === r0.conditions, Object.isFrozen(r0.conditions), \
              r0.conditions.length, r0.conditions[0].name, r0.conditions[0].query].join('|')",
            "Name (width > 300px)|Name|(width > 300px)|true|true|1|Name|(width > 300px)",
        ),
        (
            "[r1.conditionText, r1.containerName, r1.containerQuery, r1.conditions.length, \
              r1.conditions[0].name, r1.conditions[0].query, \
              r1.conditions[1].name, r1.conditions[1].query].join('|')",
            "(width > 300px), Name (height < 200px)|||2||(width > 300px)|Name|(height < 200px)",
        ),
        (
            "[r2.conditionText, r2.containerName, r2.containerQuery, \
              r2.conditions[0].name, r2.conditions[0].query].join('|')",
            "Solo|Solo||Solo|",
        ),
        (
            "[r3.containerName, r3.containerQuery, r3.conditions[0].query, r4.containerQuery].join('|')",
            "|style(--x: 1)|style(--x: 1)|UNKNOWN(foo)",
        ),
        (
            "var inner = r0.cssRules[0]; \
             r0.insertRule('.added { width: 10cqw; }', 1); \
             var inserted = r0.cssRules[1].cssText; \
             r0.deleteRule(1); \
             [inner instanceof CSSContainerRule, inner.parentRule === r0, \
              inner.conditionText, inserted, r0.cssRules.length].join('|')",
            "true|true|\\!-inner (inline-size >= 100px)|.added { width: 10cqw; }|1",
        ),
    ]);

    // `CSSContainerRule` and its cached `conditions` FrozenArray survive GC.
    let mut gc_env = Env::window("about:blank");
    gc_env.eval(
        "var sheet = new CSSStyleSheet(); \
         sheet.replaceSync('@container Card (width > 100px) {}'); \
         var rule = sheet.cssRules[0]; \
         rule.mark = 'kept'; \
         var conds = rule.conditions; 0",
    );
    gc_env.full_gc();
    gc_env.full_gc();
    check(
        &mut gc_env,
        &[(
            "[sheet.cssRules[0].mark, sheet.cssRules[0].conditions === conds, \
              conds[0].name, conds[0].query].join('|')",
            "kept|true|Card|(width > 100px)",
        )],
    );
}

#[test]
fn at_property_and_register_property() {
    let mut env = Page::new();
    env.check(&[
            (
                "var sheet = new CSSStyleSheet(); \
                 sheet.replaceSync(\
                   '@property --valid { initial-value: red; inherits: false; syntax: \"<color> | none\"; } \
                    @property --univ { syntax: \"*\"; inherits: true; } \
                    @property --ws { syntax: \" <color># \"; inherits: false; initial-value: red, blue; } \
                    @property --empty { syntax: \"*\"; inherits: false; initial-value: ; } \
                    @property --tab\\\\9 tab { syntax: \"*\"; inherits: true; } \
                    @property --missing-init { syntax: \"<length>\"; inherits: false; } \
                    @property --bad-em { syntax: \"<length>\"; inherits: false; initial-value: 2em; } \
                    @media all { @property --in-media { syntax: \"<length>\"; inherits: false; initial-value: 4px; } } \
                    .box { color: red; }'\
                 ); \
                 var r0 = sheet.cssRules[0]; \
                 var r1 = sheet.cssRules[1]; \
                 var r2 = sheet.cssRules[2]; \
                 var r3 = sheet.cssRules[3]; \
                 var r4 = sheet.cssRules[4]; \
                 [sheet.cssRules.length, String(r0), r0 instanceof CSSPropertyRule, \
                  r0 instanceof CSSRule, r0.type, \
                  Object.getPrototypeOf(CSSPropertyRule.prototype) === CSSRule.prototype].join('|')",
                "7|[object CSSPropertyRule]|true|true|0|true",
            ),
            (
                "[r0.name, r0.syntax, r0.inherits, r0.initialValue, r0.cssText].join('|')",
                "--valid|<color> | none|false|red|@property --valid { syntax: \"<color> | none\"; inherits: false; initial-value: red; }",
            ),
            (
                "[r1.name, r1.syntax, r1.inherits, r1.initialValue === null, r1.cssText].join('|')",
                "--univ|*|true|true|@property --univ { syntax: \"*\"; inherits: true; }",
            ),
            (
                "[r2.syntax, r2.initialValue, r3.initialValue === '', r4.cssText].join('|')",
                " <color># |red, blue|true|@property --tab\\9 tab { syntax: \"*\"; inherits: true; }",
            ),
            // `insertRule` allowed in `@media` and sheet root, HierarchyRequestError inside style rule.
            (
                "var media = sheet.cssRules[5]; \
                 var styleRule = sheet.cssRules[6]; \
                 var nestedErr = ''; \
                 try { styleRule.insertRule('@property --x { syntax: \"*\"; inherits: false; }', 0); } \
                 catch (e) { nestedErr = e.name; } \
                 media.insertRule('@property --added { syntax: \"<angle>\"; inherits: false; initial-value: 0deg; }', 1); \
                 var added = media.cssRules[1]; \
                 [media.cssRules[0] instanceof CSSPropertyRule, added instanceof CSSPropertyRule, \
                  added.parentRule === media, added.parentStyleSheet === sheet, nestedErr].join('|')",
                "true|true|true|true|HierarchyRequestError",
            ),
            // `CSS.registerProperty` WebIDL argument & required-member checks.
            (
                "function errName(fn) { try { fn(); return 'OK'; } catch (e) { return e.name; } } \
                 [CSS.registerProperty.length, \
                  errName(() => CSS.registerProperty()), \
                  errName(() => CSS.registerProperty(undefined)), \
                  errName(() => CSS.registerProperty(null)), \
                  errName(() => CSS.registerProperty(2)), \
                  errName(() => CSS.registerProperty('css')), \
                  errName(() => CSS.registerProperty({})), \
                  errName(() => CSS.registerProperty({ name: '--no-inherits' })), \
                  errName(() => CSS.registerProperty({ inherits: false })), \
                  errName(() => CSS.registerProperty({ name: null, inherits: false })), \
                  errName(() => CSS.registerProperty({ name: '--', inherits: false })), \
                  errName(() => CSS.registerProperty({ name: '\\\\--esc', inherits: false }))].join('|')",
                "1|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|SyntaxError|SyntaxError|SyntaxError",
            ),
            // `CSS.registerProperty` syntax/initialValue checks and duplicate rejection.
            (
                "[errName(() => CSS.registerProperty({ name: '--name1', inherits: false })), \
                  errName(() => CSS.registerProperty({ name: '--name2, no need for escapes', inherits: false })), \
                  errName(() => CSS.registerProperty({ name: '--null-syntax', syntax: null, inherits: false, initialValue: 'null' })), \
                  errName(() => CSS.registerProperty({ name: '--undef-syntax', syntax: undefined, inherits: false, initialValue: undefined })), \
                  errName(() => CSS.registerProperty({ name: '--url-prop', syntax: '<url>', inherits: false, initialValue: 'url(pic.png)' })), \
                  errName(() => CSS.registerProperty({ name: '--missing-iv', syntax: '<length>', inherits: false })), \
                  errName(() => CSS.registerProperty({ name: '--bad-syn', syntax: '<transform-list>+', inherits: false, initialValue: 'scale(1)' })), \
                  errName(() => CSS.registerProperty({ name: '--bad-em', syntax: '<length>', inherits: false, initialValue: '2em' })), \
                  errName(() => CSS.registerProperty({ name: '--name1', syntax: '<length>', inherits: true, initialValue: '0px' }))].join('|')",
                "OK|OK|OK|OK|OK|SyntaxError|SyntaxError|SyntaxError|InvalidModificationError",
            ),
        ],
    );

    // Inspect the stored JS registrations on DocumentData directly.
    let (version, url_css) = env.engine.dom_mut().read(|cx| {
        let doc = env.document.get(cx.gc);
        let ver = cx.registered_properties_version(doc);
        let props = cx.registered_properties(doc);
        let url_reg = props
            .iter()
            .find(|r| &*r.name == "--url-prop")
            .expect("--url-prop registered");
        let computed = url_reg
            .compute_initial(&css::values::ComputeContext::plain(16.0))
            .unwrap();
        (ver, computed.css_text().to_string())
    });
    assert_eq!(version, 5);
    assert_eq!(url_css, "url(\"https://example.test/pic.png\")");

    // `CSSPropertyRule` JS wrapper survives GC.
    let mut gc_env = Env::window("about:blank");
    gc_env.eval(
        "var sheet = new CSSStyleSheet(); \
         sheet.replaceSync('@property --gc { syntax: \"<length>\"; inherits: false; initial-value: 1px; }'); \
         var rule = sheet.cssRules[0]; \
         rule.mark = 'kept'; 0",
    );
    gc_env.full_gc();
    gc_env.full_gc();
    check(
        &mut gc_env,
        &[(
            "[sheet.cssRules[0].mark, sheet.cssRules[0].name, sheet.cssRules[0].initialValue].join('|')",
            "kept|--gc|1px",
        )],
    );
}

#[test]
fn at_property_web_animations_keyframe_names_and_commit_styles() {
    let mut env = Page::new();
    // `Element.animate` accepts custom properties (`--*`) verbatim without
    // camel-casing, and `getKeyframes()` preserves `--*` property names.
    env.check(&[(
        "var el = document.createElement('div'); \
         document.documentElement.appendChild(el); \
         CSS.registerProperty({ name: '--shift', syntax: '<length>', inherits: false, initialValue: '0px' }); \
         var anim = el.animate({ '--shift': ['10px', '30px'] }, { duration: 1000, fill: 'both' }); \
         anim.pause(); \
         anim.currentTime = 500; \
         var kfs = anim.effect.getKeyframes(); \
         [kfs.length, kfs[0]['--shift'], kfs[1]['--shift'], anim.effect.getTiming().duration].join('|')",
        "2|10px|30px|1000",
    )]);
}

#[test]
fn css_scope_rule_cssom_and_nesting_contexts() {
    let mut env = Page::new();
    env.check(&[
        (
            "var sheet = new CSSStyleSheet(); \
             sheet.replaceSync(\
               '@scope {} \
                @scope (.a) {} \
                @scope (.a) to (.b) { div { display: block; } } \
                @scope to (.b) {}'\
             ); \
             var r0 = sheet.cssRules[0]; \
             var r1 = sheet.cssRules[1]; \
             var r2 = sheet.cssRules[2]; \
             var r3 = sheet.cssRules[3]; \
             [String(r0), r0 instanceof CSSScopeRule, r0 instanceof CSSGroupingRule, \
              r0 instanceof CSSConditionRule, r0 instanceof CSSRule, r0.type, \
              Object.getPrototypeOf(CSSScopeRule.prototype) === CSSGroupingRule.prototype].join('|')",
            "[object CSSScopeRule]|true|true|false|true|0|true",
        ),
        (
            "[r0.start === null, r0.end === null, r0.cssText, \
              r1.start, r1.end === null, r1.cssText, \
              r2.start, r2.end, r2.cssText, \
              r3.start === null, r3.end, r3.cssText].join('|')",
            "true|true|@scope {\n}|.a|true|@scope (.a) {\n}|.a|.b|@scope (.a) to (.b) {\n  div { display: block; }\n}|true|.b|@scope to (.b) {\n}",
        ),
        // `at-scope-relative-syntax.html` combinations via `insertRule` and `selectorText`.
        (
            "function errName(fn) { try { fn(); return 'OK'; } catch (e) { return e.name; } } \
             function chainInsert(prelude, inner) { \
               var s = new CSSStyleSheet(); \
               var cur = s; \
               for (var i = 0; i < prelude.length; i++) { \
                 var idx = cur.insertRule(prelude[i] + ' {}', 0); \
                 cur = cur.cssRules[idx]; \
               } \
               cur.insertRule(inner + ' {}', 0); \
               return cur.cssRules[0]; \
             } \
             var c1 = chainInsert(['@scope', '.nest'], '> .foo'); \
             var c2 = chainInsert(['.nest', '@scope'], '> .foo'); \
             var c3 = chainInsert(['@scope', '.nest', '@media screen'], '> .foo'); \
             var c4 = chainInsert(['.nest', '@scope', '@media screen'], '> .foo'); \
             c1.selectorText = '> .bar'; \
             c2.selectorText = '> .bar'; \
             [c1.selectorText, c2.selectorText, c3.selectorText, c4.selectorText].join('|')",
            "& > .bar|> .bar|& > .foo|> .foo",
        ),
        // Top-level `@scope` allows declarations, `@layer a, b;`, `@keyframes`, `@font-face`, `@property`,
        // while style-rule-nested `@scope` rejects statement `@layer` and name-defining at-rules.
        (
            "var topS = new CSSStyleSheet(); \
             topS.replaceSync('@scope (.a) {} .outer { @scope (.b) {} }'); \
             var topScope = topS.cssRules[0]; \
             var nestedScope = topS.cssRules[1].cssRules[0]; \
             topScope.insertRule('color: green', 0); \
             topScope.insertRule('@layer base, theme;', 1); \
             topScope.insertRule('@keyframes k { from { opacity: 0; } }', 2); \
             topScope.insertRule('@font-face { font-family: F; src: url(f.woff2); }', 3); \
             topScope.insertRule('@property --p { syntax: \"*\"; inherits: false; }', 4); \
             nestedScope.insertRule('color: blue', 0); \
             [topScope.cssRules[0] instanceof CSSNestedDeclarations, \
              topScope.cssRules[1] instanceof CSSLayerStatementRule, \
              topScope.cssRules[2] instanceof CSSKeyframesRule, \
              topScope.cssRules[3] instanceof CSSFontFaceRule, \
              topScope.cssRules[4] instanceof CSSPropertyRule, \
              topScope.cssRules[0].parentRule === topScope, \
              nestedScope.cssRules[0] instanceof CSSNestedDeclarations, \
              errName(() => topScope.insertRule('@import url(\"a.css\");', 0)), \
              errName(() => nestedScope.insertRule('@layer a, b;', 0)), \
              errName(() => nestedScope.insertRule('@keyframes k {}', 0)), \
              errName(() => nestedScope.insertRule('@font-face {}', 0)), \
              errName(() => nestedScope.insertRule('@property --x { syntax: \"*\"; inherits: false; }', 0))].join('|')",
            "true|true|true|true|true|true|true|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError",
        ),
        (
            "topScope.deleteRule(4); topScope.cssRules.length",
            "4",
        ),
    ]);

    // `CSSScopeRule` JS wrapper survives GC with expandos intact.
    let mut gc_env = Env::window("about:blank");
    gc_env.eval(
        "var sheet = new CSSStyleSheet(); \
         sheet.replaceSync('@scope (.a) to (.b) { .c { color: red; } }'); \
         var rule = sheet.cssRules[0]; \
         rule.mark = 'kept'; \
         rule.cssRules[0].mark = 'child'; 0",
    );
    gc_env.full_gc();
    gc_env.full_gc();
    check(
        &mut gc_env,
        &[(
            "[sheet.cssRules[0].mark, sheet.cssRules[0].start, sheet.cssRules[0].end, \
              sheet.cssRules[0].cssRules[0].mark].join('|')",
            "kept|.a|.b|child",
        )],
    );
}

/// `CSSImportRule`'s members, before its sheet comes and for one whose
/// `supports()` doesn't hold; where `insertRule` takes one.
#[test]
fn import_rules() {
    let mut page = Page::new();
    page.check(&[
        (
            "var style = document.createElement('style'); style.id = 's'; \
             style.textContent = '@layer z; @import \"a.css\"; \
               @import url(b.css) layer supports( color:red ) screen, print; \
               @import \"c.css\" layer(x.y) supports(foo: bar); \
               @import \"d.css\" supports(not (color: red)) scope((.a) to (.b)); p {}'; \
             document.documentElement.append(style); var sheet = style.sheet; \
             [...sheet.cssRules].map((rule) => `${rule.type}${rule.constructor.name}`).join()",
            // The one whose `supports()` can't be read is none.
            "0CSSLayerStatementRule,3CSSImportRule,3CSSImportRule,3CSSImportRule,1CSSStyleRule",
        ),
        (
            "var [, a, b, d] = sheet.cssRules; \
             [String(a), a instanceof CSSRule, Object.getPrototypeOf(CSSImportRule.prototype) === CSSRule.prototype, \
              CSSRule.IMPORT_RULE, a.parentRule, a.parentStyleSheet === sheet, 'cssRules' in a].map(String).join()",
            "[object CSSImportRule],true,true,3,null,true,false",
        ),
        (
            "[a, b, d].map((rule) => [rule.href, rule.layerName, rule.supportsText, rule.media.mediaText, \
              rule.styleSheet].map(String).join('|')).join(' ; ')",
            "a.css|null|null||null ; b.css||color:red|screen, print|null ; d.css|null|not (color: red)||null",
        ),
        (
            "[a, b, d].map((rule) => rule.cssText).join(' ')",
            "@import url(\"a.css\"); @import url(\"b.css\") layer supports(color:red) screen, print; \
             @import url(\"d.css\") supports(not (color: red)) scope((.a) to (.b));",
        ),
        // `media` is the same object, and forwards its text.
        (
            "var media = a.media; a.media = 'print'; media.appendMedium('screen'); \
             a.href = 'other.css'; a.styleSheet = 1; a.layerName = 'q'; \
             [a.media === media, a.cssText, sheet.cssRules[1] === a].join()",
            "true,@import url(\"a.css\") print, screen;,true",
        ),
        (
            "Object.getOwnPropertyNames(CSSImportRule.prototype).sort().join()",
            "constructor,href,layerName,media,styleSheet,supportsText",
        ),
        ("new CSSImportRule()", "!TypeError"),
        // `insertRule` and `deleteRule`.
        ("sheet.insertRule('@import \"e.css\";', 5)", "!HierarchyRequestError"),
        ("sheet.insertRule('@import \"e.css\";', 6)", "!IndexSizeError"),
        ("sheet.insertRule('q {}', 1)", "!HierarchyRequestError"),
        ("sheet.insertRule('@layer late;', 2)", "!HierarchyRequestError"),
        (
            "[sheet.insertRule('@import \"e.css\";', 4), sheet.cssRules[4].cssText, \
              sheet.insertRule('@layer y;'), sheet.cssRules[2] === a].join()",
            "4,@import url(\"e.css\");,0,true",
        ),
        (
            "sheet.deleteRule(2); [a.parentStyleSheet, a.styleSheet, a.cssText].map(String).join()",
            "null,null,@import url(\"a.css\") print, screen;",
        ),
        // A constructed sheet has none.
        (
            "var made = new CSSStyleSheet(); made.replaceSync('@import \"a.css\"; p {}'); made.cssRules.length",
            "1",
        ),
        ("made.insertRule('@import \"a.css\";')", "!SyntaxError"),
    ]);
}

/// The sheet an `@import` imported: its object, what it is of, what an edit
/// of it changes, and what is left once its rule is out.
#[test]
fn imported_sheets() {
    let mut page = Page::new();
    page.check(&[(
        "var style = document.createElement('style'); style.id = 's'; \
         style.textContent = '@import \"dir/a.css\" screen; @import \"b.css\"; p {}'; \
         document.documentElement.append(style); var sheet = style.sheet; var rule = sheet.cssRules[0]; \
         rule.styleSheet",
        "null",
    )]);
    page.give_import(
        "s",
        &[0],
        "@import 'inner.css'; .a { background: url(i.png) }",
        "https://example.test/dir/a.css",
        true,
    );
    page.check(&[
        (
            "var imported = rule.styleSheet; \
             [String(imported), imported === rule.styleSheet, sheet.cssRules[0] === rule, \
              imported.ownerRule === rule, imported.parentStyleSheet === sheet, imported.ownerNode, \
              imported.href, imported.title, imported.disabled, imported.type].map(String).join()",
            "[object CSSStyleSheet],true,true,true,true,null,https://example.test/dir/a.css,null,false,text/css",
        ),
        (
            "[document.styleSheets.length, sheet.ownerRule, sheet.parentStyleSheet, rule.parentStyleSheet === sheet, \
              imported.cssRules[1].parentStyleSheet === imported, imported.cssRules[1].parentRule].map(String).join()",
            "1,null,null,true,true,null",
        ),
        // One `media`, the rule's.
        (
            "imported.media = 'print'; \
             [imported.media === rule.media, rule.media.mediaText, rule.cssText].join()",
            "true,print,@import url(\"dir/a.css\") print;",
        ),
        // Its rules are its own to change: its text is not the outer one's.
        (
            "var ruleA = imported.cssRules[1]; ruleA.style.color = 'red'; \
             imported.insertRule('.b {}', 2); imported.insertRule('.c { background: url(j.png) }', 3); \
             [imported.cssRules.length, imported.cssRules[1] === ruleA, ruleA.cssText, \
              imported.cssRules[3].cssText, rule.styleSheet === imported, sheet.cssRules.length, \
              sheet.cssRules[0] === rule].join(' ')",
            "4 true .a { background: url(\"i.png\"); color: red; } .c { background: url(\"j.png\"); } true 3 true",
        ),
        ("imported.replaceSync('')", "!NotAllowedError"),
        ("var inner = imported.cssRules[0]; inner.styleSheet", "null"),
    ]);
    // The inner one comes: every object is the one it was.
    page.give_import(
        "s",
        &[0, 0],
        "@import 'x'; q {}",
        "https://other.test/inner.css",
        false,
    );
    page.check(&[
        (
            "[rule.styleSheet === imported, imported.cssRules[0] === inner, imported.cssRules[1] === ruleA, \
              imported.cssRules.length, inner.styleSheet.parentStyleSheet === imported, \
              inner.styleSheet.ownerRule === inner, inner.styleSheet.href].join()",
            "true,true,true,4,true,true,https://example.test/dir/inner.css",
        ),
        // From another origin without CORS: its rules aren't read.
        ("inner.styleSheet.cssRules", "!SecurityError"),
        ("inner.styleSheet.insertRule('p {}')", "!SecurityError"),
    ]);
    // One no script saw comes with no object, and is let go of with one.
    page.give_import("s", &[1], "r {}", "https://example.test/b.css", true);
    page.check(&[
        (
            "sheet.cssRules[1].mark = 1; var second = sheet.cssRules[1]; sheet.deleteRule(1); \
             [second.styleSheet.cssRules[0].cssText, second.styleSheet.href, second.styleSheet.ownerRule === second, \
              second.styleSheet.parentStyleSheet, second.parentStyleSheet].map(String).join()",
            "r { },https://example.test/b.css,true,null,null",
        ),
        // The first out: its sheet, and what that imports, stay whole.
        (
            "sheet.deleteRule(0); \
             [rule.parentStyleSheet, imported.parentStyleSheet, imported.ownerRule === rule, \
              rule.styleSheet === imported, imported.insertRule('.z {}', 1), \
              imported.cssRules[1].cssText, inner.styleSheet.parentStyleSheet === imported, \
              sheet.cssRules.length].map(String).join()",
            "null,null,true,true,1,.z { },true,1",
        ),
    ]);
}

/// The rule keeps its sheet's object, and that its rule's.
#[test]
fn imported_sheets_are_kept_by_their_rules() {
    let mut page = Page::new();
    page.check(&[(
        "var style = document.createElement('style'); style.id = 's'; \
         style.textContent = '@import \"a.css\"; @import \"b.css\";'; document.documentElement.append(style); 0",
        "0",
    )]);
    page.give_import("s", &[0], ".a {}", "https://example.test/a.css", true);
    page.give_import("s", &[1], ".b {}", "https://example.test/b.css", true);
    page.check(&[(
        "style.sheet.cssRules[0].styleSheet.mark = 's'; style.sheet.cssRules[0].media.mark = 'm'; \
         var kept = style.sheet.cssRules[1].styleSheet; kept.ownerRule.mark = 'r'; style.remove(); \
         document.documentElement.append(style); 0",
        "0",
    )]);
    page.eval("gc(); 0");
    page.eval("gc(); 0");
    page.check(&[(
        // The element's is a new sheet; the old one's rule is kept.
        "[kept.ownerRule.mark, kept.ownerRule.styleSheet === kept, kept.parentStyleSheet.cssRules[0].styleSheet.mark, \
          kept.parentStyleSheet.cssRules[0].media.mark, style.sheet === kept.parentStyleSheet].join()",
        "r,true,s,m,false",
    )]);
}
