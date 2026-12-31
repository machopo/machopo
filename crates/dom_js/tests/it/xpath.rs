//! XPath from script (`document.evaluate()`, `XPathEvaluator`,
//! `XPathExpression`, `XPathResult`).

use crate::env::Env;

/// A window with `xpath/page.js`'s document.
fn page() -> Env {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(concat!(include_str!("xpath/page.js"), "\n'ready'")),
        "ready"
    );
    env
}

/// `xpath/chrome.tsv` is what Chrome 159 answers `xpath/page.js`'s `ask`
/// (2026-12-31, on `about:blank`): a context, an expression and the answer a
/// line. These are where this answers something else, on purpose.
/// The root of an attribute's tree is its element's (WPT, and Blink's `main`
/// since), and of one without an element, there is none.
const DIFFERENT: &[(&str, &str, &str)] = &[
    (ATTRIBUTE, "/", "nodes #document"),
    (ATTRIBUTE, "//li[1]", "nodes li1 li5"),
    ("document.createAttribute('q')", "/", "nodes "),
    // A number is written with all its digits and no exponent (XPath's
    // `string()`, and Firefox).
    (DOCUMENT, "string(1 div 3)", "string \"0.3333333333333333\""),
    (DOCUMENT, "string(1234567)", "string \"1234567\""),
    (
        DOCUMENT,
        "string(0.1 + 0.2)",
        "string \"0.30000000000000004\"",
    ),
    (DOCUMENT, "string(0.0000001)", "string \"0.0000001\""),
    (
        DOCUMENT,
        "string(100000000000000000000000)",
        "string \"100000000000000000000000\"",
    ),
    (DOCUMENT, "string(1000000)", "string \"1000000\""),
    (DOCUMENT, "string(1234567) = '1234567'", "boolean true"),
    (DOCUMENT, "concat('id-', 1000000)", "string \"id-1000000\""),
    (
        DOCUMENT,
        "//li[string(1234567) = '1234567']",
        "nodes li1 li2 li3 li4 li5",
    ),
    // Sorted, an element's attributes are in its order. The spec leaves it
    // to the browser, and Chrome's depends on how they were met.
    (
        DOCUMENT,
        "//*/*/@*",
        "nodes div1@id div1@class div1@data-q div1@lang p1@id svg1@id svg1@viewBox path1@id path1@refX a1@xlink:href a1@xml:lang ul1@id li2@class span3@title n:thing1@n:at n:thing1@xmlns:n | div1@id div1@class div1@data-q div1@lang p1@id svg1@id svg1@viewBox ul1@id n:thing1@n:at n:thing1@xmlns:n path1@id path1@refX a1@xlink:href a1@xml:lang li2@class span3@title",
    ),
    (
        DOCUMENT,
        "//div/@lang | //div/@id",
        "nodes div1@id div1@lang | div1@lang div1@id",
    ),
    (
        DOCUMENT,
        "//@lang | //@id | //@class",
        "nodes div1@id div1@class div1@lang p1@id svg1@id path1@id ul1@id li2@class | div1@lang div1@id p1@id svg1@id path1@id ul1@id div1@class li2@class",
    ),
    // A character isn't cut in two: Chrome gives the first half of it.
    (
        DOCUMENT,
        "string-length(substring('a😀b', 2, 1))",
        "number 2",
    ),
    // A sum is added up in document order, whatever leads to the nodes, as
    // in Firefox; Chrome's last digits depend on the way.
    (
        "Object.assign(document.createElement('div'), {innerHTML: '<b>.1</b><b>.2</b><b>.3</b><i></i>'})",
        "sum(i/preceding-sibling::b)",
        "number 0.6000000000000001",
    ),
    // Nodes of two trees stay as they were met.
    (DETACHED, ". | id('u')", "nodes  ul1"),
];
const DOCUMENT: &str = "document";
const DETACHED: &str = "document.createElement('div')";
const ATTRIBUTE: &str = "at('div1').getAttributeNode('class')";

