//! HTML Popover API (`HTMLElement.popover`, `showPopover`, `hidePopover`,
//! `togglePopover`, `popoverTargetElement` / `popoverTargetAction`, invoker
//! activation, `"auto"` ancestor stack, light dismiss, `Escape` integration
//! with `<dialog>`, and invoker-scoped focus navigation).

use std::cell::RefCell;
use std::rc::Rc;

use dom::{NodeId, NodeKind, PopoverState, QualifiedName, names};
use dom_api::{FrameLayout, Hit, KeyInput, MouseAction, MouseButton, MouseInput, ScriptEngine};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};

use crate::history::Page;

/// Test layout where every connected element except closed `<dialog>`s and
/// closed `[popover]`s has a box, plus a configurable hit result.
struct PopoverLayout {
    document: NodeId,
    rendered: Vec<NodeId>,
    hit: Rc<RefCell<Hit>>,
}

impl PopoverLayout {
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
                let is_closed_popover =
                    cx.popover_state(node) != PopoverState::None && !cx.is_popover_open(node);
                if is_closed_dialog && !cx.is_popover_open(node) {
                    continue;
                }
                if is_closed_popover
                    && !(cx.qualified_name(node) == Some(QualifiedName::html(names::local::DIALOG))
                        && cx.attribute_value_by_id(node, names::local::OPEN).is_some())
                {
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

impl FrameLayout for PopoverLayout {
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
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn key_event(key: &str, down: bool, shift: bool) -> KeyInput {
    KeyInput {
        down,
        key: key.to_owned(),
        code: key.to_owned(),
        location: 0,
        repeat: false,
        modifiers: if shift { dom::modifiers::SHIFT } else { 0 },
        key_code: match key {
            "Escape" => 27,
            "Tab" => 9,
            _ => 65,
        },
        text: String::new(),
        clipboard_token: None,
        mac: cfg!(target_os = "macos"),
    }
}

fn mouse_click(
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
fn popover_reflection_methods_events_and_attribute_change() {
    let mut page = Page::new("https://example.test/");

    // Reflection, exceptions, togglePopover(bool | dict), beforetoggle cancelation,
    // separate dialog+popover toggle task trackers, and attribute state-change hiding.
    assert_eq!(
        page.eval(
            "const d = document.body.appendChild(document.createElement('div')); \
             const initNull = d.popover; \
             const noAttrErr = (() => { try { d.showPopover(); return 'ok'; } catch (e) { return e.name; } })(); \
             d.popover = ''; const emptyIsAuto = d.popover; \
             d.popover = 'bogus'; const invalidIsManual = d.popover; \
             d.popover = null; const cleared = d.popover === null && !d.hasAttribute('popover'); \
             d.popover = 'auto'; \
             d.remove(); \
             const detachedErr = (() => { try { d.togglePopover(); return 'ok'; } catch (e) { return e.name; } })(); \
             document.body.appendChild(d); \
             const src = document.body.appendChild(document.createElement('button')); \
             let btSource = null; \
             d.addEventListener('beforetoggle', e => { btSource = e.source; }, { once: true }); \
             const t1 = d.togglePopover({ force: true, source: src }); \
             const t2 = d.togglePopover(true); \
             const t3 = d.togglePopover(false); \
             const t4 = d.togglePopover(false); \
             const badSrcErr = (() => { try { d.showPopover({ source: null }); return 'ok'; } catch (e) { return e.name; } })(); \
             [initNull, noAttrErr, emptyIsAuto, invalidIsManual, cleared, detachedErr, \
              t1, t2, t3, t4, btSource === src, badSrcErr].join(',')"
        ),
        ",NotSupportedError,auto,manual,true,InvalidStateError,true,true,false,false,true,TypeError"
    );

    // Changing `popover` attribute state while open synchronously fires `beforetoggle(open->closed)` and hides.
    assert_eq!(
        page.eval(
            "const p = document.body.appendChild(document.createElement('div')); \
             p.popover = 'manual'; \
             p.showPopover(); \
             const log = []; \
             p.addEventListener('beforetoggle', e => log.push(e.oldState + '>' + e.newState + ':' + e.cancelable)); \
             p.popover = 'auto'; \
             const openAfterAttrChange = p.matches(':popover-open'); \
             p.showPopover(); \
             const openAgain = p.matches(':popover-open'); \
             p.hidePopover(); \
             [openAfterAttrChange, openAgain, log.join('|')].join(';')"
        ),
        "false;true;open>closed:false|closed>open:true|open>closed:false"
    );

    // Separate dialog & popover toggle task trackers on `<dialog popover>`,
    // plus `dialog.show()` hiding `auto` popovers while keeping both toggle events.
    assert_eq!(
        page.eval(
            "window._toggleCount = 0; \
             const dlg = document.body.appendChild(document.createElement('dialog')); \
             dlg.popover = 'auto'; \
             dlg.addEventListener('toggle', () => window._toggleCount++); \
             dlg.addEventListener('beforetoggle', () => dlg.showPopover(), { once: true }); \
             dlg.show(); \
             [dlg.open, dlg.matches(':popover-open')].join(',')"
        ),
        "true,false"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(page.eval("window._toggleCount"), "2");

    // Re-entrant `showPopover()` during a closing `beforetoggle` throws InvalidStateError,
    // and `ToggleEvent.source` retains legacy shadow retargeting after dispatch.
    assert_eq!(
        page.eval(
            "const pa = document.body.appendChild(document.createElement('div')); \
             const pb = document.body.appendChild(document.createElement('div')); \
             pa.popover = 'auto'; pb.popover = 'auto'; \
             pa.showPopover(); \
             let reentrantErr = 'none'; \
             pa.addEventListener('beforetoggle', () => { \
               try { pb.showPopover(); } catch (e) { reentrantErr = e.name; } \
             }, { once: true }); \
             pa.hidePopover(); \
             const host = document.body.appendChild(document.createElement('div')); \
             const sr = host.attachShadow({ mode: 'open' }); \
             const src = sr.appendChild(document.createElement('button')); \
             const tgt = sr.appendChild(document.createElement('div')); \
             const te = new ToggleEvent('toggle', { source: src }); \
             tgt.dispatchEvent(te); \
             [reentrantErr, pb.matches(':popover-open'), te.source === host].join(',')"
        ),
        "InvalidStateError,false,true"
    );
}

#[test]
fn popover_invokers_ancestor_stack_and_dialog_interaction() {
    let mut page = Page::new("https://example.test/");

    // Invoker button/input precedence with <form>, popoverTargetElement reflection,
    // nested auto ancestor stack, manual independence, and modal dialog closing non-ancestor auto popovers.
    assert_eq!(
        page.eval(
            "document.body.innerHTML = `\
               <div id='p1' popover='auto'>\
                 <button id='b2' popovertarget='p2'>Open second</button>\
                 <dialog id='innerDlg'></dialog>\
               </div>\
               <div id='p2' popover='auto'></div>\
               <div id='p3' popover='auto'></div>\
               <div id='pm' popover='manual'></div>\
               <dialog id='outerDlg'></dialog>\
               <form id='f'>\
                 <button id='submitBtn' type='submit' popovertarget='p1'>S</button>\
                 <button id='plainBtn' type='button' popovertarget='p1'>B</button>\
               </form>\
               <input id='outReset' type='reset' popovertarget='p1' popovertargetaction='hide'>`; \
             let submitted = 0; \
             f.addEventListener('submit', e => { e.preventDefault(); submitted++; }); \
             submitBtn.click(); \
             const afterSubmit = submitted + ':' + p1.matches(':popover-open'); \
             plainBtn.click(); \
             const afterPlain = p1.matches(':popover-open'); \
             b2.click(); \
             const nestedOpen = p1.matches(':popover-open') + ':' + p2.matches(':popover-open'); \
             pm.showPopover(); \
             p3.showPopover(); \
             const afterSibling = [p1.matches(':popover-open'), p2.matches(':popover-open'), p3.matches(':popover-open'), pm.matches(':popover-open')].join(','); \
             p1.showPopover(); \
             innerDlg.showModal(); \
             const innerModalKeepsP1 = p1.matches(':popover-open') + ':' + innerDlg.matches(':modal'); \
             innerDlg.close(); \
             outerDlg.showModal(); \
             const outerModalClosesP1 = p1.matches(':popover-open') + ':' + pm.matches(':popover-open'); \
             outerDlg.close(); \
             p1.showPopover(); \
             outReset.click(); \
             const afterHideAction = p1.matches(':popover-open'); \
             const nestedBtn = document.body.appendChild(document.createElement('button')); \
             const nestedPop = nestedBtn.appendChild(document.createElement('div')); \
             nestedPop.id = 'nestedPop'; nestedPop.popover = 'auto'; \
             nestedBtn.setAttribute('popovertarget', 'nestedPop'); \
             nestedBtn.click(); \
             nestedPop.click(); \
             const nestedStaysOpen = nestedPop.matches(':popover-open'); \
             nestedPop.hidePopover(); \
             [afterSubmit, afterPlain, nestedOpen, afterSibling, innerModalKeepsP1, outerModalClosesP1, afterHideAction, nestedStaysOpen].join('|')"
        ),
        "1:false|true|true:true|false,false,true,true|true:true|false:true|false|true"
    );
}

#[test]
fn popover_light_dismiss_ordering_escape_and_invoker_scoped_focus() {
    let mut page = Page::new("https://example.test/");
    let doc_id = page
        .engine
        .documents_in_tree_order()
        .into_iter()
        .next()
        .expect("doc");
    let hit = Rc::new(RefCell::new(Hit::default()));
    page.engine.set_layout(Box::new(PopoverLayout {
        document: doc_id,
        rendered: Vec::new(),
        hit: Rc::clone(&hit),
    }));
    page.engine.set_page_focused(true);

    page.eval(
        "document.body.innerHTML = `\
           <button id='outside'>Out</button>\
           <div id='p1' popover='auto' tabindex='0'><button id='in1'>In1</button></div>\
           <button id='inv1' popovertarget='p1'>Inv1</button>\
           <button id='after'>After</button>\
           <dialog id='dlg' closedby='any'><div id='pin' popover='auto'>Inner</div></dialog>`;",
    );

    let (outside_id, inv1_id, dlg_id) = page.engine.dom_and_layout().0.read(|cx| {
        let doc = cx.node_by_id(doc_id).unwrap();
        let by_id = |id: &str| {
            cx.element_by_id(doc, id)
                .map(|n| cx.node_id(n))
                .expect("element by id")
        };
        (by_id("outside"), by_id("inv1"), by_id("dlg"))
    });

    // 1. Light dismiss event ordering: pointerdown -> mousedown -> beforetoggle -> pointerup -> mouseup -> click.
    page.eval(
        "window._order = []; \
         for (const t of ['pointerdown','mousedown','pointerup','mouseup','click']) \
           document.addEventListener(t, () => window._order.push(t)); \
         p1.addEventListener('beforetoggle', e => { if (e.newState === 'closed') window._order.push('beforetoggle:closed'); }); \
         p1.showPopover();",
    );
    let out_hit = Hit {
        element: Some(outside_id),
        text: None,
        hit_backdrop: false,
    };
    mouse_click(&mut page.engine, &hit, out_hit, out_hit);
    assert_eq!(
        page.eval("p1.matches(':popover-open') + '|' + window._order.join(',')"),
        "false|pointerdown,mousedown,beforetoggle:closed,pointerup,mouseup,click"
    );

    // 2. Clicking invoker while popover is open hides it ONCE (does not light-dismiss then reopen).
    page.eval(
        "window._bt = 0; \
         p1.addEventListener('beforetoggle', () => window._bt++); \
         p1.showPopover({ source: inv1 }); window._bt = 0;",
    );
    let inv_hit = Hit {
        element: Some(inv1_id),
        text: None,
        hit_backdrop: false,
    };
    mouse_click(&mut page.engine, &hit, inv_hit, inv_hit);
    assert_eq!(
        page.eval("p1.matches(':popover-open') + ':' + window._bt"),
        "false:1"
    );

    // 3. Outer closedby="any" modal dialog + inner popover: clicking dialog ::backdrop closes BOTH;
    //    Escape closes inner popover first, then dialog on second Escape.
    page.eval("dlg.showModal(); pin.showPopover();");
    let backdrop_hit = Hit {
        element: Some(dlg_id),
        text: None,
        hit_backdrop: true,
    };
    mouse_click(&mut page.engine, &hit, backdrop_hit, backdrop_hit);
    assert_eq!(
        page.eval("pin.matches(':popover-open') + ',' + dlg.open"),
        "false,false"
    );

    // User activation occurred on the click above; open dlg then pin -> separate groups -> 2 Escapes.
    page.eval("dlg.showModal(); pin.showPopover();");
    page.engine.handle_key(&key_event("Escape", true, false));
    assert_eq!(
        page.eval("pin.matches(':popover-open') + ',' + dlg.open"),
        "false,true"
    );
    page.engine.handle_key(&key_event("Escape", true, false));
    assert_eq!(
        page.eval("pin.matches(':popover-open') + ',' + dlg.open"),
        "false,false"
    );

    // 4. Invoker-scoped Tab / Shift+Tab navigation: p1 precedes inv1 in DOM,
    //    but Tab from inv1 enters p1 -> in1 -> after, and skips p1 before inv1.
    page.eval("outside.focus(); p1.showPopover({ source: inv1 });");
    let mut seq = Vec::new();
    for _ in 0..4 {
        page.engine.handle_key(&key_event("Tab", true, false));
        seq.push(page.eval("document.activeElement.id"));
    }
    assert_eq!(seq, vec!["inv1", "p1", "in1", "after"]);

    // Disable inv1 while focus is inside p1: Shift+Tab exits past disabled inv1 to outside.
    page.eval("in1.focus(); inv1.disabled = true;");
    page.engine.handle_key(&key_event("Tab", true, true));
    assert_eq!(page.eval("document.activeElement.id"), "p1");
    page.engine.handle_key(&key_event("Tab", true, true));
    assert_eq!(page.eval("document.activeElement.id"), "outside");
}
