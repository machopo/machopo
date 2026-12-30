//! `HTMLDialogElement`, `ToggleEvent`, `<form method="dialog">`, internal close
//! requests (`Escape` / `closedby="any"` light dismiss with `hit_backdrop`),
//! and dialog focusing / focus restoration.

use std::cell::RefCell;
use std::rc::Rc;

use dom::{NodeId, NodeKind, QualifiedName, names};
use dom_api::{FrameLayout, Hit, KeyInput, MouseAction, MouseButton, MouseInput, ScriptEngine};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};

use crate::history::Page;

/// Test layout where every connected element except closed `<dialog>`s (and
/// their subtrees) has a box, plus a configurable hit result for testing
/// `hit_backdrop` vs box hits in `EventHandler`.
pub(crate) struct DialogLayout {
    document: NodeId,
    rendered: Vec<NodeId>,
    hit: Rc<RefCell<Hit>>,
    scroll_into_view_calls: Rc<RefCell<usize>>,
}

impl DialogLayout {
    /// `document`'s, hitting `hit`.
    pub(crate) fn new(document: NodeId, hit: Rc<RefCell<Hit>>) -> Self {
        Self {
            document,
            rendered: Vec::new(),
            hit,
            scroll_into_view_calls: Rc::default(),
        }
    }

    fn sync_rendered(&mut self, cx: &dom::Cx<'_, '_>) {
        self.rendered.clear();
        let Some(doc) = cx.node_by_id(self.document) else {
            return;
        };
        let mut stack = vec![doc];
        while let Some(node) = stack.pop() {
            if cx.kind(node) == NodeKind::Element {
                let is_closed_dialog = cx.qualified_name(node)
                    == Some(QualifiedName::html(names::local::DIALOG))
                    && cx.attribute_value_by_id(node, names::local::OPEN).is_none();
                if is_closed_dialog {
                    continue;
                }
                self.rendered.push(cx.node_id(node));
                if let Some(shadow) = cx.shadow_root(node) {
                    stack.push(shadow);
                }
            }
            let first = stack.len();
            stack.extend(std::iter::successors(cx.first_child(node), |&c| {
                cx.next_sibling(c)
            }));
            stack[first..].reverse();
        }
    }
}

impl FrameLayout for DialogLayout {
    fn shows(&mut self, document: NodeId) -> bool {
        document == self.document
    }

    fn update_style_and_layout(&mut self, cx: &dom::Cx<'_, '_>) {
        self.sync_rendered(cx);
    }

    fn element_box(&self, node: NodeId) -> Option<ElementBox> {
        self.rendered.contains(&node).then_some(ElementBox {
            border_box: RectF::new(10.0, 10.0, 100.0, 50.0),
            start: PointF::new(10.0, 10.0),
            block: None,
        })
    }

    fn client_rects(&self, node: NodeId) -> Vec<RectF> {
        self.element_box(node)
            .map(|b| vec![b.border_box])
            .unwrap_or_default()
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(800.0, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(800.0, 600.0),
        }
    }

    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }

    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
        None
    }

    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        self.hit.borrow().element
    }

    fn hit_test(&mut self, _: PointF) -> Hit {
        *self.hit.borrow()
    }

    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        self.hit.borrow().element.into_iter().collect()
    }

    fn scroll_to(&mut self, _: NodeId, _: NodeId, _: PointF) {}

    fn scroll_into_view<'gc>(
        &mut self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
        _: gfx::ScrollIntoViewParams,
    ) {
        *self.scroll_into_view_calls.borrow_mut() += 1;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

pub(crate) fn key_event(key: &str, down: bool) -> KeyInput {
    KeyInput {
        down,
        key: key.to_owned(),
        code: key.to_owned(),
        location: 0,
        repeat: false,
        modifiers: 0,
        key_code: if key == "Escape" { 27 } else { 65 },
        text: String::new(),
        clipboard_token: None,
        mac: cfg!(target_os = "macos"),
    }
}

pub(crate) fn mouse_click(
    engine: &mut crate::TestEngine,
    hit_cell: &Rc<RefCell<Hit>>,
    down_hit: Hit,
    up_hit: Hit,
) {
    *hit_cell.borrow_mut() = down_hit;
    engine.handle_mouse(&MouseInput {
        action: MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        point: PointF::new(20.0, 20.0),
        buttons: 1,
        modifiers: 0,
    });
    *hit_cell.borrow_mut() = up_hit;
    engine.handle_mouse(&MouseInput {
        action: MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 1,
        },
        point: PointF::new(20.0, 20.0),
        buttons: 0,
        modifiers: 0,
    });
    engine.perform_microtask_checkpoint();
}