#[test]
fn expressions_have_the_values_chrome_gives() {
    let mut env = page();
    let mut wrong = Vec::new();
    for line in include_str!("xpath/chrome.tsv").lines() {
        let mut parts = line.split('\t');
        let (Some(context), Some(expression), Some(chrome), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            panic!("three columns: {line}");
        };
        let expected = DIFFERENT
            .iter()
            .find(|(at, other, _)| *at == context && *other == expression)
            .map_or(chrome, |(_, _, ours)| ours);
        let answer = env.eval(&format!("ask({context:?}, {expression:?})"));
        if answer != expected {
            wrong.push(format!(
                "{context}  {expression}\n    ours   {answer}\n    theirs {expected}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

fn check(env: &mut Env, cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(env.eval(source), *expected, "{source}");
    }
}

#[test]
fn the_interfaces_are_webidls() {
    let mut env = page();
    check(
        &mut env,
        &[
            ("String(new XPathEvaluator())", "[object XPathEvaluator]"),
            ("thrown(() => XPathEvaluator())", "TypeError"),
            ("thrown(() => new XPathExpression())", "TypeError"),
            ("thrown(() => new XPathResult())", "TypeError"),
            // A callback interface without constants has no object.
            ("typeof XPathNSResolver", "undefined"),
            (
                "Object.entries(Object.getOwnPropertyDescriptors(XPathResult)).filter(([k, d]) => d.enumerable).map(([k, d]) => k + d.value).join()",
                "ANY_TYPE0,NUMBER_TYPE1,STRING_TYPE2,BOOLEAN_TYPE3,UNORDERED_NODE_ITERATOR_TYPE4,ORDERED_NODE_ITERATOR_TYPE5,UNORDERED_NODE_SNAPSHOT_TYPE6,ORDERED_NODE_SNAPSHOT_TYPE7,ANY_UNORDERED_NODE_TYPE8,FIRST_ORDERED_NODE_TYPE9",
            ),
            (
                "document.evaluate('1', document).FIRST_ORDERED_NODE_TYPE",
                "9",
            ),
            (
                "[Document, XPathEvaluator].map(i => ['createExpression', 'createNSResolver', 'evaluate'].map(m => i.prototype[m].length)).join()",
                "1,1,2,1,1,2",
            ),
            ("XPathExpression.prototype.evaluate.length", "1"),
            ("XPathResult.prototype.snapshotItem.length", "1"),
            // `createNSResolver()` gives the node itself.
            (
                "document.createNSResolver(document.body) === document.body",
                "true",
            ),
            (
                "new XPathEvaluator().createNSResolver(at('path1')) === at('path1')",
                "true",
            ),
            ("thrown(() => document.createNSResolver(null))", "TypeError"),
            ("thrown(() => document.evaluate('1'))", "TypeError"),
            ("thrown(() => document.evaluate('1', null))", "TypeError"),
            ("thrown(() => document.evaluate('1', {}))", "TypeError"),
            (
                "thrown(() => document.evaluate('1', document, 'x'))",
                "TypeError",
            ),
            (
                "thrown(() => document.evaluate('1', document, undefined))",
                "[object XPathResult]",
            ),
            // The result to use again is no longer.
            (
                "var old = document.evaluate('1', document); document.evaluate('2', document, null, 0, old) === old",
                "false",
            ),
            ("old.numberValue", "1"),
        ],
    );
}

#[test]
fn a_result_has_the_members_of_its_type() {
    let mut env = page();
    env.eval(
        "var members = ['numberValue', 'stringValue', 'booleanValue', 'singleNodeValue', 'snapshotLength', 'invalidIteratorState']; var of = (expression, type) => { let r = document.evaluate(expression, document, null, type); return [r.resultType, ...members.map(m => thrown(() => r[m])), thrown(() => r.iterateNext()), thrown(() => r.snapshotItem(0))].map(v => v === 'TypeError' ? '-' : String(v).replace(/.object (HTML)?(.*?)(Element)?.$/, '$2')).join() }",
    );
    check(
        &mut env,
        &[
            ("of('//li', 0)", "4,-,-,-,-,-,false,LI,-"),
            ("of('//li', 1)", "1,1,-,-,-,-,false,-,-"),
            ("of('//li', 2)", "2,-,1,-,-,-,false,-,-"),
            ("of('//li', 3)", "3,-,-,true,-,-,false,-,-"),
            ("of('//li', 4)", "4,-,-,-,-,-,false,LI,-"),
            ("of('//li', 5)", "5,-,-,-,-,-,false,LI,-"),
            ("of('//li', 6)", "6,-,-,-,-,5,false,-,LI"),
            ("of('//li', 7)", "7,-,-,-,-,5,false,-,LI"),
            ("of('//li', 8)", "8,-,-,-,LI,-,false,-,-"),
            ("of('//li', 9)", "9,-,-,-,LI,-,false,-,-"),
            ("of('//none', 9)", "9,-,-,-,null,-,false,-,-"),
            ("of('//none', 7)", "7,-,-,-,-,0,false,-,null"),
            ("of('//none', 5)", "5,-,-,-,-,-,false,null,-"),
            ("of('1 = 1', 0)", "3,-,-,true,-,-,false,-,-"),
            ("of('1 = 1', 1)", "1,1,-,-,-,-,false,-,-"),
            ("of('1 = 1', 2)", "2,-,true,-,-,-,false,-,-"),
            ("of('\"\"', 3)", "3,-,-,false,-,-,false,-,-"),
            // Types there aren't: the value's own.
            ("of('//li', 10)", "4,-,-,-,-,-,false,LI,-"),
            ("of('2', 99)", "1,2,-,-,-,-,false,-,-"),
            ("of('//li', 65537)", "1,1,-,-,-,-,false,-,-"),
            // No nodes to make nodes of.
            (
                "[4, 5, 6, 7, 8, 9].map(type => thrown(() => document.evaluate('1', document, null, type))).join()",
                "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError",
            ),
            (
                "thrown(() => document.evaluate('//li', document, null, 7).snapshotItem(-1))",
                "null",
            ),
            (
                "document.evaluate('//li', document, null, 7).snapshotItem(4294967297) === at('li2')",
                "true",
            ),
            (
                "document.evaluate('//li', document, null, 7).snapshotItem(5)",
                "null",
            ),
            // A node is the one there is, an attribute as well.
            (
                "document.evaluate('//li/@class', document, null, 9).singleNodeValue === at('li2').attributes[0]",
                "true",
            ),
        ],
    );
}

#[test]
fn an_iterator_ends_with_the_documents_next_change() {
    let mut env = page();
    env.eval("var r; var after = change => { r = document.evaluate('//li', document, null, 5); r.iterateNext(); change(); return [r.invalidIteratorState, thrown(() => r.iterateNext().textContent)].join() }");
    check(
        &mut env,
        &[
            ("after(() => {})", "false,2"),
            (
                "after(() => at('li5').append('x'))",
                "true,InvalidStateError",
            ),
            (
                "after(() => at('li5').lastChild.remove())",
                "true,InvalidStateError",
            ),
            (
                "after(() => at('li5').setAttribute('q', 1))",
                "true,InvalidStateError",
            ),
            (
                "after(() => at('li5').firstChild.data = 'z')",
                "true,InvalidStateError",
            ),
            (
                "after(() => document.createElement('p').append('q'))",
                "true,InvalidStateError",
            ),
            (
                "after(() => document.implementation.createHTMLDocument('').body.append('q'))",
                "false,2",
            ),
            (
                "after(() => { const t = document.createElement('template'); document.body.append(t); r = document.evaluate('//li', document, null, 5); r.iterateNext(); t.content.append('q'); })",
                "false,2",
            ),
            // What only changes how it looks.
            ("after(() => at('li5').style.color = 'red')", "false,2"),
            (
                "after(() => getSelection().selectAllChildren(at('li5')))",
                "false,2",
            ),
            // At its end it stays there.
            (
                "after(() => { while (r.iterateNext()); }) + r.iterateNext()",
                "false,TypeErrornull",
            ),
            // A snapshot stays what it was.
            (
                "r = document.evaluate('//li', document, null, 7); at('li1').remove(); [r.snapshotLength, r.snapshotItem(0).textContent, r.invalidIteratorState].join()",
                "5,1,false",
            ),
        ],
    );
}

#[test]
fn contexts_are_nodes_of_xpaths_model() {
    let mut env = page();
    check(
        &mut env,
        &[
            (
                "thrown(() => document.evaluate('.', document.createDocumentFragment()))",
                "NotSupportedError",
            ),
            (
                "thrown(() => document.evaluate('.', document.implementation.createDocumentType('a', '', '')))",
                "NotSupportedError",
            ),
            (
                "thrown(() => document.createExpression('.').evaluate(document.createDocumentFragment()))",
                "NotSupportedError",
            ),
            // The node is looked at before the expression.
            (
                "thrown(() => document.evaluate('(', document.createDocumentFragment()))",
                "NotSupportedError",
            ),
            // An expression isn't its document's.
            (
                "var other = document.implementation.createHTMLDocument('t'); other.body.innerHTML = '<ul id=u><li>o1<li>o2</ul>'; var e = document.createExpression('string(//li[2])'); [e.evaluate(other).stringValue, e.evaluate(document).stringValue].join()",
                "o2,2",
            ),
            (
                "document.evaluate('//li', other, null, 6).snapshotLength",
                "2",
            ),
            (
                "document.evaluate('id(\"u\")/li[1]', other, null, 9).singleNodeValue.textContent",
                "o1",
            ),
            // A tree that isn't in a document: its root is `/`.
            (
                "var tree = document.createElement('div'); tree.innerHTML = '<p>1</p><section><p>2</p></section>'; document.evaluate('/', tree.lastChild, null, 9).singleNodeValue === tree",
                "true",
            ),
            (
                "document.evaluate('//p', tree.lastChild, null, 7).snapshotLength",
                "2",
            ),
            (
                "document.evaluate('/p', tree.lastChild, null, 7).snapshotLength",
                "1",
            ),
            (
                "var f = document.createDocumentFragment(); f.append(tree); document.evaluate('/node()', tree.lastChild, null, 9).singleNodeValue === tree",
                "true",
            ),
            (
                "document.evaluate('..', tree, null, 9).singleNodeValue",
                "[object DocumentFragment]",
            ),
            // So is a shadow root, whose tree the document's nodes don't
            // reach.
            (
                "var host = document.createElement('div'); document.body.append(host); var shadow = host.attachShadow({ mode: 'open' }); shadow.innerHTML = '<u>1</u><u id=in>2</u>'; document.evaluate('count(//u)', document).numberValue",
                "0",
            ),
            (
                "document.evaluate('count(//u)', shadow.lastChild).numberValue",
                "2",
            ),
            (
                "document.evaluate('/', shadow.lastChild, null, 9).singleNodeValue === shadow",
                "true",
            ),
            (
                "document.evaluate('count(id(\"in\"))', shadow.lastChild).numberValue + ',' + document.evaluate('count(id(\"in\"))', document).numberValue",
                "1,0",
            ),
            (
                "thrown(() => document.evaluate('.', shadow))",
                "NotSupportedError",
            ),
            (
                "document.evaluate('count(ancestor::node())', shadow.lastChild).numberValue",
                "1",
            ),
        ],
    );
}

#[test]
fn an_xml_document_has_its_own_names() {
    let mut env = page();
    env.eval("var xml = new DOMParser().parseFromString('<!DOCTYPE r><r xmlns:q=\"urn:q\"><Item Key=\"1\"/><item key=\"2\"/><q:item/><h xmlns=\"http://www.w3.org/1999/xhtml\"><b/></h><![CDATA[c]]><s xmlns=\"urn:s\" xml:lang=\"de\"><t/></s></r>', 'text/xml'); var count = (e, r) => document.evaluate('count(' + e + ')', xml, r).numberValue;");
    check(
        &mut env,
        &[
            ("count('//item')", "1"),
            ("count('//Item')", "1"),
            ("count('//ITEM')", "0"),
            ("count('//@key')", "1"),
            ("count('//@Key')", "1"),
            ("count('//@KEY')", "0"),
            // Without a prefix, only in no namespace: HTML's are found in
            // an HTML document alone.
            ("count('//b')", "0"),
            ("count('//h')", "0"),
            ("count('//t')", "0"),
            ("count('//x:b', () => 'http://www.w3.org/1999/xhtml')", "1"),
            ("count('//x:B', () => 'http://www.w3.org/1999/xhtml')", "0"),
            ("count('//x:t', () => 'urn:s')", "1"),
            ("count('//x:*', () => 'urn:s')", "2"),
            // A node resolves the prefixes it has in scope.
            ("count('//q:item', xml.documentElement)", "1"),
            ("count('//q:item', document.createNSResolver(xml))", "1"),
            (
                "thrown(() => count('//q:item', document))",
                "NamespaceError",
            ),
            ("count('//text()')", "1"),
            ("count('/node()')", "2"),
            ("count('//*[lang(\"de\")]')", "2"),
            // Not the declarations of the namespaces.
            ("count('//@*')", "3"),
            // They are nodes of the axis (as in Blink).
            ("count('//@node()')", "6"),
        ],
    );
}

#[test]
fn a_resolver_is_asked_for_every_prefix() {
    let mut env = page();
    env.eval("var asked = [], errors = []; addEventListener('error', e => { errors.push(e.error && e.error.message || e.message); e.preventDefault(); }); var svg = 'http://www.w3.org/2000/svg'; var run = (e, r) => { asked = []; errors = []; let v = thrown(() => document.evaluate('count(' + e + ')', document, r).numberValue); return [v, asked.join(' '), errors.length].join('|') };");
    check(
        &mut env,
        &[
            // In the order of the expression (Chrome: a predicate's before
            // its step's), each as often as it is there.
            (
                "run('//b:svg/a:path[@c:d]/b:x', p => { asked.push(p); return svg; })",
                "0|b a c b|0",
            ),
            // None without prefixes, or if it doesn't parse.
            ("run('//li', p => { asked.push(p); return svg; })", "5||0"),
            (
                "run('//a:b[', p => { asked.push(p); return svg; })",
                "SyntaxError||0",
            ),
            // Every one but those the functions have, `xml` too.
            (
                "run('//xml:a | //xmlns:b', p => { asked.push(p); return svg; })",
                "1|xml xmlns|0",
            ),
            // The first without one ends it.
            (
                "run('//a:b/c:d', p => { asked.push(p); return null; })",
                "NamespaceError|a|0",
            ),
            (
                "run('//a:b', p => { asked.push(p); })",
                "NamespaceError|a|0",
            ),
            ("run('//a:path', null)", "NamespaceError||0"),
            // An object's method, got each time, with it as `this`.
            (
                "run('//a:path/b:c', { uri: svg, get lookupNamespaceURI() { asked.push('get'); return function (p) { asked.push(p + (this.uri === svg) + arguments.length); return this.uri; } } })",
                "0|get atrue1 get btrue1|0",
            ),
            (
                "run('//a:path', function () { 'use strict'; asked.push(this === undefined); return svg; })",
                "1|true|0",
            ),
            // A function is called itself, whatever members it has.
            (
                "run('//a:path', Object.assign(() => svg, { lookupNamespaceURI() { asked.push('member'); } }))",
                "1||0",
            ),
            // What it gives is a string.
            (
                "run('//a:path', () => ({ toString() { asked.push('s'); return svg; } }))",
                "1|s|0",
            ),
            ("run('//a:path', () => 5)", "0||0"),
            // The empty string is no namespace: a name without a prefix.
            ("run('//a:li', () => '')", "0||0"),
            // What it throws is reported, and the prefix has none.
            (
                "run('//a:b/c:d', p => { asked.push(p); throw new Error('mine'); }) + errors",
                "NamespaceError|a|1mine",
            ),
            (
                "run('//a:b', { get lookupNamespaceURI() { throw new Error('getter'); } }) + errors",
                "NamespaceError||1getter",
            ),
            // So is what WebIDL throws for it, and `toString()` (Chrome
            // reports neither).
            ("run('//a:b', {})", "NamespaceError||1"),
            (
                "run('//a:b', { lookupNamespaceURI: 5 })",
                "NamespaceError||1",
            ),
            (
                "run('//a:b', () => ({ toString() { throw new Error('string'); } })) + errors",
                "NamespaceError||1string",
            ),
            // The document may change as it is asked.
            (
                "run('//li | //a:none', p => { at('li1').remove(); return svg; })",
                "4||0",
            ),
            // An expression asks as it is made.
            (
                "asked = []; var e = document.createExpression('count(//a:path)', p => { asked.push(p); return svg; }); [e.evaluate(document).numberValue, e.evaluate(document).numberValue, asked].join()",
                "1,1,a",
            ),
            (
                "thrown(() => document.createExpression('//a:b'))",
                "NamespaceError",
            ),
        ],
    );
}

/// How many nodes evaluating `expression` in the document walks to
/// (`dom_api::xpath_nodes_walked_for_testing`).
#[cfg(debug_assertions)]
fn walked(env: &mut Env, expression: &str, result_type: u16) -> u64 {
    let count = || dom_api::xpath_nodes_walked_for_testing().expect("counted in debug builds");
    let before = count();
    env.eval(&format!(
        "document.evaluate({expression:?}, document, null, {result_type})"
    ));
    count() - before
}

#[test]
#[cfg(debug_assertions)]
fn a_walk_ends_with_what_is_wanted() {
    let mut env = page();
    env.eval("var many = document.createElement('section'); for (let i = 0; i < 1000; i++) many.append(document.createElement('q')); document.body.append(many);");
    let whole = walked(&mut env, "//q", 7);
    assert!(whole > 1000, "{whole}");
    // The steps before the last walk as far as they would.
    for (expression, result_type, most) in [
        // One node, or whether there is any.
        ("//q", 8, 100),
        ("//q", 9, 100),
        ("//q", 3, 100),
        ("(//q)[1]", 7, 100),
        ("string(//q)", 0, 100),
        ("boolean(//q)", 0, 100),
        ("not(//q)", 0, 100),
        ("//q and 1", 0, 100),
        ("name(//q)", 0, 100),
        ("/html/body/section[2]/*", 9, 100),
        ("/html/body/section[2]/q[ancestor::section]", 9, 100),
        ("//q | //li", 8, 100),
        // The one at a position.
        ("/html/body/section[2]/q[1]", 7, 100),
        ("/html/body/section[2]/q[2]/following-sibling::*[1]", 7, 100),
        (
            "/html/body/section[2]/q[500]/preceding-sibling::*[1]",
            7,
            600,
        ),
        // An equal one is enough.
        ("//q = ''", 0, 100),
        ("//q != 'x'", 0, 100),
        // A predicate that ends as soon.
        ("/html/body/section[q]", 7, 100),
        ("/html/body/section[.//q]", 7, 100),
        ("/html/body/section[not(q)]", 7, 100),
        ("/html/body/section[q = '']", 7, 100),
        ("/html/body/section[q[3]]", 7, 100),
        // What the first of them ends ends all.
        ("/html/body/section[2]/q/self::q[1]", 9, 1100),
    ] {
        let walked = walked(&mut env, expression, result_type);
        assert!(
            walked <= most,
            "{expression} as {result_type}: {walked} of {whole}"
        );
    }
}

#[test]
fn deep_expressions_fit_the_main_threads_stack() {
    // The renderer's main thread has as much.
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut env = page();
            env.eval("var nest = (open, middle, close, n) => open.repeat(n) + middle + close.repeat(n); var deep = (...a) => thrown(() => document.evaluate(nest(...a), document, null, 2).stringValue);");
            check(
                &mut env,
                &[
                    ("deep('(', '1', ')', 900)", "1"),
                    ("deep('not(', '1', ')', 900)", "true"),
                    ("deep('string(', '1', ')', 900)", "1"),
                    ("deep('concat(\"\",', '1', ')', 900)", "1"),
                    ("deep('*[', '1', ']', 900)", ""),
                    ("deep('//*[', '1', ']', 900).length > 0", "true"),
                    ("deep('.//node()[not(', '0', ')]', 450).length > 0", "true"),
                    ("deep('-', '1', '', 900)", "1"),
                    // Past what is allowed, an error, not a crash.
                    ("deep('(', '1', ')', 100000)", "SyntaxError"),
                    ("deep('*[', '1', ']', 100000)", "SyntaxError"),
                            // Long isn't deep.
            ("deep('-', '1', '', 100000)", "1"),
                    ("deep('', '1', ' + 1', 20000)", "20001"),
                    ("deep('', '.', '/.', 20000).length > 0", "true"),
                    ("deep('', '//li', ' | //li', 1000)", "1"),
                    ("deep('', '//li', '[1]', 5000)", "1"),
                ],
            );
        })
        .expect("a thread")
        .join()
        .expect("no overflow");
}

/// What htmx 2 looks for, every time it takes in content.
#[test]
fn htmx_finds_its_event_attributes() {
    let mut env = page();
    env.eval("document.body.innerHTML = '<div hx-on:click=\"1\"><p data-hx-on:x=\"2\"></p><p hx-on--load=\"3\"></p><p data-hx-on-y=\"4\"></p><p hx-get=\"/\" on-hx=\"5\"></p></div>'");
    check(
        &mut env,
        &[
            (
                "var hx = new XPathEvaluator().createExpression('.//*[@*[ starts-with(name(), \"hx-on:\") or starts-with(name(), \"data-hx-on:\") or starts-with(name(), \"hx-on-\") or starts-with(name(), \"data-hx-on-\") ]]'); var found = [], it = hx.evaluate(document), node; while (node = it.iterateNext()) found.push(node.attributes[0].name); found.join()",
                "hx-on:click,data-hx-on:x,hx-on--load,data-hx-on-y",
            ),
            (
                "hx.evaluate(document.body.firstChild, 6).snapshotLength",
                "3",
            ),
        ],
    );
}

/// The nodes of a result, and what is made for script, live as long as the
/// result does.
#[test]
fn a_result_keeps_its_nodes() {
    let mut env = page();
    env.eval("var gone = document.evaluate('//li | //@class', document, null, 7); var expression = document.createExpression('count(//li)'); gone.mine = 1; at('ul1').remove(); at('div1').remove(); labels = counts = null;");
    env.full_gc();
    env.minor_gc();
    env.full_gc();
    check(
        &mut env,
        &[
            (
                "var all = []; for (let i = 0; i < gone.snapshotLength; i++) all.push(gone.snapshotItem(i).textContent); all.join()",
                "x y,1,2,m,3,104,4",
            ),
            ("gone.mine", "1"),
            ("expression.evaluate(document).numberValue", "0"),
        ],
    );
}
