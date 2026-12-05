//! Members' calls through V8's callback info alone: no scope made for a call that returns at
//! once, one for what allocates in V8, throws or runs script, with the
//! same results.

use crate::env::Env;

/// `source`'s value, and how many scopes the info callbacks made
/// evaluating it.
fn scopes(env: &mut Env, source: &str) -> (String, u64) {
    let before = crate::env::slow_paths();
    let value = env.eval(source);
    let made = crate::env::slow_paths();
    (value, made.wrapping_sub(before))
}

/// The scopes alone the info callbacks made evaluating `source` (not the
/// handles asked for with none).
fn only_scopes(env: &mut Env, source: &str) -> u64 {
    let before = crate::env::info_scopes();
    env.eval(source);
    crate::env::info_scopes() - before
}

fn env() -> Env {
    let mut env = Env::new();
    env.eval(
        "var d = machopoDom.createDocument(); var n = d.createElement('body'); \
         d.appendChild(n); var p = d.createElement('p'); n.appendChild(p); \
         n.setAttribute('id', 'x'); n.id; n.tagName; n.getAttribute('id'); \
         n.firstChild; p.parentNode; var Event = machopoDom.Event;",
    );
    env
}

/// A plain member whose arguments lend their text or are nodes, and
/// whose result V8 has already (a Smi, a boolean, null, a cached string,
/// a made name, a wrapped node), makes no scope.
#[test]
fn a_plain_call_that_returns_at_once_makes_no_scope() {
    let mut env = env();
    let calls = [
        ("n.nodeType", "1"),
        ("n.firstChild === p", "true"),
        ("p.firstChild", "null"),
        ("p.parentNode === n", "true"),
        ("n.tagName", "BODY"),
        ("n.id", "x"),
        ("n.getAttribute('id')", "x"),
        ("n.getAttribute('none')", "null"),
        ("n.hasAttribute('id')", "true"),
        ("n.hasAttribute('none')", "false"),
        ("n.contains(p)", "true"),
        ("n.contains(null)", "false"),
        ("n.setAttribute('a', 'b')", "undefined"),
        ("n.getAttribute('a')", "b"),
        ("n.id = 'x'", "x"),
        ("n.appendChild(p) === p", "true"),
        ("n.removeAttribute('a')", "undefined"),
        ("n.hasAttribute('a')", "false"),
    ];
    // Once first: a call that changes the DOM may tell V8 how much the
    // DOM's heap grew (a scope), the first that grows it past a buffer.
    // What each gives is held: V8's scavenge drops a string or a wrapper
    // that nothing holds, and the next call would make it again.
    env.eval("var held = [];");
    for (source, _) in calls {
        env.eval(&format!("held.push({source})"));
    }
    for (source, value) in calls {
        assert_eq!(scopes(&mut env, source), (value.into(), 0), "{source}");
    }
}

/// What allocates in V8, throws or runs script makes a scope, and gives
/// what the whole front end would: an argument converted or copied, a
/// result V8 has no copy of yet, an error.
#[test]
fn a_plain_call_that_allocates_or_throws_makes_a_scope() {
    let mut env = env();
    for (source, value) in [
        // An argument that isn't a string, or doesn't lend its text.
        ("n.setAttribute('7', 'seven'); n.getAttribute(7)", "seven"),
        (
            "n.setAttribute('data-x', '\\u6587'); n.getAttribute('data-x')",
            "文",
        ),
        ("n.getAttribute({ toString() { return 'id'; } })", "x"),
        // A string V8 has no copy of; a name's, not made yet.
        (
            "n.setAttribute('data-y', 'y'); (globalThis.y = n.getAttribute('data-y'))",
            "y",
        ),
        (
            "(globalThis.section = d.createElement('section')).tagName",
            "SECTION",
        ),
        // A node with no wrapper.
        // (Held, as the string above: V8's scavenge drops a string or a
        // wrapper that nothing holds, and the next read makes it again.)
        (
            "n.innerHTML = '<b></b>'; (globalThis.b = n.firstChild).tagName",
            "B",
        ),
        // Numbers that are no Smi: not an integer, past a Smi's range.
        (
            "var i = d.createElement('input'); i.type = 'number'; i.value = '1.5'; \
             i.valueAsNumber",
            "1.5",
        ),
        (
            "var ta = d.createElement('textarea'); ta.setAttribute('cols', '2000000000'); \
             ta.cols",
            "2000000000",
        ),
        // Errors: too few arguments, the DOM's, an argument's type, what
        // a conversion threw.
        (
            "try { n.getAttribute(); 'none' } catch (e) { e.name }",
            "TypeError",
        ),
        (
            "try { n.setAttribute('a b', 'c'); 'none' } catch (e) { e.name }",
            "InvalidCharacterError",
        ),
        (
            "try { n.appendChild(n); 'none' } catch (e) { e.name }",
            "HierarchyRequestError",
        ),
        (
            "try { n.appendChild(1); 'none' } catch (e) { e.name }",
            "TypeError",
        ),
        (
            "try { n.appendChild(null); 'none' } catch (e) { e.name }",
            "TypeError",
        ),
        (
            "try { n.getAttribute({ toString() { throw new RangeError('no'); } }); 'none' } \
             catch (e) { e.name }",
            "RangeError",
        ),
    ] {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, value, "{source}");
        assert!(made >= 1, "{source}: a scope");
    }
    // Made once, V8 has them: none again.
    for (source, value) in [
        ("n.getAttribute('data-y')", "y"),
        ("n.firstChild.tagName", "B"),
        // A name's string is kept by its number, not as any string's.
        ("section.tagName", "SECTION"),
        // A string argument that doesn't lend its text (not flat yet, not
        // ASCII: Latin-1, two-byte) is copied with the isolate alone.
        ("n.getAttribute('data-' + 'z'.repeat(20))", "null"),
        ("n.hasAttribute('data-caf\\u00e9')", "false"),
        ("n.hasAttribute('\\u6587\\u5b57')", "false"),
        (
            "n.setAttribute('data-l', 'caf\\u00e9 cr\\u00e8me'); n.hasAttribute('data-l')",
            "true",
        ),
        (
            "n.setAttribute('data-w', '\\u6587\\u5b57'); n.hasAttribute('data-w')",
            "true",
        ),
    ] {
        assert_eq!(scopes(&mut env, source), (value.into(), 0), "{source}");
    }
    // What was copied is the text: Latin-1 and two-byte, read back.
    assert_eq!(
        env.eval("[n.getAttribute('data-l'), n.getAttribute('data-w'), n.getAttribute('data-l').length].join()"),
        "café crème,文字,10"
    );
    // And after V8 collected what it had, made again.
    env.full_gc();
    assert_eq!(
        env.eval("n.getAttribute('data-y') + n.firstChild.tagName"),
        "yB"
    );
}

