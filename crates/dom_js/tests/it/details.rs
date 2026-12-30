//! `HTMLDetailsElement` and its summary from script and by the user: `open`
//! and `name`, a `toggle` for each change (one for several at once, from the
//! first state to the last; a parser's and a copy's too), the others of a
//! name closed before script sees it; the summary's click, Enter and Space,
//! its focus and `tabIndex`, not when what was clicked or typed at is a
//! control in it.

use std::cell::RefCell;
use std::rc::Rc;

use dom::NodeId;
use dom_api::{Hit, KeyInput};

use crate::dialog::{DialogLayout, key_event, mouse_click};
use crate::history::Page;

/// A page with `html` in its body, a `log` of `toggle`s (`listen`), each its
/// element's `id` and the states.
fn page(html: &str) -> Page {
    let mut page = Page::new("https://a.test/");
    page.eval(&format!(
        "document.body.innerHTML = `{html}`; \
         window.log = []; \
         window.states = () => [...document.querySelectorAll('details')].map(d => +d.open).join(''); \
         window.listen = () => {{ for (const d of document.querySelectorAll('details')) \
           d.ontoggle = e => log.push(d.id + ':' + e.oldState + '>' + e.newState); }}; \
         window.take = () => {{ const taken = log.join(' '); log = []; return taken; }}; 0"
    ));
    page
}

#[test]
fn its_properties_and_toggle() {
    let mut page = page("<details id=a><summary>s</summary></details>");
    assert_eq!(
        page.eval(
            "const d = document.querySelector('details'); \
             const own = Object.getOwnPropertyNames(HTMLDetailsElement.prototype).sort().join(); \
             d.name = 'n'; d.open = true; \
             [d instanceof HTMLDetailsElement, own, d.outerHTML, d.shadowRoot, \
              d.firstChild.assignedSlot, d.firstChild.constructor.name].join(' ')"
        ),
        "true constructor,name,open <details id=\"a\" name=\"n\" open=\"\"><summary>s</summary></details>   HTMLElement"
    );
    // Its listeners were added after: the task fires later. One for all that
    // happened since: from the first state to the last.
    page.eval("listen(); a.open = false; a.open = true; a.open = true; log.push('sync')");
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "sync a:closed>open");
    page.eval("a.removeAttribute('open'); a.setAttribute('open', 'x')");
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "a:open>open");
    // Not for another value.
    page.eval("a.setAttribute('open', 'y'); a.name = 'm'");
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "");
    // It doesn't bubble, can't be canceled, and is trusted.
    page.eval(
        "a.ontoggle = e => log.push([e.constructor.name, e.bubbles, e.cancelable, e.isTrusted, \
           e.source].join('/')); a.open = false",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "ToggleEvent/false/false/true/");
}

#[test]
fn one_made_open_toggles_too() {
    let mut page = page("<details id=a open></details><details id=b></details>");
    page.eval("listen(); const c = a.cloneNode(); c.id = 'c'; document.body.append(c); listen()");
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "a:closed>open c:closed>open");
    // In a document that has no window but is a window's script's: parsed
    // from a string, made and filled, or a template's.
    page.eval(
        "const parsed = new DOMParser().parseFromString('<details id=p open>', 'text/html'); \
         const made = document.implementation.createHTMLDocument(''); \
         made.body.innerHTML = '<details id=m open></details>'; \
         const template = document.createElement('template'); \
         template.innerHTML = '<details id=t open></details>'; \
         for (const root of [parsed, made, template.content]) { \
           const d = root.querySelector('details'); \
           d.ontoggle = e => log.push(d.id + ':' + e.oldState + '>' + e.newState); } 0",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.eval("take()"),
        "p:closed>open m:closed>open t:closed>open"
    );
}

#[test]
fn one_open_of_a_name() {
    let mut page = page(
        "<details id=a name=n open></details><details id=b name=n open></details>\
         <details id=c name=n></details>",
    );
    assert_eq!(page.eval("states()"), "100");
    page.engine.run_all_due_tasks();
    // The mutation is seen in the order it happened: the one opened first.
    page.eval(
        "listen(); window.seen = []; \
         new MutationObserver(records => { \
           for (const r of records) seen.push(r.target.id + ':' + r.oldValue); }) \
           .observe(document.body, { subtree: true, attributes: true, attributeOldValue: true }); \
         c.open = true; log.push(states())",
    );
    assert_eq!(page.eval("seen.join(' ')"), "c:null a:");
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("take()"), "001 c:closed>open a:open>closed");
}

fn document(page: &mut Page) -> NodeId {
    page.engine.documents_in_tree_order()[0]
}

/// A page shown, `html` in its body; what the mouse hits.
fn shown(html: &str) -> (Page, Rc<RefCell<Hit>>) {
    let mut page = page(html);
    let document = document(&mut page);
    let hit = Rc::new(RefCell::new(Hit::default()));
    let layout = DialogLayout::new(document, Rc::clone(&hit));
    page.engine.set_layout(Box::new(layout));
    page.engine.set_page_focused(true);
    // Before each style update.
    page.engine
        .dom_and_layout()
        .0
        .mutate(|cx| cx.create_scheduled_shadow_trees());
    (page, hit)
}