#[test]
fn dialog_interface_reflections_toggle_event_and_coalescing() {
    let mut page = Page::new("https://example.test/");

    // Interface & ToggleEvent constructor / retargeting.
    assert_eq!(
        page.eval(
            "const d = document.createElement('dialog'); \
             const host = document.createElement('div'); \
             const sr = host.attachShadow({ mode: 'open' }); \
             const inner = sr.appendChild(document.createElement('button')); \
             document.body.append(d, host); \
             const ev = new ToggleEvent('toggle', { oldState: 'closed', newState: 'open', source: inner }); \
             let seen = null; \
             d.addEventListener('toggle', e => { seen = e.source; }); \
             const rawBefore = ev.source === inner; \
             d.dispatchEvent(ev); \
             let bad = ''; \
             try { new ToggleEvent('toggle', { source: document.createTextNode('x') }); } catch (e) { bad = e.name; } \
             [Object.prototype.toString.call(d), d instanceof HTMLDialogElement, ev instanceof ToggleEvent, \
              ev.oldState, ev.newState, rawBefore, seen === host, ev.source === host, bad].join(',')"
        ),
        "[object HTMLDialogElement],true,true,closed,open,true,true,true,TypeError"
    );

    // closedBy reflection, show/showModal InvalidStateError checks, returnValue,
    // beforetoggle cancelation, coalesced toggle, and open=false firing no events.
    assert_eq!(
        page.eval(
            "const d = document.createElement('dialog'); \
             const detachedErr = (() => { try { d.showModal(); return 'ok'; } catch (e) { return e.name; } })(); \
             const inactiveDoc = document.implementation.createHTMLDocument(); \
             inactiveDoc.body.appendChild(d); \
             const inactiveErr = (() => { try { d.showModal(); return 'ok'; } catch (e) { return e.name; } })(); \
             document.body.appendChild(d); \
             const closedByClosed = d.closedBy; \
             d.showModal(); \
             const closedByModal = d.closedBy; \
             const showOnModalErr = (() => { try { d.show(); return 'ok'; } catch (e) { return e.name; } })(); \
             d.showModal(); \
             d.close(null); \
             const afterNull = d.returnValue; \
             d.show(); \
             const modalOnOpenErr = (() => { try { d.showModal(); return 'ok'; } catch (e) { return e.name; } })(); \
             d.close(undefined); \
             const afterUndef = d.returnValue; \
             d.setAttribute('closedby', 'AnY'); \
             const closedByAny = d.closedBy; \
             d.closedBy = 'invalid'; \
             const closedByInvalid = d.closedBy + ':' + d.getAttribute('closedby'); \
             [detachedErr, inactiveErr, closedByClosed, closedByModal, showOnModalErr, \
              afterNull, modalOnOpenErr, afterUndef, closedByAny, closedByInvalid].join(',')"
        ),
        "InvalidStateError,InvalidStateError,none,closerequest,InvalidStateError,null,InvalidStateError,null,any,none:invalid"
    );

    // Cancelable beforetoggle prevents opening; show()+close() coalesces toggle;
    // close() queues close; open = false does NOT fire close/toggle.
    assert_eq!(
        page.eval(
            "window._log = []; \
             const d = document.body.appendChild(document.createElement('dialog')); \
             d.addEventListener('beforetoggle', e => { window._log.push('bt:' + e.oldState + '>' + e.newState + ':' + e.cancelable); if (window._cancelBt) e.preventDefault(); }); \
             d.addEventListener('toggle', e => window._log.push('t:' + e.oldState + '>' + e.newState)); \
             d.addEventListener('close', () => window._log.push('close')); \
             window._cancelBt = true; \
             d.showModal(); \
             const afterCanceled = d.open; \
             window._cancelBt = false; \
             d.showModal(); \
             d.close('rv'); \
             const syncLog = window._log.join('|'); \
             afterCanceled + ';' + d.returnValue + ';' + syncLog"
        ),
        "false;rv;bt:closed>open:true|bt:closed>open:true|bt:open>closed:false"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.eval("window._log.join('|')"),
        "bt:closed>open:true|bt:closed>open:true|bt:open>closed:false|t:closed>closed|close"
    );
    assert_eq!(
        page.eval(
            "window._log = []; \
             const d = document.querySelectorAll('dialog')[2]; \
             d.open = true; d.open = false; d.open"
        ),
        "false"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("window._log.join('|')"), "");
}