/// A failed call's error is the call's, not a result it left before it
/// failed; a setter's value is the assignment's.
#[test]
fn a_plain_calls_error_and_a_setters_value_are_the_calls() {
    let mut env = env();
    assert_eq!(
        env.eval("try { n.insertBefore(p, d) } catch (e) { e.name }"),
        "NotFoundError"
    );
    assert_eq!(
        env.eval("(n.textContent = 'text') + n.textContent"),
        "texttext"
    );
    assert_eq!(env.eval("n.firstChild.nodeType"), "3");
    // Null for a nullable string is none; for a
    // `[LegacyNullToEmptyString]` one, the empty string.
    assert_eq!(env.eval("n.textContent = null; n.childNodes.length"), "0");
    assert_eq!(
        env.eval("n.innerHTML = '<i></i>'; n.innerHTML = null; n.innerHTML"),
        ""
    );
    assert_eq!(env.eval("n.textContent = undefined; n.textContent"), "");
    assert_eq!(
        env.eval("n.innerHTML = undefined; n.innerHTML"),
        "undefined"
    );
}

/// A plain member's receiver is checked against its function's signature
/// before its callback (which reads it as one of its interface's): another
/// object is V8's `TypeError`.
#[test]
fn a_plain_members_receiver_is_checked_by_its_signature() {
    let mut env = env();
    for source in [
        "n.__lookupGetter__('nodeType').call({})",
        "n.getAttribute.call({}, 'id')",
        "n.getAttribute.call(new Event('x'), 'id')",
        "n.appendChild.call(null, p)",
    ] {
        assert_eq!(
            env.eval(&format!(
                "try {{ {source}; 'none' }} catch (e) {{ e.name }}"
            )),
            "TypeError",
            "{source}"
        );
    }
}

/// A member that makes a node has its wrapper made ahead with no scope,
/// once the realm has the interface's boilerplate (the first of an
/// interface instantiates its template, in a scope).
#[test]
fn a_new_nodes_wrapper_is_made_with_no_scope() {
    let mut env = env();
    env.eval("d.createElement('span'); d.createTextNode('t'); d.createComment('c'); d.createDocumentFragment(); p.cloneNode(false);");
    for source in [
        "d.createElement('span')",
        "d.createTextNode('t')",
        "d.createComment('c')",
        "d.createDocumentFragment()",
        "p.cloneNode(false)",
    ] {
        let wrappers = env.wrappers_made();
        let made = only_scopes(&mut env, &format!("var made = {source};"));
        assert_eq!(made, 0, "{source}");
        assert_eq!(env.wrappers_made() - wrappers, 1, "{source}: its wrapper");
        assert_eq!(env.eval("made instanceof Node"), "true", "{source}");
    }
    // An interface the realm made none of yet: its boilerplate, in a scope.
    assert!(only_scopes(&mut env, "d.createElement('table')") >= 1);
    assert_eq!(only_scopes(&mut env, "d.createElement('table')"), 0);
}

/// The names `source` told by their strings' identity as it ran, and its
/// value.
fn by_identity(env: &mut Env, source: &str) -> (String, u64) {
    let before = dom_js::names_by_identity_for_testing().expect("a debug build");
    let value = env.eval(source);
    let after = dom_js::names_by_identity_for_testing().expect("a debug build");
    (value, after - before)
}

/// `createElement`'s name is told by its string's identity once its text
/// told it: a literal's (internalized) plain name, lowercase with no
/// hyphen. Any other is told by its text each time, and makes the same
/// element.
#[test]
fn a_literal_element_name_is_told_by_its_strings_identity() {
    let mut env = env();
    let describe = "(e => e.localName + ' ' + e.tagName + ' ' + e.namespaceURI.slice(-5) + ' ' + \
                    Object.getPrototypeOf(e).constructor.name)";
    env.eval(&format!(
        "var describe = {describe}; var half = 'sp'; var text = () => half + 'an'; \
         var error = f => {{ try {{ return describe(f()); }} catch (e) {{ return e.name; }} }};"
    ));
    for (source, value, first, again) in [
        // By its text the first time, by its identity after.
        (
            "d.createElement('span')",
            "span SPAN xhtml HTMLSpanElement",
            0,
            1,
        ),
        (
            "d.createElement('table')",
            "table TABLE xhtml HTMLTableElement",
            0,
            1,
        ),
        // The same literal elsewhere is the same string.
        (
            "(() => d.createElement('span'))()",
            "span SPAN xhtml HTMLSpanElement",
            1,
            1,
        ),
        // A string made as script runs isn't internalized.
        (
            "d.createElement(text())",
            "span SPAN xhtml HTMLSpanElement",
            0,
            0,
        ),
        // Not plain: lowercased, a custom element's, a name no element had.
        (
            "d.createElement('SPAN')",
            "span SPAN xhtml HTMLSpanElement",
            0,
            0,
        ),
        (
            "d.createElement('Span')",
            "span SPAN xhtml HTMLSpanElement",
            0,
            0,
        ),
        (
            "d.createElement('my-span')",
            "my-span MY-SPAN xhtml HTMLElement",
            0,
            0,
        ),
        (
            "d.createElement('spanx')",
            "spanx SPANX xhtml HTMLUnknownElement",
            0,
            0,
        ),
        // Not an element's name at all, and one that is only an attribute's.
        (
            "error(() => d.createElement(''))",
            "InvalidCharacterError",
            0,
            0,
        ),
        (
            "error(() => d.createElement('a b'))",
            "InvalidCharacterError",
            0,
            0,
        ),
        (
            "d.createElement('href')",
            "href HREF xhtml HTMLUnknownElement",
            0,
            1,
        ),
        // Not a string: converted, then by its text.
        (
            "d.createElement(null)",
            "null NULL xhtml HTMLUnknownElement",
            0,
            0,
        ),
        (
            "d.createElement({ toString: () => 'span' })",
            "span SPAN xhtml HTMLSpanElement",
            0,
            0,
        ),
    ] {
        for (told, round) in [(first, "first"), (again, "again"), (again, "a third time")] {
            let (made, by_identity) = by_identity(
                &mut env,
                &format!("describe({source})").replace("describe(error", "(error"),
            );
            assert_eq!(made, value, "{source} {round}");
            assert_eq!(by_identity, told, "{source} {round}");
        }
    }
    // The name's string is the argument: kept, and still it after GCs that
    // move and would collect it.
    env.eval("var kept = d.createElement('article'); var name = kept.localName;");
    for _ in 0..3 {
        env.minor_gc();
        env.full_gc();
    }
    assert_eq!(
        by_identity(&mut env, "describe(d.createElement('article'))"),
        ("article ARTICLE xhtml HTMLElement".to_owned(), 1)
    );
    assert_eq!(
        env.eval("name === 'article' && kept.localName === name"),
        "true"
    );
}

