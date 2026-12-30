//! HTML's ancestor revealing algorithm, as a navigation to a fragment runs
//! it: the closed `<details>` and the `hidden=until-found` around the target
//! opened from it outwards, `beforematch` before each of the latter, and
//! where it ends as a listener changes them; the same as the host traverses.

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::ScriptEngine;

use crate::history::Page;
use crate::scrolling::Logging;

/// A page with `html` in its body, whose `log` has what happens to `d*` (a
/// `<details>`) and `h*` (`hidden=until-found`): each `beforematch` as its
/// target and the window hear it, with what is still closed then.
fn page(html: &str) -> Page {
    let mut page = Page::new("https://example.test/a.html");
    page.load();
    page.eval(&format!(
        "document.body.innerHTML = {html:?}; var log = [];
         var $ = id => document.getElementById(id);
         var hiding = () => [...document.querySelectorAll('[id^=d], [id^=h]')]
           .filter(e => e.localName == 'details' && !e.open || e.hasAttribute('hidden'))
           .map(e => e.id).join('+') || 'none';
         addEventListener('popstate', () => log.push('popstate ' + hiding()));
         addEventListener('beforematch', e => log.push(
           [e.target.id, hiding(), e.bubbles, e.cancelable, e.composed, e.isTrusted].join(' ')));
         0"
    ));
    page
}

/// What `page`'s `log` has after `source`, and what is still closed.
fn after(page: &mut Page, source: &str) -> String {
    page.eval(source);
    page.eval("log.concat(hiding()).join(' / ')")
}

/// From the target outwards, its own `hidden` first and an element's before
/// the `<details>` it is in, past one that is open; once `popstate` fired,
/// before the setter returns.
#[test]
fn a_fragment_opens_what_hides_it() {
    let mut page = page(
        "<details id=d1><div id=h1 hidden=until-found><details id=d2>
           <p id=h2 hidden=UNTIL-Found><a name=t>t</a></p></details></div></details>
         <details id=d3><p id=h3 hidden=until-found>other</p></details>",
    );
    assert_eq!(
        after(&mut page, "location.hash = 't'"),
        "popstate d1+h1+d2+h2+d3+h3 / h2 d1+h1+d2+h2+d3+h3 true false false true \
         / h1 d1+h1+d3+h3 true false false true / d3+h3"
    );
    assert_eq!(
        page.eval("$('h2').hasAttribute('hidden') + ' ' + document.querySelector(':target').name"),
        "false t"
    );
    page.eval("$('d1').open = false; $('h1').hidden = 'until-found'; location.hash = ''; 0");
    assert_eq!(
        after(&mut page, "log = []; location.hash = 't'"),
        "popstate d1+h1+d3+h3 / h1 d1+h1+d3+h3 true false false true / d3+h3"
    );
}

/// Nothing opens for what isn't in the contents of a `<details>` (itself, its
/// summary), nor for an attribute that isn't an HTML element's, or in another
/// state.
#[test]
fn what_hides_nothing_stays() {
    let mut page = page(
        "<details id=d1><summary id=s><b id=b>b</b></summary></details>
         <div id=h1 hidden><p id=p>p</p></div>
         <svg id=h2 hidden=until-found><g id=g></g></svg>",
    );
    for id in ["d1", "s", "b", "p", "g", "top", "nothing"] {
        assert_eq!(
            after(&mut page, &format!("log = []; location.hash = '{id}'")),
            "popstate d1+h1+h2 / d1+h1+h2",
            "#{id}"
        );
    }
    // A second summary is one of the contents.
    assert_eq!(
        after(
            &mut page,
            "log = []; $('s').after(document.createElement('summary')); $('s').nextSibling.id = 'x'; location.hash = 'x'"
        ),
        "popstate d1+h1+h2 / h1+h2"
    );
}

/// Through the shadow trees around: a slot's own `<details>`, and the hosts
/// of the trees the target is in, closed to it.
#[test]
fn a_fragment_opens_what_hides_it_in_shadow_trees() {
    let mut page = page("<details id=d1><div id=host><p id=t>t</p></div></details>");
    page.eval(
        "var root = $('host').attachShadow({ mode: 'open' });
         root.innerHTML = '<details><div hidden=until-found><slot></slot></div></details>'; 0",
    );
    assert_eq!(
        after(&mut page, "location.hash = 't'"),
        "popstate d1 / none"
    );
    assert_eq!(
        page.eval("root.firstChild.open + ' ' + root.querySelector('div').hidden"),
        "true false"
    );
}

/// It ends as soon as a listener has taken what is next out of the document,
/// or shown or opened it already; what is around that stays.
#[test]
fn a_listener_ends_it() {
    let html = "<details id=d1><div id=h1 hidden=until-found><details id=d2>
                  <p id=h2 hidden=until-found><b id=t>t</b></p></details></div></details>
                <div id=h3 hidden=until-found></div>";
    let ends = [
        // The listener's own element: it isn't shown.
        ("$('h2').remove()", "d1+h1+d2+h3"),
        ("$('h2').hidden = true", "d1+h1+d2+h2+h3"),
        ("$('h2').hidden = false", "d1+h1+d2+h3"),
        // The next: it is shown, and the next left.
        ("$('d2').open = true", "d1+h1+h3"),
        // Moved, what was around it is opened, and not what is now.
        ("$('h3').append($('h2'))", "h3"),
    ];
    for (listener, left) in ends {
        let mut page = page(html);
        page.eval(&format!(
            "$('h2').addEventListener('beforematch', () => {{ {listener} }}); 0"
        ));
        page.eval("location.hash = 't'");
        let hiding = page.eval("hiding()");
        assert_eq!(hiding, left, "{listener}");
    }
}

/// The host's traversal to an entry without a scroll position opens what
/// hides its fragment, after `popstate`, and scrolls there; to one with a
/// position, which is where it was, or that script scrolls itself, not.
#[test]
fn a_traversal_opens_what_hides_its_fragment() {
    for (manual, offset, left, scrolls) in [
        (false, None, "popstate d1 / none", vec!["fragment"]),
        (true, None, "popstate d1 / d1", vec![]),
        (
            false,
            Some(gfx::PointF::new(0.0, 5.0)),
            "popstate d1 / d1",
            vec!["restored 0 5"],
        ),
    ] {
        let mut page = page("<details id=d1><p id=t>t</p></details>");
        let top = page.engine.top_frame();
        let scrolled = Rc::new(RefCell::new(Vec::new()));
        let document = page.engine.local_root_document(top).expect("its document");
        let id = page
            .engine
            .dom_mut()
            .read(|cx| cx.node_id(document.get(cx.gc)));
        page.engine
            .set_layout(Box::new(Logging(id, Rc::clone(&scrolled))));
        assert!(ScriptEngine::traverse_within_document(
            &mut *page.engine,
            top,
            "https://example.test/a.html#t",
            None,
            manual,
            offset,
            &mut || {},
        ));
        assert_eq!(after(&mut page, "0"), left, "{manual} {offset:?}");
        assert_eq!(*scrolled.borrow(), scrolls, "{manual} {offset:?}");
    }
}