#[test]
fn dialog_request_close_and_form_method_dialog() {
    let mut page = Page::new("https://example.test/");

    // requestClose ignores closedby="none" and abuse prevention, preserves returnValue on cancel,
    // is a no-op when disconnected or in an inactive document, and guards against re-entrancy.
    assert_eq!(
        page.eval(
            "const d = document.body.appendChild(document.createElement('dialog')); \
             d.setAttribute('closedby', 'none'); \
             d.returnValue = 'keep'; \
             d.show(); \
             let cancelCount = 0; \
             const onCancel = e => { cancelCount++; e.preventDefault(); }; \
             d.addEventListener('cancel', onCancel); \
             d.requestClose('nope'); \
             d.requestClose('nope2'); \
             const stillOpen = d.open; \
             const kept = d.returnValue; \
             d.removeEventListener('cancel', onCancel); \
             let recurseCancels = 0; \
             const onRecurse = () => { recurseCancels++; d.requestClose('nested'); }; \
             d.addEventListener('cancel', onRecurse, { once: true }); \
             d.requestClose('done'); \
             const detached = document.createElement('dialog'); \
             detached.open = true; \
             let detachedCancels = 0; \
             detached.addEventListener('cancel', () => detachedCancels++); \
             detached.requestClose('x'); \
             const inactiveDoc = document.implementation.createHTMLDocument(); \
             inactiveDoc.body.appendChild(detached); \
             detached.requestClose('y'); \
             [cancelCount, stillOpen, kept, d.open, d.returnValue, recurseCancels, detached.open, detachedCancels].join(',')"
        ),
        "2,true,keep,false,done,1,true,0"
    );

    // <form method="dialog">: value attr, missing value attr, empty value attr,
    // form.submit(), invalid action ignored, shadow boundary respected, onsubmit close stops update.
    assert_eq!(
        page.eval(
            "document.body.innerHTML = `\
               <dialog id='d'>\
                 <form id='f' method='dialog' action='https://test:test/'>\
                   <button id='b1' value='yes'>Y</button>\
                   <button id='b2'>NoVal</button>\
                   <button id='b3' value=''>Empty</button>\
                 </form>\
                 <div id='host'></div>\
               </dialog>`; \
             const d = document.getElementById('d'); \
             const f = document.getElementById('f'); \
             const b1 = document.getElementById('b1'); \
             const b2 = document.getElementById('b2'); \
             const b3 = document.getElementById('b3'); \
             d.showModal(); b1.click(); const r1 = d.open + ':' + d.returnValue; \
             d.returnValue = 'init'; d.showModal(); b2.click(); const r2 = d.open + ':' + d.returnValue; \
             d.returnValue = 'init'; d.showModal(); b3.click(); const r3 = d.open + ':' + d.returnValue; \
             d.returnValue = 'init'; d.showModal(); f.submit(); const r4 = d.open + ':' + d.returnValue; \
             d.returnValue = 'keep'; d.showModal(); \
             f.addEventListener('submit', () => d.close(), { once: true }); \
             b1.click(); const r5 = d.open + ':' + d.returnValue; \
             const sr = document.getElementById('host').attachShadow({ mode: 'open' }); \
             sr.innerHTML = `<form method='dialog'><button id='sb' value='x'>X</button></form>`; \
             d.showModal(); sr.getElementById('sb').click(); const r6 = String(d.open); \
             d.close(); \
             [r1, r2, r3, r4, r5, r6].join('|')"
        ),
        "false:yes|false:init|false:|false:|false:keep|true"
    );
}

