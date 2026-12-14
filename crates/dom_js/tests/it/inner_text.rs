//! `HTMLElement.innerText` and `HTMLElement.outerText` JS API tests
//! (HTML § 3.2.6.1): detached/no-layout getter fallback, HTML-only exposure,
//! `rendered_text_fragment` newline handling, `LegacyNullToEmptyString`,
//! `outerText` boundary-only `Text` merging, `NoModificationAllowedError`,
//! and `[CEReactions]`.

use crate::env::Env;

#[test]
fn inner_text_and_outer_text_getters_and_non_html_exposure() {
    let mut env = Env::window("about:blank");
    env.eval(
        "var html = document.createElement('html'); document.appendChild(html); \
         var body = document.createElement('body'); html.appendChild(body);",
    );
    // Without a layout host (or when detached), getters fall back to textContent
    // without whitespace collapsing.
    assert_eq!(
        env.eval(
            "var d = document.createElement('div'); d.textContent = '  a   b\\n c  '; \
             JSON.stringify([d.innerText, d.outerText])"
        ),
        r#"["  a   b\n c  ","  a   b\n c  "]"#
    );
    // Exposed on HTMLElement.prototype, NOT on Element/SVGElement/MathMLElement.
    assert_eq!(
        env.eval(
            "var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); \
             var math = document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math'); \
             JSON.stringify([\
               'innerText' in HTMLElement.prototype, \
               'outerText' in HTMLElement.prototype, \
               'innerText' in Element.prototype, \
               svg.innerText === undefined, \
               svg.outerText === undefined, \
               math.innerText === undefined, \
               math.outerText === undefined\
             ])"
        ),
        "[true,true,false,true,true,true,true]"
    );
}

#[test]
fn inner_text_setter_newlines_null_and_void_elements() {
    let mut env = Env::window("about:blank");
    env.eval(
        "var html = document.createElement('html'); document.appendChild(html); \
         var body = document.createElement('body'); html.appendChild(body); \
         var d = document.createElement('div'); body.appendChild(d);",
    );
    let cases = [
        ("d.innerText = 'abc'; d.innerHTML", "abc"),
        ("d.innerText = 'a\\nb'; d.innerHTML", "a<br>b"),
        ("d.innerText = 'a\\rb'; d.innerHTML", "a<br>b"),
        ("d.innerText = 'a\\r\\nb'; d.innerHTML", "a<br>b"),
        ("d.innerText = 'a\\n\\nb'; d.innerHTML", "a<br><br>b"),
        ("d.innerText = 'a\\r\\rb'; d.innerHTML", "a<br><br>b"),
        (
            "d.innerText = '\\r\\nabc\\r\\n'; d.innerHTML",
            "<br>abc<br>",
        ),
        (
            "d.innerText = '  a\\t<b>&\"\\'  '; d.textContent",
            "  a\t<b>&\"'  ",
        ),
        ("d.innerText = ''; d.childNodes.length", "0"),
        (
            "d.innerText = 'x'; d.innerText = null; d.childNodes.length",
            "0",
        ),
        ("d.innerText = undefined; d.innerHTML", "undefined"),
        (
            "['input', 'img', 'br', 'table', 'tr', 'html'].every(t => {\
               var el = document.createElement(t); el.innerText = 'ok'; return el.textContent === 'ok';\
             })",
            "true",
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(env.eval(expr), expected, "{expr}");
    }
}

#[test]
fn outer_text_setter_merges_only_boundaries_and_throws_when_detached() {
    let mut env = Env::window("about:blank");
    env.eval(
        "var html = document.createElement('html'); document.appendChild(html); \
         var body = document.createElement('body'); html.appendChild(body); \
         var c = document.createElement('div'); body.appendChild(c);",
    );
    // Detached throws NoModificationAllowedError.
    assert_eq!(
        env.eval(
            "try { document.createElement('span').outerText = 'x'; 'no-throw' } \
             catch (e) { e.name }"
        ),
        "NoModificationAllowedError"
    );
    // Boundary-only merge: does NOT normalize unrelated outer text siblings.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append('A', 'B', document.createElement('span'), 'D', 'E'); \
             c.childNodes[2].outerText = 'X'; \
             JSON.stringify(Array.from(c.childNodes, n => n.data))"
        ),
        r#"["A","BXD","E"]"#
    );
    // Empty string alone creates one empty Text node.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append(document.createElement('span')); \
             c.firstChild.outerText = ''; \
             JSON.stringify([c.childNodes.length, c.firstChild.nodeType, c.firstChild.data])"
        ),
        r#"[1,3,""]"#
    );
    // Empty string flanked by Text nodes merges them into one without touching outer ones.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append('1', '2', document.createElement('span'), '3', '4'); \
             c.childNodes[2].outerText = ''; \
             JSON.stringify(Array.from(c.childNodes, n => n.data))"
        ),
        r#"["1","23","4"]"#
    );
    // Newlines only produce <br>s without merging surrounding Text nodes.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append('L', document.createElement('span'), 'R'); \
             c.childNodes[1].outerText = '\\n\\r\\n\\r'; \
             JSON.stringify([c.innerHTML, c.childNodes.length])"
        ),
        r#"["L<br><br><br>R",5]"#
    );
    // LegacyNullToEmptyString on outerText.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append(document.createElement('span')); \
             c.firstChild.outerText = null; \
             JSON.stringify([c.childNodes.length, c.firstChild.data])"
        ),
        r#"[1,""]"#
    );
    // Multi-line outerText merges first/last Text pieces at boundaries only.
    assert_eq!(
        env.eval(
            "c.textContent = ''; \
             c.append('L', document.createElement('span'), 'R'); \
             c.childNodes[1].outerText = 'A\\nB'; \
             JSON.stringify([c.innerHTML, c.childNodes.length, c.childNodes[0].data, c.childNodes[2].data])"
        ),
        r#"["LA<br>BR",3,"LA","BR"]"#
    );
}

#[test]
fn inner_text_and_outer_text_invoke_ce_reactions() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "var html = document.createElement('html'); document.appendChild(html); \
             var body = document.createElement('body'); html.appendChild(body); \
             var log = []; \
             customElements.define('x-it', class extends HTMLElement { \
               disconnectedCallback() { log.push('disc:' + this.id); } \
             }); \
             var box = document.createElement('div'); body.appendChild(box); \
             var a = document.createElement('x-it'); a.id = 'a'; box.appendChild(a); \
             box.innerText = 'replaced'; \
             log.push('after-inner'); \
             var b = document.createElement('x-it'); b.id = 'b'; box.appendChild(b); \
             b.outerText = 'gone'; \
             log.push('after-outer'); \
             JSON.stringify(log)"
        ),
        r#"["disc:a","after-inner","disc:b","after-outer"]"#
    );
}