/// Every plain name, twice over: more names than some slots hold (two
/// whose hashes share a slot take it in turn), each one's element its own.
#[test]
fn names_that_share_a_slot_make_their_own_elements() {
    let mut env = env();
    let plain: Vec<&str> = (0..)
        .map_while(dom::names::fixed_text)
        .zip(0..)
        .filter(|&(_, id)| dom_api::typed::is_plain_element_name(id))
        .map(|(name, _)| name)
        .collect();
    assert!(plain.len() > 300, "{} plain names", plain.len());
    assert!(plain.contains(&"div") && !plain.contains(&"") && !plain.contains(&"aria-label"));
    let names = plain
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    // Literals, each its own call site's.
    let calls = plain
        .iter()
        .map(|name| format!("d.createElement('{name}').localName"))
        .collect::<Vec<_>>()
        .join(",");
    env.eval(&format!(
        "var names = [{names}]; var make = () => [{calls}];"
    ));
    let (first, told_first) = by_identity(&mut env, "make().join() === names.join()");
    assert_eq!(first, "true");
    let (again, told_again) = by_identity(&mut env, "make().join() === names.join()");
    assert_eq!(again, "true");
    // What the env made before is found at once. Of the rest, those alone
    // in their slots: two that share one each take it from the other.
    let all = u64::try_from(plain.len()).unwrap();
    assert!(
        told_first <= 2,
        "{told_first}: body and p alone were told before"
    );
    assert!(
        told_again > all / 8 && told_again < all,
        "{told_again} of {all}"
    );
    assert_eq!(
        env.eval("names.every(n => { var a = d.createElement(n), b = machopoDom.createDocument().createElement(n); \
                  return a.localName === n && Object.getPrototypeOf(a) === Object.getPrototypeOf(b); })"),
        "true"
    );
}

/// An attribute's qualified name is told by its string's identity once its
/// text told it: a literal's plain name, lowercase with no colon. Any
/// other is told by its text each time, to the same end.
#[test]
fn a_literal_attribute_name_is_told_by_its_strings_identity() {
    let mut env = env();
    env.eval(
        "var e = d.createElement('div'); var half = 'ti'; var text = () => half + 'tle'; \
         var error = f => { try { return String(f()); } catch (e) { return e.name; } }; \
         var svg = d.createElementNS('http://www.w3.org/2000/svg', 'svg');",
    );
    for (source, value, first, again) in [
        // By its text the first time, by its identity after; each member
        // finds what another told.
        ("e.setAttribute('title', 'a')", "undefined", 0, 1),
        ("e.getAttribute('title')", "a", 1, 1),
        ("e.hasAttribute('title')", "true", 1, 1),
        ("e.toggleAttribute('hidden', true)", "true", 0, 1),
        ("e.toggleAttribute('hidden', false)", "false", 1, 1),
        ("e.removeAttribute('title')", "undefined", 1, 1),
        ("e.getAttribute('title')", "null", 1, 1),
        // A name with a hyphen is an attribute's as any.
        (
            "e.setAttribute('aria-label', 'l'), e.getAttribute('aria-label')",
            "l",
            1,
            2,
        ),
        // A string made as script runs isn't internalized.
        (
            "e.setAttribute(text(), 'b'), e.getAttribute(text())",
            "b",
            0,
            0,
        ),
        ("e.getAttribute('title')", "b", 1, 1),
        // Not plain: lowercased for an HTML element, one with a colon, a
        // name that is no fixed one.
        ("e.getAttribute('TITLE')", "b", 0, 0),
        (
            "e.setAttribute('Lang', 'en'), e.getAttribute('lang')",
            "en",
            0,
            1,
        ),
        ("e.getAttribute('xlink:href')", "null", 0, 0),
        (
            "e.setAttribute('data-told-by-text', 'd'), e.getAttribute('data-told-by-text')",
            "d",
            0,
            0,
        ),
        // A name that is none yet: no attribute's, till one is set.
        (
            "[e.getAttribute('nosuchname'), e.hasAttribute('nosuchname'), e.removeAttribute('nosuchname')].join()",
            ",false,",
            0,
            0,
        ),
        (
            "e.setAttribute('nosuchname', 'n'), e.getAttribute('nosuchname')",
            "n",
            0,
            0,
        ),
        // Not valid, known or not: thrown where a name is checked, none
        // found where it isn't.
        (
            "error(() => e.setAttribute('', 'x'))",
            "InvalidCharacterError",
            0,
            0,
        ),
        (
            "error(() => e.setAttribute('a b', 'x'))",
            "InvalidCharacterError",
            0,
            0,
        ),
        (
            "error(() => e.toggleAttribute('a=b'))",
            "InvalidCharacterError",
            0,
            0,
        ),
        ("error(() => e.getAttribute('a b'))", "null", 0, 0),
        // Not a string: converted, then by its text.
        (
            "e.setAttribute(null, 'z'), e.getAttribute({ toString: () => 'null' })",
            "z",
            0,
            0,
        ),
        // An element that isn't an HTML one keeps a name's case: the
        // lowercase literal names another attribute.
        (
            "svg.setAttribute('viewBox', '0 0 1 1'), [svg.getAttribute('viewBox'), svg.getAttribute('viewbox')].join()",
            "0 0 1 1,",
            0,
            0,
        ),
        (
            "svg.setAttribute('width', '3'), svg.getAttribute('width')",
            "3",
            1,
            2,
        ),
    ] {
        for (told, round) in [(first, "first"), (again, "again"), (again, "a third time")] {
            let (got, by_identity) = by_identity(&mut env, &format!("String(({source}))"));
            assert_eq!(got, value, "{source} {round}");
            assert_eq!(by_identity, told, "{source} {round}");
        }
    }
    // An element's names and an attribute's are told apart: each kind by
    // its own text first.
    assert_eq!(
        by_identity(&mut env, "d.createElement('title').localName").1,
        0
    );
    assert_eq!(
        by_identity(&mut env, "d.createElement('title').localName").1,
        1
    );
    env.eval("d.createElement('summary')");
    assert_eq!(by_identity(&mut env, "e.getAttribute('summary')").1, 0);
    assert_eq!(by_identity(&mut env, "e.getAttribute('summary')").1, 1);
    // A known name names the first attribute with that qualified name:
    // not one with a prefix, and one in a namespace with none.
    assert_eq!(
        env.eval(
            "var q = d.createElement('div'); q.getAttribute('title'); \
             q.setAttributeNS('urn:x', 'x:title', 'prefixed'); var before = q.getAttribute('title'); \
             q.setAttributeNS('urn:y', 'title', 'namespaced'); \
             [before, q.getAttribute('title'), q.getAttribute('x:title'), q.hasAttribute('title'), \
              (q.setAttribute('title', 'set'), q.getAttributeNS('urn:y', 'title')), q.attributes.length, \
              (q.removeAttribute('title'), q.attributes.length), q.getAttribute('title'), \
              (q.setAttribute('title', 'new'), q.getAttributeNS(null, 'title')), q.attributes[1].name].join()"
        ),
        ",namespaced,prefixed,true,set,2,1,,new,title"
    );
    // After GCs that move and would collect the name's string.
    for _ in 0..3 {
        env.minor_gc();
        env.full_gc();
    }
    assert_eq!(
        by_identity(&mut env, "e.getAttribute('title')"),
        ("b".to_owned(), 1)
    );
}