#[test]
fn dialog_escape_light_dismiss_and_focus_restoration() {
    let mut page = Page::new("https://example.test/");
    let doc_id = page
        .engine
        .documents_in_tree_order()
        .into_iter()
        .next()
        .expect("doc");
    let hit = Rc::new(RefCell::new(Hit::default()));
    let scroll_calls = Rc::new(RefCell::new(0usize));
    page.engine.set_layout(Box::new(DialogLayout {
        document: doc_id,
        rendered: Vec::new(),
        hit: Rc::clone(&hit),
        scroll_into_view_calls: Rc::clone(&scroll_calls),
    }));
    page.engine.set_page_focused(true);

    page.eval(
        "document.body.innerHTML = `\
           <button id='outside'>Out</button>\
           <dialog id='d1' closedby='any'>\
             <button id='inner1'>In1</button>\
             <button id='auto1' autofocus>Auto1</button>\
             <div id='sh'></div>\
           </dialog>\
           <dialog id='d2' closedby='none'><button id='inner2'>In2</button></dialog>\
           <dialog id='d3'></dialog>`; \
         const sr = document.getElementById('sh').attachShadow({ mode: 'open', delegatesFocus: true }); \
         sr.innerHTML = '<button id=sb>SB</button>'; \
         document.getElementById('outside').focus();",
    );

    // 1. showModal() focuses [autofocus] descendant; close() restores focus without scrolling.
    assert_eq!(
        page.eval("d1.showModal(); document.activeElement.id"),
        "auto1"
    );
    let scrolls_before = *scroll_calls.borrow();
    assert_eq!(
        page.eval("d1.close(); document.activeElement.id"),
        "outside"
    );
    assert_eq!(
        *scroll_calls.borrow(),
        scrolls_before,
        "focus restoration on close() must not scroll"
    );

    // 2. Empty dialog focuses itself; inert modal dialog applies focus fixup to body;
    //    modal dialog blurred still restores focus on close, while modeless dialog blurred
    //    does NOT steal focus back from body; slotted focus inside shadow dialog restores;
    //    delegatesFocus shadow root delegates into shadow tree.
    assert_eq!(
        page.eval(
            "outside.focus(); d3.showModal(); const a = document.activeElement.id; \
             d3.close(); const b = document.activeElement.id; \
             outside.focus(); d3.showModal(); d3.blur(); d3.close(); \
             const modalBlurRestore = document.activeElement.id; \
             outside.focus(); d3.show(); d3.blur(); d3.close(); \
             const modelessBlurKeepBody = document.activeElement.tagName; \
             const slotHost = document.body.appendChild(document.createElement('div')); \
             const slotSr = slotHost.attachShadow({ mode: 'open' }); \
             slotSr.innerHTML = '<dialog><slot></slot></dialog>'; \
             const slotBtn = slotHost.appendChild(document.createElement('button')); \
             slotBtn.id = 'slotBtn'; \
             outside.focus(); \
             const slotDlg = slotSr.querySelector('dialog'); \
             slotDlg.show(); slotBtn.focus(); slotDlg.close(); \
             const slotRestore = document.activeElement.id; \
             d3.inert = true; d3.showModal(); const c = document.activeElement.tagName; \
             d3.close(); d3.inert = false; \
             const d4 = document.body.appendChild(document.createElement('dialog')); \
             const sh2 = d4.appendChild(document.createElement('div')); \
             const sr2 = sh2.attachShadow({ mode: 'open', delegatesFocus: true }); \
             sr2.innerHTML = '<button id=sb2>SB2</button>'; \
             d4.showModal(); \
             const d4Host = document.activeElement === sh2; \
             const d4Inner = sr2.activeElement.id; \
             d4.close(); \
             [a, b, modalBlurRestore, modelessBlurKeepBody, slotRestore, c, d4Host, d4Inner].join(',')"
        ),
        "d3,outside,outside,BODY,outside,BODY,true,sb2"
    );

    // 3. Document autofocus skips candidates inside <dialog> on a fresh page.
    {
        let mut fresh = Page::new("https://example.test/");
        let fresh_doc = fresh
            .engine
            .documents_in_tree_order()
            .into_iter()
            .next()
            .expect("doc");
        fresh.engine.set_layout(Box::new(DialogLayout {
            document: fresh_doc,
            rendered: Vec::new(),
            hit: Rc::new(RefCell::new(Hit::default())),
            scroll_into_view_calls: Rc::new(RefCell::new(0)),
        }));
        fresh.engine.set_page_focused(true);
        fresh.eval(
            "document.body.innerHTML = \
             '<dialog open><input id=inDlg autofocus></dialog><input id=outerAuto autofocus>';",
        );
        fresh.engine.flush_autofocus_candidates();
        assert_eq!(fresh.eval("document.activeElement.id"), "outerAuto");
    }

    // 4. Light dismiss: clicking ::backdrop dismisses; clicking dialog box or
    //    dragging from inside to outside does NOT dismiss; inner closedby="none" blocks outer.
    let (d1_id, inner1_id, outside_id) = page.engine.dom_and_layout().0.read(|cx| {
        let doc = cx.node_by_id(doc_id).unwrap();
        let by_id = |id: &str| {
            cx.element_by_id(doc, id)
                .map(|n| cx.node_id(n))
                .expect("element by id")
        };
        (by_id("d1"), by_id("inner1"), by_id("outside"))
    });

    page.eval("d1.showModal();");
    // Click on dialog's own box (hit_backdrop: false) -> stays open.
    let box_hit = Hit {
        element: Some(d1_id),
        text: None,
        hit_backdrop: false,
    };
    mouse_click(&mut page.engine, &hit, box_hit, box_hit);
    assert_eq!(page.eval("d1.open"), "true");

    // Drag from descendant inside dialog to ::backdrop -> stays open.
    let inner_hit = Hit {
        element: Some(inner1_id),
        text: None,
        hit_backdrop: false,
    };
    let backdrop_hit = Hit {
        element: Some(d1_id),
        text: None,
        hit_backdrop: true,
    };
    mouse_click(&mut page.engine, &hit, inner_hit, backdrop_hit);
    assert_eq!(page.eval("d1.open"), "true");

    // Click on ::backdrop -> light dismisses!
    mouse_click(&mut page.engine, &hit, backdrop_hit, backdrop_hit);
    assert_eq!(page.eval("d1.open"), "false");

    // Inner closedby="none" blocks outer closedby="any" from light dismiss AND Escape.
    page.eval("d1.show(); d2.show();");
    let outside_hit = Hit {
        element: Some(outside_id),
        text: None,
        hit_backdrop: false,
    };
    mouse_click(&mut page.engine, &hit, outside_hit, outside_hit);
    assert_eq!(page.eval("[d1.open, d2.open].join(',')"), "true,true");

    // Give user activation via click, then open d2 (closedby="none") in its own group;
    // Escape must not close d2 or reach d1.
    page.eval("d2.close(); d2.show();");
    page.engine.handle_key(&key_event("Escape", true));
    assert_eq!(page.eval("[d1.open, d2.open].join(',')"), "true,true");

    // Close d2 -> now Escape closes d1 (with cancelable=true because user activation occurred).
    page.eval(
        "d2.close(); window._cancelable = []; \
         d1.addEventListener('cancel', e => { window._cancelable.push(e.cancelable); e.preventDefault(); }, { once: true });",
    );
    page.engine.handle_key(&key_event("Escape", true));
    assert_eq!(
        page.eval("d1.open + ':' + window._cancelable.join(',')"),
        "true:true"
    );

    // Second Escape without new user activation -> cancelable=false (abuse prevention) -> closes!
    page.eval(
        "d1.addEventListener('cancel', e => { window._cancelable.push(e.cancelable); e.preventDefault(); }, { once: true });",
    );
    page.engine.handle_key(&key_event("Escape", true));
    assert_eq!(
        page.eval("d1.open + ':' + window._cancelable.join(',')"),
        "false:true,false"
    );
}