/// Clicks the element whose `id` is `id`, or for none `a`'s own summary, with
/// the mouse; `states()` then.
fn click(page: &mut Page, hit: &Rc<RefCell<Hit>>, id: Option<&str>) -> String {
    let document = document(page);
    let element = page.engine.dom_and_layout().0.read(|cx| {
        let document = cx.node_by_id(document).expect("the document");
        let element = cx
            .element_by_id(document, id.unwrap_or("a"))
            .expect("the element");
        let node = match id {
            Some(_) => element,
            None => {
                let root = cx.user_agent_shadow_root(element).expect("its tree");
                let slot = cx.first_child(root).expect("the summary's slot");
                cx.first_child(slot).expect("its own summary")
            }
        };
        cx.node_id(node)
    });
    let at = Hit {
        element: Some(element),
        ..Hit::default()
    };
    mouse_click(&mut page.engine, hit, at, at);
    page.eval("states()")
}

/// Presses and releases `key`, which types `text`; `states()` when it is down
/// and when it is up again.
fn press(page: &mut Page, key: &str, text: &str) -> String {
    let input = |down| KeyInput {
        text: if down { text } else { "" }.to_owned(),
        ..key_event(key, down)
    };
    page.engine.handle_key(&input(true));
    let down = page.eval("states()");
    page.engine.handle_key(&input(false));
    down + " " + &page.eval("states()")
}

#[test]
fn a_click_on_its_summary_opens_and_closes_it() {
    let (mut page, hit) = shown(
        "<details id=a><summary id=s><b id=in>s</b> <input id=text> <select id=menu></select> \
           <button id=off type=button>b</button> <a id=link href='#x'>l</a> <label id=label>t</label> \
           <img id=map usemap='#m'> <img id=plain>\
         </summary><p id=rest>r</p><summary id=other>o</summary></details>",
    );
    assert_eq!(click(&mut page, &hit, Some("s")), "1");
    assert_eq!(click(&mut page, &hit, Some("in")), "0");
    // Interactive content in it has the click to itself, whether or not it
    // has an activation behavior; so do the rest and another summary.
    for id in [
        "text", "menu", "off", "link", "label", "map", "rest", "other",
    ] {
        assert_eq!(click(&mut page, &hit, Some(id)), "0", "{id}");
    }
    assert_eq!(click(&mut page, &hit, Some("plain")), "1");
    // Script's click, and one canceled.
    assert_eq!(page.eval("s.click(); states()"), "0");
    assert_eq!(
        page.eval("s.onclick = e => e.preventDefault(); s.click(); states()"),
        "0"
    );
    assert_eq!(page.eval("s.onclick = null; s.click(); states()"), "1");
    assert_eq!(
        page.eval("s.dispatchEvent(new MouseEvent('click')); states()"),
        "0"
    );
    assert_eq!(page.eval("other.click(); states()"), "0");
}

#[test]
fn its_own_summary_is_clicked_too() {
    let (mut page, hit) = shown("<details id=a>r</details>");
    page.eval("window.at = []; a.onclick = e => at.push(e.target.id, e.composedPath().length)");
    assert_eq!(click(&mut page, &hit, None), "1");
    // Script sees the click at the details.
    assert_eq!(page.eval("at.join()"), "a,5");
}

#[test]
fn keys_press_the_summary_that_has_the_focus() {
    let (mut page, _) = shown(
        "<details id=a><summary id=s>s <span id=in tabindex=0>i</span> <input id=text> \
           <button id=button type=button>b</button> <p id=edit contenteditable>e</p></summary></details>",
    );
    page.eval("s.focus()");
    // Enter as it goes down, Space as it comes up.
    assert_eq!(press(&mut page, "Enter", "\r"), "1 1");
    assert_eq!(press(&mut page, " ", " "), "1 0");
    assert_eq!(press(&mut page, "a", "a"), "0 0");
    // At something else in it that has the focus.
    page.eval("document.getElementById('in').focus()");
    assert_eq!(press(&mut page, "Enter", "\r"), "1 1");
    assert_eq!(press(&mut page, " ", " "), "1 0");
    // What a control or an editor in it takes isn't the summary's.
    for id in ["text", "edit", "button"] {
        page.eval(&format!("document.getElementById('{id}').focus()"));
        assert_eq!(page.eval("document.activeElement.id"), id);
        assert_eq!(press(&mut page, "Enter", "\r"), "0 0", "{id}");
        assert_eq!(press(&mut page, " ", " "), "0 0", "{id}");
    }
    assert_eq!(page.eval("text.value"), " ");
}

#[test]
fn only_a_main_summary_takes_the_focus() {
    let (mut page, _) = shown(
        "<details id=a><summary id=s>s</summary><summary id=other>o</summary></details>\
         <summary id=alone>x</summary>",
    );
    assert_eq!(
        page.eval(
            "[s, other, alone, a].map(e => { e.focus(); \
               return e.tabIndex + (document.activeElement === e ? '!' : ''); }).join()"
        ),
        "0!,-1,-1,-1"
    );
    // Of its own, the next one has it.
    assert_eq!(
        page.eval("const gone = s; gone.remove(); [other.tabIndex, gone.tabIndex].join()"),
        "0,-1"
    );
}