/// Every plain attribute name, twice over, set, read and removed: more
/// names than slots, each one's attribute its own.
#[test]
fn attribute_names_that_share_a_slot_name_their_own_attributes() {
    let mut env = env();
    let plain: Vec<&str> = (0..)
        .map_while(dom::names::fixed_text)
        .zip(0..)
        .filter(|&(_, id)| dom_api::typed::is_plain_attribute_name(id))
        .map(|(name, _)| name)
        .collect();
    assert!(plain.len() > 1024, "{} plain names", plain.len());
    assert!(plain.contains(&"aria-label") && plain.contains(&"class"));
    assert!(!plain.contains(&"") && !plain.contains(&"viewBox") && !plain.contains(&"xlink:href"));
    let calls = |member: &str, more: &str| {
        plain
            .iter()
            .map(|name| format!("e.{member}('{name}'{more})"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let names = plain
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    env.eval(&format!(
        "var e = d.createElement('div'); var names = [{names}]; \
         var set = () => [{}]; var get = () => [{}]; var has = () => [{}]; var remove = () => [{}];",
        calls("setAttribute", &", 'v of ' + '".replace("'v of ' + '", "'v'")),
        calls("getAttribute", ""),
        calls("hasAttribute", ""),
        calls("removeAttribute", ""),
    ));
    let all = u64::try_from(plain.len()).unwrap();
    for round in 0..2 {
        let (ok, told) = by_identity(
            &mut env,
            "set(); names.forEach((n, i) => e.setAttribute(n, 'v' + i)); \
             var ok = get().every((v, i) => v === 'v' + i) && has().every(h => h) \
               && e.attributes.length === names.length \
               && names.every((n, i) => e.attributes[i].name === n); \
             remove(); ok && e.attributes.length === 0 && get().every(v => v === null) && !has().some(h => h)",
        );
        assert_eq!(ok, "true", "round {round}");
        // Those alone in their slots, of six literals of each name.
        assert!(
            told > all / 2 && told < all * 6,
            "round {round}: {told} of {all}"
        );
    }
}

/// A member that leaves script to run makes a scope for each call into
/// script, and none when it calls none: a dispatch that finds no listener
/// runs as any other member.
#[test]
fn a_member_that_runs_script_makes_a_scope_for_each_call_into_script() {
    let mut env = env();
    env.eval(
        "var ev = new Event('x'); var heard = 0; n.addEventListener('x', () => heard++); \
         n.dispatchEvent(ev); var two = d.createElement('i'); \
         two.addEventListener('x', () => heard++); two.addEventListener('x', () => heard++); two.dispatchEvent(ev);",
    );
    for (source, value, scopes_made) in [
        ("n.dispatchEvent(ev)", "true", 1),
        ("two.dispatchEvent(ev)", "true", 2),
        // No listener of its own, and the event doesn't bubble.
        ("p.dispatchEvent(ev)", "true", 0),
    ] {
        let made = only_scopes(&mut env, source);
        assert_eq!(env.eval(source), value, "{source}");
        assert_eq!(made, scopes_made, "{source}");
    }
    assert_eq!(env.eval("heard"), "9");
}

/// Number and boolean arguments that are numbers and booleans, and
/// objects that aren't nodes (as arguments, and as results that have
/// wrappers), need no scope either.
#[test]
fn numbers_booleans_and_objects_need_no_scope() {
    let mut env = env();
    env.eval(
        "var t = d.createTextNode('abcdef'); n.appendChild(t); var list = n.childNodes; \
         var classes = n.classList; var r = d.createRange(); var r2 = d.createRange();",
    );
    // Each with whether it returns at once (a new string doesn't).
    let calls = [
        ("t.substringData(1, 3)", "bcd", false),
        ("list.item(0) === p", "true", true),
        ("list.item(7)", "null", true),
        ("n.childNodes === list", "true", true),
        ("n.classList === classes", "true", true),
        ("n.toggleAttribute('hidden', true)", "true", true),
        ("n.toggleAttribute('hidden', false)", "false", true),
        ("n.toggleAttribute('hidden')", "true", true),
        ("n.toggleAttribute('hidden')", "false", true),
        ("r.compareBoundaryPoints(0, r2)", "0", true),
        ("t.compareDocumentPosition(p)", "2", true),
        ("n.cloneNode(false) !== n", "true", false),
    ];
    env.eval("var held = [];");
    for (source, _, _) in calls {
        env.eval(&format!("held.push({source})"));
    }
    for (source, value, at_once) in calls {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, value, "{source}");
        if at_once {
            assert_eq!(made, 0, "{source}");
        }
    }
}

/// A boolean argument that is nothing or a small integer is told by the
/// value alone, as a boolean is: no scope. An optional one left out is
/// undefined (`arc`'s `counterclockwise`, which most calls leave out).
#[test]
fn a_boolean_argument_of_nothing_or_a_small_integer_needs_no_scope() {
    let mut env = Env::window("about:blank");
    env.eval(
        "document.appendChild(document.createElement('html')).appendChild(document.createElement('body')); \
         n = document.body; ctx = document.createElement('canvas').getContext('2d'); 0",
    );
    for (source, value) in [
        ("n.toggleAttribute('hidden', 1)", "true"),
        ("n.toggleAttribute('hidden', 0)", "false"),
        ("n.toggleAttribute('hidden', -1)", "true"),
        ("n.toggleAttribute('hidden', null)", "false"),
        ("n.toggleAttribute('hidden', true)", "true"),
        ("n.toggleAttribute('hidden', undefined)", "false"),
        (
            "ctx.beginPath(); ctx.arc(5, 5, 3, 0, 3); ctx.isPointInPath(5, 7)",
            "true",
        ),
        (
            "ctx.beginPath(); ctx.arc(5, 5, 3, 0, 3, 0); ctx.isPointInPath(5, 7)",
            "true",
        ),
        (
            "ctx.beginPath(); ctx.arc(5, 5, 3, 0, 3, 1); ctx.isPointInPath(5, 7)",
            "false",
        ),
    ] {
        let before = crate::env::info_scopes();
        let found = env.eval(source);
        assert_eq!(found, value, "{source}");
        assert_eq!(crate::env::info_scopes(), before, "{source}: no scope");
    }
    // Anything else is V8's `ToBoolean`, in a scope.
    for (source, value) in [
        ("n.toggleAttribute('hidden', 0.5)", "true"),
        ("n.toggleAttribute('hidden', NaN)", "false"),
        ("n.toggleAttribute('hidden', 'x')", "true"),
    ] {
        let before = crate::env::info_scopes();
        assert_eq!(env.eval(source), value, "{source}");
        assert!(crate::env::info_scopes() > before, "{source}: a scope");
    }
}

/// An argument that isn't a number or a boolean is converted by the whole
/// front end (`ToNumber`, which may run script; `ToBoolean`), with what
/// WebIDL gives: a negative `unsigned long` wraps, a `double` that isn't
/// finite is a `TypeError` where it must be, an object of another type is
/// one too; an object with no wrapper has one made.
#[test]
fn numbers_booleans_and_objects_converted_or_made_make_a_scope() {
    let mut env = env();
    env.eval("var t = d.createTextNode('abcdef'); n.appendChild(t); var r = d.createRange();");
    for (source, value) in [
        ("t.substringData('1', { valueOf() { return 3; } })", "bcd"),
        ("t.substringData(1.9, 3.2)", "bcd"),
        ("t.substringData(4294967297, 2)", "bc"),
        ("n.toggleAttribute('hidden', '')", "false"),
        ("n.toggleAttribute('hidden', {})", "true"),
        (
            "try { r.compareBoundaryPoints(0, n); 'none' } catch (e) { e.name }",
            "TypeError",
        ),
        (
            "try { r.compareBoundaryPoints(0, null); 'none' } catch (e) { e.name }",
            "TypeError",
        ),
        (
            "try { r.setStart(n, { valueOf() { throw new RangeError('no'); } }); 'none' } catch (e) { e.name }",
            "RangeError",
        ),
        ("d.createElement('div').childNodes.length", "0"),
        ("d.createElement('div').classList.length", "0"),
    ] {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, value, "{source}");
        assert!(made >= 1, "{source}: a scope");
    }
    // Numbers as they are: a small integer, another number; one that
    // isn't finite where it must be is a `TypeError`. Strings to the
    // call's last argument.
    assert_eq!(
        env.eval(
            "var i = d.createElement('input'); i.type = 'number'; i.valueAsNumber = 7; \
             var seven = i.value; i.valueAsNumber = 1.5; seven + ' ' + i.value"
        ),
        "7 1.5"
    );
    assert_eq!(
        env.eval("try { d.createElement('meter').value = Infinity; 'none' } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(env.eval("n.classList.add('a', 'b'); n.className"), "a b");
    // A small negative integer wraps with no conversion; a number that is
    // no small integer is read as it is.
    assert_eq!(
        env.eval("try { t.substringData(-1, 1) } catch (e) { e.name }"),
        "IndexSizeError"
    );
    assert_eq!(scopes(&mut env, "n.scrollTop = 1e3; 0").1, 0);
}

/// A member that always makes a node has its wrapper made ahead of the
/// operation and made the node's in it: `createElement` (of the interface
/// its name has), the other `create*`, `splitText`, and `cloneNode` (of
/// the interface `this` is of, whatever the node).
#[test]
fn a_new_nodes_wrapper_is_made_ahead() {
    let mut env = Env::window("https://example.test/");
    env.eval(
        "var d = document; var n = d.createElement('body'); var t = d.createTextNode('abcdef'); \
         var f = d.createDocumentFragment(); var p = n.appendChild(d.createElement('p')); \
         var held = []; 0",
    );
    for (source, value) in [
        ("d.createElement('div')", "[object HTMLDivElement]"),
        ("d.createElement('x-y')", "[object HTMLElement]"),
        ("d.createElement('nonsuch')", "[object HTMLUnknownElement]"),
        ("d.createTextNode('t')", "[object Text]"),
        ("d.createComment('c')", "[object Comment]"),
        ("d.createDocumentFragment()", "[object DocumentFragment]"),
        ("t.splitText(3)", "[object Text]"),
        ("n.cloneNode(false)", "[object HTMLBodyElement]"),
        ("n.cloneNode(true)", "[object HTMLBodyElement]"),
        ("p.cloneNode()", "[object HTMLParagraphElement]"),
        ("t.cloneNode(true)", "[object Text]"),
        ("f.cloneNode(true)", "[object DocumentFragment]"),
        // (A window's document is an `HTMLDocument`; its copy is a
        // `Document`, as it was before its wrapper was made ahead.)
        ("d.cloneNode(false)", "[object Document]"),
    ] {
        let (ahead, wasted) = (env.wrappers_ahead(), env.wrappers_wasted());
        let (found, made) = scopes(
            &mut env,
            &format!("held.push({source}); Object.prototype.toString.call(held.at(-1))"),
        );
        assert_eq!(found, value, "{source}");
        assert_eq!(env.wrappers_ahead(), ahead + 1, "{source}: made ahead");
        assert_eq!(env.wrappers_wasted(), wasted, "{source}: none wasted");
        // The wrapper's scope (and one more when the call is the one
        // that tells V8 the DOM's heap grew).
        assert!((1..=2).contains(&made), "{source}: {made} scopes");
    }
    // The copy is the node's own wrapper from then on, and a copy's
    // children have none until they are read.
    assert_eq!(
        env.eval(
            "var copy = n.cloneNode(true); [copy !== n, copy.firstChild.tagName, \
             copy.firstChild === copy.firstChild, copy.parentNode].join()"
        ),
        "true,P,true,"
    );
}

/// A wrapper made ahead that isn't of the node's interface after all is
/// wasted, and the node's made after the operation: an uppercase name
/// (lowercased in the operation), an XML document's element; a custom
/// element is constructed after it.
#[test]
fn a_wrapper_made_ahead_of_another_interface_is_made_again() {
    let mut env = Env::window("https://example.test/");
    env.eval(
        "var d = document; var x = d.implementation.createDocument(null, 'r'); \
         customElements.define('c-e', class extends HTMLElement { constructor() { super(); this.made = 1; } }); 0",
    );
    for (source, value, wastes) in [
        ("d.createElement('DIV')", "[object HTMLDivElement]", 1),
        ("x.createElement('div')", "[object Element]", 1),
        (
            "d.createElementNS('http://www.w3.org/1999/xhtml', 'div')",
            "[object HTMLDivElement]",
            1,
        ),
        ("d.createElement('c-e')", "[object HTMLElement]", 0),
    ] {
        let (ahead, wasted) = (env.wrappers_ahead(), env.wrappers_wasted());
        assert_eq!(
            env.eval(&format!("Object.prototype.toString.call({source})")),
            value,
            "{source}"
        );
        assert_eq!(
            env.wrappers_ahead(),
            ahead,
            "{source}: not the one made ahead"
        );
        assert_eq!(env.wrappers_wasted(), wasted + wastes, "{source}");
    }
    assert_eq!(env.eval("d.createElement('c-e').made"), "1");
}

/// Nodes and strings, as many as the call gives (`append`'s), are taken
/// as they are: a node its wrapper, a string lent; what is neither is
/// converted (`ToString`, which may run script, in the arguments' order)
/// by the whole front end. So is `add`'s element or number.
#[test]
fn nodes_or_strings_are_taken_as_they_are() {
    let mut env = env();
    env.eval(
        "var a = d.createElement('a'), b = d.createElement('b'), c = d.createElement('c'); \
         var box = d.createElement('div'); \
         var text = () => Array.from(box.childNodes, (n) => n.nodeName + (n.data ?? '')).join(',');",
    );
    let calls = [
        ("box.append(a, b)", "A,B"),
        ("box.append()", "A,B"),
        ("box.prepend(c)", "C,A,B"),
        ("a.after(c)", "A,C,B"),
        ("b.before(a)", "C,A,B"),
        ("c.replaceWith(b, c)", "B,C,A"),
        ("box.replaceChildren(a)", "A"),
        ("box.replaceChildren()", ""),
    ];
    // Without a scope, each; then again for what it does (reading the
    // children between two leaves the next call the DOM's heap's growth
    // to report, with a scope).
    for (source, _) in calls {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, "undefined", "{source}");
        assert_eq!(made, 0, "{source}");
    }
    assert_eq!(env.eval("text()"), "");
    for (source, children) in calls {
        env.eval(source);
        assert_eq!(env.eval("text()"), children, "{source}");
    }
    // A string makes a text node (no wrapper: nothing of V8's); what is
    // neither is converted, in order.
    assert_eq!(
        env.eval("box.append('x', a, 'y'); text()"),
        "#textx,A,#texty"
    );
    assert_eq!(
        env.eval(
            "var order = []; \
             box.replaceChildren({ toString() { order.push(1); return 'one'; } }, b, 7, null, \
                 { toString() { order.push(2); return 'two'; } }); \
             text() + ' ' + order"
        ),
        "#textone,B,#text7,#textnull,#texttwo 1,2"
    );
    assert_eq!(
        env.eval(
            "try { box.append(a, { toString() { throw new RangeError('no'); } }); 'none' } \
             catch (e) { e.name + ' ' + text() }"
        ),
        "RangeError #textone,B,#text7,#textnull,#texttwo"
    );
    // `add`'s `before`: an element, a number (a small integer as it is,
    // another converted), none.
    env.eval(
        "var s = d.createElement('select'); \
         var o = (v) => { var o = d.createElement('option'); o.value = v; return o; }; \
         var first = o('1'); var values = () => Array.from(s.options, (o) => o.value).join(',');",
    );
    for (source, values) in [
        ("s.add(first)", "1"),
        ("s.add(o('2'), null)", "1,2"),
        ("s.add(o('0'), first)", "0,1,2"),
        ("s.add(o('x'), 1)", "0,x,1,2"),
        ("s.add(o('y'), '1')", "0,y,x,1,2"),
        ("s.add(o('z'), 1.5)", "0,z,y,x,1,2"),
    ] {
        assert_eq!(env.eval(source), "undefined", "{source}");
        assert_eq!(env.eval("values()"), values, "{source}");
    }
    env.eval("var last = o('v'); s.id;");
    for source in [
        "s.add(last, 2)",
        "s.add(last, first)",
        "s.add(last)",
        "s.add(last, null)",
    ] {
        assert_eq!(
            scopes(&mut env, source),
            ("undefined".to_owned(), 0),
            "{source}"
        );
    }
    let (_, made) = scopes(&mut env, "s.add(last, 1.5)");
    assert!(
        made >= 1,
        "a number that isn't a small integer is converted"
    );
}

/// An indexed getter's interceptor (`list[i]`) takes the path with the
/// callback's info alone: its index read as the number it is, an item
/// that has a wrapper given with no scope. No item (past the end: null,
/// or an empty string) isn't intercepted, so the property is undefined
/// (V8 looks on the prototype).
#[test]
fn an_indexed_getter_is_given_the_info_alone() {
    let mut env = env();
    env.eval(
        "var t = d.createTextNode('x'); n.appendChild(t); n.className = 'a b'; \
         var list = n.childNodes, kids = n.children, classes = n.classList, attrs = n.attributes; \
         var held = [list[0], list[1], kids[0], attrs[0], attrs[1], classes[0], classes[1]];",
    );
    for (source, value) in [
        ("list[0] === p", "true"),
        ("list[1] === t", "true"),
        ("list[2]", "undefined"),
        ("list[4294967294]", "undefined"),
        ("kids[0] === p", "true"),
        ("kids[1]", "undefined"),
        ("attrs[0] === held[3]", "true"),
        ("attrs[5]", "undefined"),
        ("classes[0]", "a"),
        ("classes[1]", "b"),
        ("classes[2]", "undefined"),
    ] {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, value, "{source}");
        assert_eq!(made, 0, "{source}");
    }
    // What the interceptor's other callbacks tell is as before: the
    // indices there are, in order; none past the end; read-only.
    for (source, value) in [
        ("list[0] === list.item(0)", "true"),
        // An empty string is no item (a style's `item` past its end).
        ("n.style[0]", "undefined"),
        ("n.style.item(0)", ""),
        ("n.style.color = 'red'; n.style[0]", "color"),
        ("0 in list", "true"),
        ("2 in list", "false"),
        ("Object.keys(list).join()", "0,1"),
        ("[...list].length", "2"),
        (
            "Array.prototype.map.call(kids, (k) => k.localName).join()",
            "p",
        ),
        ("list[0] = 7; list[0] === p", "true"),
        ("Object.getOwnPropertyDescriptor(list, 0).writable", "false"),
        ("list['0'] === p", "true"),
        ("list[-1]", "undefined"),
        ("list[0.5]", "undefined"),
        // An item with no wrapper yet has one made (a scope), the same
        // one after.
        ("d.createElement('ul').childNodes[0]", "undefined"),
        (
            "var ul = d.createElement('ul'); ul.innerHTML = '<li></li>'; \
             var li = ul.childNodes[0]; li === ul.childNodes[0] && li.localName",
            "li",
        ),
    ] {
        assert_eq!(env.eval(source), value, "{source}");
    }
    env.eval("var fresh = d.createElement('ol'); fresh.innerHTML = '<li></li>'; var freshList = fresh.childNodes;");
    let (found, made) = scopes(&mut env, "freshList[0].localName");
    assert_eq!(found, "li");
    assert!(made >= 1, "a wrapper made for the item");
}

/// A named property's getter and setter (`dataset.a`, `children.px`) each
/// have a callback of their own given the interceptor's info alone: a
/// name that is a property gives it with no scope (a wrapper it has, a
/// string V8 has, V8's empty string), one that isn't is not intercepted
/// (the object's own, its prototypes'); a setter that doesn't take the
/// name leaves an ordinary property. The rest is as before: `in`, the
/// names listed, `delete`, a number as a name.
#[test]
fn a_named_getter_and_setter_are_given_the_info_alone() {
    let mut env = env();
    env.eval(
        "p.id = 'px'; n.setAttribute('data-a', '1'); n.setAttribute('data-empty', ''); \
         var kids = n.children, attrs = n.attributes, ds = n.dataset, st = n.style; \
         var held = [kids.px, attrs.id, attrs['data-a'], ds.a];",
    );
    for (source, value) in [
        ("kids.px === p", "true"),
        ("kids.nope", "undefined"),
        ("attrs.id === held[1]", "true"),
        ("attrs.nope", "undefined"),
        ("ds.a", "1"),
        ("ds.nope", "undefined"),
        // An empty string is a value: V8's own.
        ("ds.empty === ''", "true"),
        ("st.color === ''", "true"),
        ("n.title === ''", "true"),
        // Not a named property: the prototype's.
        ("typeof kids.item", "function"),
        ("kids.length", "1"),
        ("typeof ds.toString", "function"),
    ] {
        let (found, made) = scopes(&mut env, source);
        assert_eq!(found, value, "{source}");
        assert_eq!(made, 0, "{source}");
    }
    for (source, value) in [
        // Set: the attribute, the declaration; read back.
        (
            "ds.b = 'two'; n.getAttribute('data-b') + ' ' + ds.b",
            "two two",
        ),
        ("ds.a = 7; ds.a", "7"),
        ("ds.camelCase = 'x'; n.getAttribute('data-camel-case')", "x"),
        (
            "st.color = 'red'; st.color + ' ' + n.getAttribute('style')",
            "red color: red;",
        ),
        ("st.color = null; st.color === ''", "true"),
        // A name the setter doesn't take is an ordinary property.
        (
            "st.notAProperty = 5; st.notAProperty + ' ' + Object.hasOwn(st, 'notAProperty')",
            "5 true",
        ),
        ("n.getAttribute('style')", ""),
        // A setter that throws.
        (
            "try { ds['a-b'] = 1; 'none' } catch (e) { e.name }",
            "SyntaxError",
        ),
        // The rest of the interceptor: as before.
        ("'a' in ds", "true"),
        ("'nope' in ds", "false"),
        ("Object.keys(ds).join()", "a,empty,b,camelCase"),
        ("delete ds.b; ds.b", "undefined"),
        (
            "ds[9] = 'nine'; ds[9] + ' ' + n.getAttribute('data-9')",
            "nine nine",
        ),
        ("ds[Symbol.iterator]", "undefined"),
        ("Object.getOwnPropertyDescriptor(ds, 'a').value", "7"),
        ("Object.defineProperty(ds, 'c', { value: 'd' }); ds.c", "d"),
        // A named item with no wrapper yet has one made, the same after.
        (
            "var fresh = d.createElement('div'); fresh.innerHTML = '<b id=q></b>'; \
             var q = fresh.children.q; q === fresh.children.q && q.localName",
            "b",
        ),
    ] {
        assert_eq!(env.eval(source), value, "{source}");
    }
    env.eval("var late = d.createElement('div'); late.innerHTML = '<i id=w></i>'; var lateKids = late.children;");
    // (Nothing else in these: only the getter's or the setter's own
    // scope is counted.)
    let (found, made) = scopes(&mut env, "var w = lateKids.w; 0");
    assert_eq!(found, "0");
    assert!(made >= 1, "a wrapper made for the item");
    // A setter's value that isn't a string is converted, in a scope; one
    // that is a string, of a name the object has already, needs none.
    let (found, made) = scopes(&mut env, "ds.z = 8; 0");
    assert_eq!(found, "0");
    assert!(made >= 1, "the value converted");
    env.eval("ds.a = 'q'; ds.a = 'q';");
    let (found, made) = scopes(&mut env, "ds.a = 'q'; 0");
    assert_eq!(found, "0");
    assert_eq!(made, 0, "a string's set");
    assert_eq!(env.eval("ds.a + ds.z"), "q8");
}

/// A constructor's new object is the wrapper of what it constructs: one
/// wrapper made, counted as any other, and none made again as the object
/// is given back.
#[test]
fn a_constructed_objects_wrapper_is_counted() {
    let mut env = env();
    let before = env.wrappers_made();
    assert_eq!(env.eval("var e = new Event('x'); e.type"), "x");
    assert_eq!(env.wrappers_made() - before, 1);
    assert_eq!(env.eval("n.dispatchEvent(e); e.target === n"), "true");
    assert_eq!(env.wrappers_made() - before, 1);
}

/// A traversal's method is tried first in one operation: without a filter
/// it walks there and gives its node with no scope, as a member that
/// calls no script does; with one it is the whole front end's (the filter
/// is script), and gives the same nodes.
#[test]
fn a_traversal_without_a_filter_walks_in_one_operation() {
    // (A window's realm: a filter is a callback, run only there.)
    let mut env = Env::window("https://example.test/page.html");
    env.eval(
        "var d = document; var html = d.documentElement || d.appendChild(d.createElement('html')); \
         var n = html.appendChild(d.createElement('body')); n.nodeType; \
         var root = d.createElement('div'); n.appendChild(root); \
         root.innerHTML = '<a><b></b>t</a><i></i><!--c-->'; \
         var all = []; (function walk(node) { all.push(node); for (var c = node.firstChild; c; c = c.nextSibling) walk(c); })(root); \
         var names = (nodes) => nodes.map((node) => node ? node.nodeName : 'null').join(); \
         var seen = 0; var filter = (node) => { seen++; return node.nodeName === 'B' ? 2 : 1; }; \
         var tw = d.createTreeWalker(root); var twe = d.createTreeWalker(root, 1); \
         var twf = d.createTreeWalker(root, 0xFFFFFFFF, filter); \
         var ni = d.createNodeIterator(root); var nif = d.createNodeIterator(root, 0xFFFFFFFF, filter); \
         var got;",
    );
    for (source, value) in [
        // Every method of a walker, from its root and from inside.
        (
            "got = [tw.nextNode(), tw.nextNode(), tw.nextNode(), tw.nextNode(), tw.nextNode(), tw.nextNode()]",
            "A,B,#text,I,#comment,null",
        ),
        (
            "got = [tw.previousNode(), tw.previousNode(), tw.parentNode(), tw.parentNode(), tw.parentNode()]",
            "I,#text,A,DIV,null",
        ),
        (
            "got = [tw.firstChild(), tw.firstChild(), tw.firstChild(), tw.nextSibling(), tw.nextSibling()]",
            "A,B,null,#text,null",
        ),
        (
            "got = [tw.previousSibling(), tw.previousSibling(), tw.parentNode(), tw.lastChild(), tw.lastChild()]",
            "B,null,A,#text,null",
        ),
        // What it shows is no script: elements alone.
        (
            "got = [twe.nextNode(), twe.nextNode(), twe.nextNode(), twe.nextNode()]",
            "A,B,I,null",
        ),
        (
            "got = [twe.previousNode(), twe.lastChild(), twe.parentNode(), twe.firstChild()]",
            "B,null,A,B",
        ),
        // An iterator, both ways.
        (
            "got = [ni.nextNode(), ni.nextNode(), ni.nextNode(), ni.previousNode(), ni.previousNode()]",
            "DIV,A,B,B,A",
        ),
        (
            "got = [ni.referenceNode, ni.pointerBeforeReferenceNode]",
            "A,true",
        ),
    ] {
        let (_, made) = scopes(&mut env, source);
        assert_eq!(made, 0, "{source}");
        assert_eq!(
            env.eval("names(got.map((x) => typeof x === 'boolean' ? { nodeName: String(x) } : x))"),
            value,
            "{source}"
        );
    }
    assert_eq!(env.eval("seen"), "0", "no filter was called");
    // With a filter (skipping `b`): script's, in a scope; the same walk.
    for (source, value, called) in [
        (
            "got = [twf.nextNode(), twf.nextNode(), twf.nextNode(), twf.nextNode(), twf.nextNode()]",
            "A,#text,I,#comment,null",
            true,
        ),
        ("got = [twf.parentNode(), twf.firstChild()]", "DIV,A", true),
        (
            "got = [nif.nextNode(), nif.nextNode(), nif.nextNode()]",
            "DIV,A,#text",
            true,
        ),
    ] {
        let seen: u64 = env.eval("seen").parse().unwrap();
        let (found, made) = scopes(&mut env, source);
        assert!(!found.starts_with("Exception"), "{source}: {found}");
        assert!(made >= 1, "{source}: a scope");
        assert_eq!(env.eval("names(got)"), value, "{source}");
        let now: u64 = env.eval("seen").parse().unwrap();
        assert_eq!(now > seen, called, "{source}: the filter was called");
    }
    // A filter that throws: the exception is the method's.
    assert_eq!(
        env.eval(
            "var bad = d.createTreeWalker(root, 0xFFFFFFFF, () => { throw new RangeError('no'); }); \
             try { bad.nextNode(); 'none' } catch (e) { e.name }"
        ),
        "RangeError"
    );
    // A node with no wrapper yet is given one, the same after.
    assert_eq!(
        env.eval(
            "root.innerHTML = '<u></u>'; var fresh = d.createTreeWalker(root); \
             var u = fresh.nextNode(); [u.nodeName, u === root.firstChild, fresh.currentNode === u].join()"
        ),
        "U,true,true"
    );
}

/// A node of the callback's realm with no wrapper is given one with no
/// scope: a copy of the realm's boilerplate of its interface, made the
/// node's in one operation. The first node of an interface in the realm
/// makes the boilerplate (the whole front end's, in a scope). The wrapper
/// is the node's from then on, and holds what script set on it across a
/// GC.
#[test]
fn a_nodes_wrapper_is_copied_from_its_realms_boilerplate_with_no_scope() {
    // (A window's realm: the node's realm is told by its document's
    // window, which the callback's global is.)
    let mut env = Env::window("https://example.test/page.html");
    env.eval(
        "var d = document; var html = d.documentElement || d.appendChild(d.createElement('html')); \
         var n = html.appendChild(d.createElement('body')); n.nodeType; \
         var root = d.createElement('div'); n.appendChild(root); \
         root.innerHTML = '<i></i><i></i><i></i><b></b>text<!--c-->'; var got; \
         var held = [root.firstChild];",
    );
    // (The first `<i>` made `HTMLElement`'s boilerplate; holding it and
    // each sibling reached stops V8's scavenge from dropping their
    // unmodified wrappers between iterations.)
    for (source, value, wrappers) in [
        ("got = root.firstChild.nextSibling", "I", 1),
        ("got = root.firstChild.nextSibling", "I", 0),
        ("got = root.firstChild.nextSibling.nextSibling", "I", 1),
        (
            "got = root.firstChild.nextSibling.nextSibling.nextSibling",
            "B",
            1,
        ),
    ] {
        let made_before = env.wrappers_made();
        let made = only_scopes(&mut env, source);
        assert_eq!(made, 0, "{source}: no scope");
        assert_eq!(env.wrappers_made() - made_before, wrappers, "{source}");
        assert_eq!(env.eval("held.push(got); got.nodeName"), value, "{source}");
    }
    // Another interface's first: its boilerplate, in a scope; the next of
    // it with none.
    let made = only_scopes(&mut env, "got = root.lastChild.previousSibling");
    assert!(made >= 1, "the first text node of the realm");
    assert_eq!(env.eval("got.nodeName"), "#text");
    env.eval("root.appendChild(d.createTextNode('more')); root.innerHTML += 'x<u></u>y'; 0");
    let made = only_scopes(&mut env, "got = root.lastChild");
    assert_eq!(made, 0, "a text node, of a boilerplate made already");
    assert_eq!(env.eval("got.data"), "y");
    // The wrapper is the node's own: the same each time, of the node's
    // interface, with what script set on it, across a GC.
    assert_eq!(
        env.eval(
            "var second = root.firstChild.nextSibling; second.mark = 7; \
             [second === root.childNodes[1], second instanceof HTMLElement, \
              Object.getPrototypeOf(second) === HTMLElement.prototype].join()"
        ),
        "true,true,true"
    );
    env.eval("second = null; got = null; held = null;");
    env.full_gc();
    assert_eq!(
        env.eval("root.firstChild.nextSibling.mark + ' ' + root.firstChild.nextSibling.nodeName"),
        "7 I"
    );
}
