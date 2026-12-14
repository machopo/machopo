//! `UIEvent`, `MouseEvent` and `KeyboardEvent` from script: their constructors (the init
//! dictionaries' numbers converted as WebIDL's types), members, interfaces
//! and prototypes.

use crate::env::Env;

#[test]
fn mouse_events_are_made_and_read() {
    let mut env = Env::window("about:blank");
    let cases = [
        (
            "var e = new MouseEvent('click', { bubbles: true, clientX: 10.5, clientY: 20, screenX: 1, screenY: 2, \
               movementX: -3, movementY: 4, button: 2, buttons: 5, ctrlKey: true, metaKey: true, detail: 3, modifierCapsLock: true }); \
             [e.type, e.bubbles, e.clientX, e.x, e.clientY, e.y, e.screenX, e.screenY, e.movementX, e.movementY, e.button, e.buttons, \
              e.ctrlKey, e.shiftKey, e.altKey, e.metaKey, e.detail, e.which, e.view, e.relatedTarget, e.isTrusted].join()",
            "click,true,10.5,10.5,20,20,1,2,-3,4,2,5,true,false,false,true,3,3,,,false",
        ),
        (
            "[e.getModifierState('Control'), e.getModifierState('CapsLock'), e.getModifierState('Shift'), e.getModifierState('control')].join()",
            "true,true,false,false",
        ),
        (
            "[e instanceof MouseEvent, e instanceof UIEvent, e instanceof Event, Object.getPrototypeOf(e) === MouseEvent.prototype, \
              Object.getPrototypeOf(MouseEvent.prototype) === UIEvent.prototype].join()",
            "true,true,true,true,true",
        ),
        // No layout: page and offset coordinates are the client's.
        (
            "[e.pageX, e.pageY, e.offsetX, e.offsetY].join()",
            "10.5,20,10.5,20",
        ),
        // WebIDL's integers: modulo their sizes.
        (
            "var m = new MouseEvent('x', { button: 65537, buttons: -1, detail: 4294967297.7 }); [m.button, m.buttons, m.detail, m.which].join()",
            "1,65535,1,2",
        ),
        ("new MouseEvent('x', { button: -1 }).which", "0"),
        (
            "var s = new MouseEvent('x', { shiftKey: true, altKey: true }); [s.shiftKey, s.ctrlKey, s.altKey, s.metaKey].join()",
            "true,false,true,false",
        ),
        (
            "try { new MouseEvent('x', { clientX: NaN }); 'no' } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "var d = new MouseEvent('x'); [d.button, d.buttons, d.clientX, d.detail, d.bubbles].join()",
            "0,0,0,0,false",
        ),
        (
            "var u = new UIEvent('u', { detail: -2, cancelable: true }); [u.detail, u.cancelable, u.view, u.which, u instanceof UIEvent, u instanceof MouseEvent].join()",
            "-2,true,,0,true,false",
        ),
        (
            "try { UIEvent('u') } catch (e) { e instanceof TypeError }",
            "true",
        ),
        // A brand check: `UIEvent`'s getters take a mouse event, not a plain event.
        (
            "var get = Object.getOwnPropertyDescriptor(UIEvent.prototype, 'detail').get; \
             [get.call(e), (() => { try { get.call(new Event('x')); return 'no' } catch (err) { return err instanceof TypeError } })()].join()",
            "3,true",
        ),
    ];
    for (script, expected) in cases {
        assert_eq!(env.eval(script), expected, "{script}");
    }
}

/// `fromElement` and `toElement`, as Chrome's: a `mouseout`'s (or
/// `mouseleave`'s) target and `relatedTarget`, any other event's the other
/// way round; `null` for what isn't a node.
#[test]
fn from_element_and_to_element() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
             const a = document.body.appendChild(document.createElement('p'));
             const b = document.body.appendChild(document.createElement('p'));
             a.id = 'a';
             b.id = 'b';
             const name = n => n ? n.id || n.constructor.name : String(n);
             const pair = e => name(e.fromElement) + '/' + name(e.toElement);
             const at = (type, related, target) => {
               const e = new MouseEvent(type, { relatedTarget: related });
               let seen;
               target.addEventListener(type, () => seen = pair(e), { once: true });
               target.dispatchEvent(e);
               return seen;
             };
             [pair(new MouseEvent('mouseover', { relatedTarget: a })),
              at('mouseout', a, b), at('mouseleave', a, b), at('mouseover', a, b),
              at('click', a, b), at('mouseout', window, b), at('mouseover', null, window),
              'fromElement' in MouseEvent.prototype, 'fromElement' in UIEvent.prototype].join()"
        ),
        "a/null,b/a,b/a,a/b,a/b,b/null,null/null,true,false"
    );
}

/// The init dictionaries' `view` (a window) and `relatedTarget` (any event
/// target), null when null or missing; another value a `TypeError`.
#[test]
fn init_dictionaries_give_view_and_related_target() {
    let mut env = Env::window("about:blank");
    let cases = [
        (
            "var p = document.createElement('p'); var t = new EventTarget(); \
             [new UIEvent('x', { view: window }).view === window, new KeyboardEvent('x', { view: window }).view === window, \
              new InputEvent('x', { view: window }).view === window, new FocusEvent('x', { view: window }).view === window, \
              new MouseEvent('x', { view: window, relatedTarget: p }).relatedTarget === p, \
              new WheelEvent('x', { relatedTarget: window }).relatedTarget === window, \
              new FocusEvent('x', { relatedTarget: t }).relatedTarget === t, \
              new MouseEvent('x', { view: null, relatedTarget: null }).view, new MouseEvent('x').relatedTarget].join()",
            "true,true,true,true,true,true,true,,",
        ),
        (
            "var error = f => { try { f(); return 'none'; } catch (e) { return e.name; } }; \
             [error(() => new UIEvent('x', { view: document })), error(() => new MouseEvent('x', { relatedTarget: {} })), \
              error(() => new FocusEvent('x', { relatedTarget: 1 }))].join()",
            "TypeError,TypeError,TypeError",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(env.eval(source), expected, "{source}");
    }
}

#[test]
fn keyboard_events_are_made_and_read() {
    let mut env = Env::window("about:blank");
    let cases = [
        (
            "var k = new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', location: 2, repeat: true, isComposing: true, \
               ctrlKey: true, shiftKey: true, keyCode: 65, charCode: 97, detail: 1, modifierNumLock: true }); \
             [k.type, k.key, k.code, k.location, k.repeat, k.isComposing, k.ctrlKey, k.shiftKey, k.altKey, k.metaKey, \
              k.keyCode, k.charCode, k.which, k.detail, k.view].join()",
            "keydown,a,KeyA,2,true,true,true,true,false,false,65,97,65,1,",
        ),
        (
            "[k.getModifierState('NumLock'), k.getModifierState('Shift'), k.getModifierState('Alt')].join()",
            "true,true,false",
        ),
        (
            "[k instanceof KeyboardEvent, k instanceof UIEvent, k instanceof MouseEvent, KeyboardEvent.DOM_KEY_LOCATION_NUMPAD, \
              Object.getPrototypeOf(KeyboardEvent.prototype) === UIEvent.prototype].join()",
            "true,true,false,3,true",
        ),
        // `DOMString` members converted (`ToString`); the defaults.
        (
            "var d = new KeyboardEvent('k', { key: 5, code: null }); [d.key, d.code].join()",
            "5,null",
        ),
        (
            "var e = new KeyboardEvent('k'); [JSON.stringify(e.key), e.location, e.keyCode, e.repeat, e.bubbles].join()",
            "\"\",0,0,false,false",
        ),
        // A brand check: a mouse event isn't a keyboard event.
        (
            "var get = Object.getOwnPropertyDescriptor(KeyboardEvent.prototype, 'key').get; \
             (() => { try { get.call(new MouseEvent('m')); return 'no' } catch (err) { return err instanceof TypeError } })()",
            "true",
        ),
    ];
    for (script, expected) in cases {
        assert_eq!(env.eval(script), expected, "{script}");
    }
}

#[test]
fn focus_events_are_made_and_read() {
    let mut env = Env::window("about:blank");
    let cases = [
        (
            "var f = new FocusEvent('focus', { detail: 2, bubbles: true }); \
             [f.type, f.detail, f.bubbles, f.relatedTarget, f.view, f instanceof FocusEvent, f instanceof UIEvent, \
              Object.getPrototypeOf(FocusEvent.prototype) === UIEvent.prototype].join()",
            "focus,2,true,,,true,true,true",
        ),
        // No frame: nothing takes the focus.
        (
            "var d = document.createElement('div'); d.tabIndex = 3; d.focus(); [d.tabIndex, document.hasFocus()].join()",
            "3,false",
        ),
    ];
    for (script, expected) in cases {
        assert_eq!(env.eval(script), expected, "{script}");
    }
}

#[test]
fn pointer_events_are_made_and_read() {
    let mut env = Env::window("about:blank");
    let cases = [
        (
            "var d = new PointerEvent('pointerdown'); \
             [d.type, d.bubbles, d.cancelable, d.composed, d.pointerId, d.width, d.height, \
              d.pressure, d.tangentialPressure, d.tiltX, d.tiltY, d.twist, \
              d.altitudeAngle === Math.PI / 2, d.azimuthAngle, d.pointerType, d.isPrimary, \
              d.persistentDeviceId, d.clientX, d.clientY, d.button, d.buttons, d.isTrusted].join()",
            "pointerdown,false,false,false,0,1,1,0,0,0,0,0,true,0,,false,0,0,0,0,0,false",
        ),
        (
            "var rel = document.createElement('div'); \
             var e = new PointerEvent('pointermove', { \
               bubbles: true, cancelable: true, composed: true, clientX: 12.25, clientY: 34.5, \
               button: 2, buttons: 3, ctrlKey: true, detail: 1, view: window, relatedTarget: rel, \
               pointerId: 7, width: 10.5, height: 20.5, pressure: 0.3, tangentialPressure: -0.2, \
               twist: 95, pointerType: 'pen', isPrimary: true, persistentDeviceId: 99 \
             }); \
             [e.type, e.bubbles, e.cancelable, e.composed, e.clientX, e.clientY, e.button, \
              e.buttons, e.ctrlKey, e.detail, e.view === window, e.relatedTarget === rel, \
              e.pointerId, e.width, e.height, e.pressure === Math.fround(0.3), \
              e.tangentialPressure === Math.fround(-0.2), e.twist, e.pointerType, \
              e.isPrimary, e.persistentDeviceId].join()",
            "pointermove,true,true,true,12.25,34.5,2,3,true,1,true,true,7,10.5,20.5,true,true,95,pen,true,99",
        ),
        (
            "[e instanceof PointerEvent, e instanceof MouseEvent, e instanceof UIEvent, e instanceof Event, \
              Object.getPrototypeOf(e) === PointerEvent.prototype, \
              Object.getPrototypeOf(PointerEvent.prototype) === MouseEvent.prototype].join()",
            "true,true,true,true,true,true",
        ),
        // `initMouseEvent` replaces only the mouse payload and keeps `PointerEvent` identity.
        (
            "e.initMouseEvent('pointerup', false, true, window, 4, 1, 2, 55, 66, false, true, false, false, 1, null); \
             [e instanceof PointerEvent, e.type, e.bubbles, e.clientX, e.clientY, e.altKey, e.shiftKey, \
              e.detail, e.button, e.pointerId, e.pointerType, e.isPrimary, e.persistentDeviceId].join()",
            "true,pointerup,false,55,66,true,false,4,1,7,pen,true,99",
        ),
        // Non-finite `float` (including binary32 overflow) and `double` throw `TypeError`.
        (
            "['NaN', 'Infinity', '-Infinity', '1e39'].every(v => { \
               try { new PointerEvent('x', { pressure: Number(v) }); return false; } catch (err) { return err instanceof TypeError; } \
             })",
            "true",
        ),
        (
            "['NaN', 'Infinity', '1e39'].every(v => { \
               try { new PointerEvent('x', { tangentialPressure: Number(v) }); return false; } catch (err) { return err instanceof TypeError; } \
             })",
            "true",
        ),
        (
            "['altitudeAngle', 'azimuthAngle', 'width', 'height'].every(k => \
               [NaN, Infinity, -Infinity].every(v => { \
                 try { new PointerEvent('x', { [k]: v }); return false; } catch (err) { return err instanceof TypeError; } \
               }) \
             )",
            "true",
        ),
        // Brand check on `PointerEvent` getter against `MouseEvent`.
        (
            "var get = Object.getOwnPropertyDescriptor(PointerEvent.prototype, 'pointerId').get; \
             (() => { try { get.call(new MouseEvent('m')); return 'no'; } catch (err) { return err instanceof TypeError; } })()",
            "true",
        ),
        // `document.createEvent('PointerEvent')` throws `NotSupportedError` per spec.
        (
            "(() => { try { document.createEvent('PointerEvent'); return 'no'; } catch (err) { return err.name; } })()",
            "NotSupportedError",
        ),
        ("navigator.maxTouchPoints", "0"),
    ];
    for (script, expected) in cases {
        assert_eq!(env.eval(script), expected, "{script}");
    }
}

#[test]
fn pointer_event_angle_conversions_match_spec() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const PI = Math.PI; \
             const tiltCases = [ \
               [0, 0, 0, PI / 2], [0, 90, PI / 2, 0], [0, -90, 3 * PI / 2, 0], \
               [90, 0, 0, 0], [90, 90, 0, 0], [90, -90, 0, 0], \
               [-90, 0, PI, 0], [-90, 90, 0, 0], [-90, -90, 0, 0], \
               [0, 45, PI / 2, PI / 4], [0, -45, 3 * PI / 2, PI / 4], \
               [45, 0, 0, PI / 4], [-45, 0, PI, PI / 4], \
             ]; \
             const tiltOk = tiltCases.every(([tx, ty, az, al]) => { \
               const e = new PointerEvent('pointermove', { tiltX: tx, tiltY: ty }); \
               return e.azimuthAngle === az && e.altitudeAngle === al; \
             }); \
             const q1 = new PointerEvent('pointermove', { tiltX: 30, tiltY: 45 }); \
             const q3 = new PointerEvent('pointermove', { tiltX: -30, tiltY: -45 }); \
             const tan30 = Math.tan(30 * PI / 180); \
             const expectedAlt = Math.atan(1 / Math.sqrt(tan30 * tan30 + 1)); \
             const expectedAz1 = Math.atan2(1, tan30); \
             const expectedAz3 = Math.atan2(-1, -tan30) + 2 * PI; \
             const diagOk = Math.abs(q1.altitudeAngle - expectedAlt) < 1e-12 \
               && Math.abs(q1.azimuthAngle - expectedAz1) < 1e-12 \
               && Math.abs(q3.altitudeAngle - expectedAlt) < 1e-12 \
               && Math.abs(q3.azimuthAngle - expectedAz3) < 1e-12; \
             const angleCases = [ \
               [0, 0, 90, 0], [2 * PI, 0, 90, 0], [PI / 2, 0, 0, 90], [PI, 0, -90, 0], \
               [3 * PI / 2, 0, 0, -90], [PI / 4, 0, 90, 90], [3 * PI / 4, 0, -90, 90], \
               [5 * PI / 4, 0, -90, -90], [7 * PI / 4, 0, 90, -90], [-1, 0, 0, 0], \
               [0, PI / 4, 45, 0], [0, PI / 2, 0, 0], [PI / 2, PI / 4, 0, 45], \
               [PI, PI / 4, -45, 0], [3 * PI / 2, PI / 4, 0, -45], [PI / 4, PI / 4, 35, 35], \
               [PI / 4, PI / 2, 0, 0], \
             ]; \
             const angleOk = angleCases.every(([az, al, tx, ty]) => { \
               const e = new PointerEvent('pointermove', { azimuthAngle: az, altitudeAngle: al }); \
               return e.tiltX === tx && e.tiltY === ty; \
             }); \
             const singleTx = new PointerEvent('pointermove', { tiltX: 45 }); \
             const singleTy = new PointerEvent('pointermove', { tiltY: 45 }); \
             const singleAz = new PointerEvent('pointermove', { azimuthAngle: PI / 4 }); \
             const singleAl = new PointerEvent('pointermove', { altitudeAngle: PI / 4 }); \
             const singleOk = singleTx.tiltY === 0 && singleTx.altitudeAngle === PI / 4 && singleTx.azimuthAngle === 0 \
               && singleTy.tiltX === 0 && singleTy.altitudeAngle === PI / 4 && singleTy.azimuthAngle === PI / 2 \
               && singleAz.altitudeAngle === PI / 2 && singleAz.tiltX === 0 && singleAz.tiltY === 0 \
               && singleAl.azimuthAngle === 0 && singleAl.tiltX === 45 && singleAl.tiltY === 0; \
             const mixed = new PointerEvent('pointermove', { tiltX: 45, azimuthAngle: PI / 4 }); \
             const mixed2 = new PointerEvent('pointermove', { tiltY: 30, altitudeAngle: PI / 4 }); \
             const mixedOk = mixed.tiltX === 45 && mixed.tiltY === 0 && mixed.azimuthAngle === PI / 4 && mixed.altitudeAngle === PI / 2 \
               && mixed2.tiltX === 0 && mixed2.tiltY === 30 && mixed2.azimuthAngle === 0 && mixed2.altitudeAngle === PI / 4; \
             [tiltOk, diagOk, angleOk, singleOk, mixedOk].join()"
        ),
        "true,true,true,true,true"
    );
}

#[test]
fn pointer_event_lists_and_secure_context_gating() {
    use dom_api::{EngineSettings, ScriptEngine};
    use std::time::Instant;

    let make = |secure: bool| {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let top = engine.top_frame();
        let url = if secure {
            "https://example.test/"
        } else {
            "http://example.test/"
        };
        engine
            .create_sandboxed_window(
                top,
                url,
                Instant::now(),
                dom_api::SandboxFlags::NONE,
                false,
                secure,
                true,
                None,
            )
            .expect("a window");
        crate::frames::run(&mut engine, "var log = [];");
        engine
    };

    let mut insecure = make(false);
    crate::frames::run(
        &mut insecure,
        "const p = new PointerEvent('pointermove', { \
           coalescedEvents: [new PointerEvent('pointermove', { clientX: 1 })], \
           predictedEvents: [new PointerEvent('pointermove', { clientX: 2 })], \
         }); \
         log.push('getCoalescedEvents' in p, 'getPredictedEvents' in p, p.getPredictedEvents()[0].clientX);",
    );
    assert_eq!(crate::frames::log(&mut insecure), "false / true / 2");

    let mut secure = make(true);
    crate::frames::run(
        &mut secure,
        "let c1 = new PointerEvent('pointermove', { clientX: 10, pointerId: 11 }); \
         let c2 = new PointerEvent('pointermove', { clientX: 20, pointerId: 12 }); \
         let pr = new PointerEvent('pointermove', { clientX: 30, pointerId: 13 }); \
         const e = new PointerEvent('pointermove', { \
           coalescedEvents: new Set([c1, c2]), \
           predictedEvents: [pr], \
         }); \
         const a1 = e.getCoalescedEvents(); \
         const a2 = e.getCoalescedEvents(); \
         const sameBefore = a1 !== a2 && a1.length === 2 && a1[0] === c1 && a1[1] === c2 \
           && e.getPredictedEvents().length === 1 && e.getPredictedEvents()[0] === pr; \
         c1 = c2 = pr = null; \
         gc(); \
         const coalescedAfter = e.getCoalescedEvents(); \
         const predictedAfter = e.getPredictedEvents(); \
         const wrappedAsPointer = coalescedAfter.every(x => x instanceof PointerEvent) \
           && predictedAfter.every(x => x instanceof PointerEvent); \
         const after = coalescedAfter.map(x => x.clientX + '#' + x.pointerId).join(',') + ':' \
           + predictedAfter.map(x => x.clientX + '#' + x.pointerId).join(','); \
         const bad = [ \
           () => new PointerEvent('x', { coalescedEvents: 42 }), \
           () => new PointerEvent('x', { coalescedEvents: [{}] }), \
           () => new PointerEvent('x', { coalescedEvents: [new MouseEvent('pointermove')] }), \
           () => new PointerEvent('x', { predictedEvents: [new Event('pointermove')] }), \
         ].every(fn => { try { fn(); return false; } catch (err) { return err instanceof TypeError; } }); \
         log.push('getCoalescedEvents' in e, sameBefore, wrappedAsPointer, after, bad);",
    );
    assert_eq!(
        crate::frames::log(&mut secure),
        "true / true / true / 10#11,20#12:30#13 / true"
    );
}

#[test]
fn pointer_event_global_handlers_work_on_all_hosts() {
    let mut env = Env::window("about:blank");
    assert_eq!(
        env.eval(
            "const types = [ \
               'gotpointercapture', 'lostpointercapture', 'pointercancel', 'pointerdown', \
               'pointerenter', 'pointerleave', 'pointermove', 'pointerout', 'pointerover', 'pointerup' \
             ]; \
             const div = document.createElement('div'); \
             const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); \
             const hosts = [window, document, div, svg]; \
             const idlOk = hosts.every(h => types.every(t => { \
               const prop = 'on' + t; \
               if (!(prop in h) || h[prop] !== null) return false; \
               let seen = null; \
               const fn = ev => { seen = ev.type; }; \
               h[prop] = fn; \
               const okSet = h[prop] === fn; \
               h.dispatchEvent(new PointerEvent(t)); \
               h[prop] = null; \
               return okSet && seen === t && h[prop] === null; \
             })); \
             let attrFired = 0; \
             window.__ptrAttr = () => { attrFired++; }; \
             div.setAttribute('onpointerdown', '__ptrAttr()'); \
             div.dispatchEvent(new PointerEvent('pointerdown')); \
             [idlOk, attrFired].join()"
        ),
        "true,1"
    );
}

#[test]
fn trusted_pointer_coordinates_and_activation_match_contract() {
    use dom_api::{FrameLayout, MouseAction, MouseButton, MouseInput, WheelInput};
    use gfx::{ElementBox, NodeId, PointF, RectF, SizeF, Viewport};
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Clone, Copy)]
    struct State {
        hit: Option<NodeId>,
        box_node: Option<NodeId>,
        rect: RectF,
        scroll: PointF,
    }

    struct FractionalLayout {
        document: NodeId,
        state: Rc<Cell<State>>,
    }

    impl FrameLayout for FractionalLayout {
        fn shows(&mut self, document: NodeId) -> bool {
            document == self.document
        }
        fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
        fn element_box(&self, node: NodeId) -> Option<ElementBox> {
            let state = self.state.get();
            (state.box_node == Some(node)).then_some(ElementBox {
                border_box: state.rect,
                start: PointF::new(state.rect.x, state.rect.y),
                block: None,
            })
        }
        fn client_rects(&self, _: NodeId) -> Vec<RectF> {
            Vec::new()
        }
        fn viewport(&self) -> Viewport {
            Viewport {
                size: SizeF::new(800.0, 600.0),
                device_scale_factor: 1.0,
                scroll: self.state.get().scroll,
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
            self.state.get().hit
        }
        fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
            Vec::new()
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

    let setup = || {
        use dom_api::EngineSettings;
        use std::time::Instant;

        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let top = engine.top_frame();
        engine
            .create_window(top, "https://example.test/", Instant::now())
            .expect("a window");
        crate::frames::run(
            &mut engine,
            "var log = []; \
             const html = document.documentElement || document.appendChild(document.createElement('html')); \
             const body = document.body || html.appendChild(document.createElement('body')); \
             const div = document.createElement('div'); \
             div.id = 'target'; \
             body.appendChild(div); \
             window.__target = div;",
        );
        let doc_id = engine.documents_in_tree_order()[0];
        let div_id = engine.dom_and_layout().0.read(|cx| {
            let d = cx.node_by_id(doc_id).unwrap();
            let div = cx.element_by_id(d, "target").unwrap();
            cx.node_id(div)
        });
        let state = Rc::new(Cell::new(State {
            hit: Some(div_id),
            box_node: Some(div_id),
            rect: RectF::new(10.0, 20.0, 100.0, 100.0),
            scroll: PointF::new(0.875, 0.875),
        }));
        engine.set_layout(Box::new(FractionalLayout {
            document: doc_id,
            state: Rc::clone(&state),
        }));
        (engine, div_id, state)
    };
    let eval = |engine: &mut crate::TestEngine, expr: &str| -> String {
        crate::frames::run(engine, &format!("log = [String(({expr}))];"));
        crate::frames::log(engine)
    };

    let (mut env, div_id, state) = setup();
    crate::frames::run(
        &mut env,
        "window.__seen = {}; \
         window.__ctors = {}; \
         const all = [ \
           'pointerover', 'pointerenter', 'pointermove', 'pointerdown', 'pointerup', \
           'pointerout', 'pointerleave', \
           'mouseover', 'mouseenter', 'mousemove', 'mousedown', 'mouseup', \
           'mouseout', 'mouseleave', 'wheel', 'click', 'auxclick', 'contextmenu', 'dblclick' \
         ]; \
         for (const t of all) { \
           window.__target.addEventListener(t, e => { \
             window.__seen[t] = [ \
               e.clientX, e.clientY, e.x, e.y, e.screenX, e.screenY, \
               e.pageX, e.pageY, e.offsetX, e.offsetY \
             ].join(','); \
             window.__ctors[t] = e.constructor.name; \
           }); \
         }",
    );
    let send = |env: &mut crate::TestEngine, action, x, y, buttons| {
        env.handle_mouse(&MouseInput {
            action,
            point: PointF::new(x, y),
            buttons,
            modifiers: 0,
        });
    };
    send(&mut env, MouseAction::Move, 15.75, 25.75, 0);
    for (button, bits, count) in [
        (MouseButton::Primary, 1, 1),
        (MouseButton::Primary, 1, 2),
        (MouseButton::Auxiliary, 4, 1),
        (MouseButton::Secondary, 2, 1),
    ] {
        send(
            &mut env,
            MouseAction::Down {
                button,
                click_count: count,
            },
            15.75,
            25.75,
            bits,
        );
        send(
            &mut env,
            MouseAction::Up {
                button,
                click_count: count,
            },
            15.75,
            25.75,
            0,
        );
    }
    env.handle_wheel(&WheelInput {
        point: PointF::new(15.75, 25.75),
        delta: PointF::new(0.0, 10.0),
        buttons: 0,
        modifiers: 0,
        cancelable: true,
    });
    state.set(State {
        hit: None,
        ..state.get()
    });
    send(&mut env, MouseAction::Move, 15.75, 25.75, 0);

    assert_eq!(
        eval(
            &mut env,
            "(() => { \
               const frac = '15.75,25.75,15.75,25.75,15.75,25.75,16.625,26.625,6.625,6.625'; \
               const rounded = '15,25,15,25,15,25,16,26,7,7'; \
               const ptrTypes = [ \
                 'pointerover', 'pointerenter', 'pointermove', 'pointerdown', 'pointerup', \
                 'pointerout', 'pointerleave' \
               ]; \
               const intTypes = [ \
                 'mouseover', 'mouseenter', 'mousemove', 'mousedown', 'mouseup', \
                 'mouseout', 'mouseleave', 'wheel', 'click', 'auxclick', 'contextmenu', 'dblclick' \
               ]; \
               const ptrOk = ptrTypes.every(t => window.__seen[t] === frac && window.__ctors[t] === 'PointerEvent'); \
               const intOk = intTypes.every(t => window.__seen[t] === rounded); \
               const ctorOk = window.__ctors.click === 'PointerEvent' \
                 && window.__ctors.auxclick === 'PointerEvent' \
                 && window.__ctors.contextmenu === 'PointerEvent' \
                 && window.__ctors.dblclick === 'MouseEvent' \
                 && window.__ctors.wheel === 'WheelEvent'; \
               return [ptrOk, intOk, ctorOk].join(); \
             })()"
        ),
        "true,true,true"
    );

    // Negative coordinates floor toward -Infinity (not truncate toward zero).
    state.set(State {
        hit: Some(div_id),
        box_node: Some(div_id),
        rect: RectF::new(10.0, 20.0, 100.0, 100.0),
        scroll: PointF::new(0.0, 0.0),
    });
    send(&mut env, MouseAction::Move, -2.25, -3.25, 1);
    assert_eq!(
        eval(
            &mut env,
            "[window.__seen.pointermove.split(',').slice(0, 8).join(','), \
              window.__seen.mousemove.split(',').slice(0, 8).join(',')].join('|')"
        ),
        "-2.25,-3.25,-2.25,-3.25,-2.25,-3.25,-2.25,-3.25|-3,-4,-3,-4,-3,-4,-3,-4"
    );

    // Without an element box, `offsetX/Y` fall back to floored `pageX/Y`,
    // while `layerX/Y` keep snapping the raw `pageX/Y` to 1/64 px units.
    crate::frames::run(
        &mut env,
        "window.__layer = ''; \
         window.__target.addEventListener('mousemove', e => { \
           window.__layer = [e.offsetX, e.offsetY, e.layerX, e.layerY].join(','); \
         });",
    );
    state.set(State {
        hit: Some(div_id),
        box_node: None,
        rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        scroll: PointF::new(0.999_999, 0.999_999),
    });
    send(&mut env, MouseAction::Move, 14.0, 24.0, 0);
    assert_eq!(eval(&mut env, "window.__layer"), "14,24,15,25");

    // Untrusted constructors keep full double coordinates, and `element.click()`
    // emits a synthetic `PointerEvent` with `pointerId === -1`.
    assert_eq!(
        eval(
            &mut env,
            "(() => { \
               const m = new MouseEvent('click', { clientX: 15.75, clientY: 25.75, screenX: 15.75, screenY: 25.75 }); \
               const p = new PointerEvent('click', { clientX: 15.75, clientY: 25.75, screenX: 15.75, screenY: 25.75 }); \
               let syn = null; \
               window.__target.addEventListener('click', e => { syn = e; }, { once: true }); \
               window.__target.click(); \
               return [m.clientX, m.screenY, p.clientX, p.screenY, \
                 syn.constructor === PointerEvent, syn.isTrusted, syn.pointerId, \
                 syn.pointerType, syn.width, syn.height, syn.pressure, syn.isPrimary].join(','); \
             })()"
        ),
        "15.75,25.75,15.75,25.75,true,false,-1,,1,1,0,false"
    );

    // Trusted `pointerdown` sets transient user activation before dispatch even
    // when canceled (so `mousedown` never runs).
    let (mut env, _, _) = setup();
    crate::frames::run(
        &mut env,
        "window.__act = ''; \
         window.__mousedown = false; \
         window.__target.addEventListener('pointerdown', e => { \
           e.preventDefault(); \
           window.__act = navigator.userActivation.isActive + ',' + navigator.userActivation.hasBeenActive; \
         }); \
         window.__target.addEventListener('mousedown', () => { window.__mousedown = true; });",
    );
    assert_eq!(
        eval(
            &mut env,
            "navigator.userActivation.isActive + ',' + navigator.userActivation.hasBeenActive"
        ),
        "false,false"
    );
    env.handle_mouse(&MouseInput {
        action: MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        point: PointF::new(15.0, 25.0),
        buttons: 1,
        modifiers: 0,
    });
    assert_eq!(
        eval(&mut env, "window.__act + ':' + window.__mousedown"),
        "true,true:false"
    );
}

#[test]
fn pointer_capture_lifecycle_errors_and_disconnect() {
    use dom_api::{EngineSettings, FrameLayout, MouseAction, MouseButton, MouseInput};
    use gfx::{ElementBox, NodeId, PointF, RectF, SizeF, Viewport};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Instant;

    struct HitLayout {
        document: NodeId,
        hit: Rc<Cell<Option<NodeId>>>,
    }

    impl FrameLayout for HitLayout {
        fn shows(&mut self, document: NodeId) -> bool {
            document == self.document
        }
        fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
        fn element_box(&self, _: NodeId) -> Option<ElementBox> {
            None
        }
        fn client_rects(&self, _: NodeId) -> Vec<RectF> {
            Vec::new()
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
            self.hit.get()
        }
        fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
            Vec::new()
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

    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    crate::frames::run(
        &mut engine,
        "var log = []; \
         const html = document.appendChild(document.createElement('html')); \
         const body = html.appendChild(document.createElement('body')); \
         for (const id of ['a', 'b', 'c', 'host']) { \
           const el = document.createElement('div'); \
           el.id = id; \
           body.appendChild(el); \
           window[id] = el; \
         } \
         window.detached = document.createElement('div'); \
         window.shadowRoot = host.attachShadow({ mode: 'open' }); \
         window.shadowChild = shadowRoot.appendChild(document.createElement('div')); \
         shadowChild.id = 'shadowChild'; \
         window.errName = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };",
    );
    let doc_id = engine.documents_in_tree_order()[0];
    let id_of = |engine: &mut crate::TestEngine, id: &str| {
        engine.dom_and_layout().0.read(|cx| {
            let d = cx.node_by_id(doc_id).unwrap();
            cx.node_id(cx.element_by_id(d, id).unwrap())
        })
    };
    let a_id = id_of(&mut engine, "a");
    let c_id = id_of(&mut engine, "c");
    let hit = Rc::new(Cell::new(Some(a_id)));
    engine.set_layout(Box::new(HitLayout {
        document: doc_id,
        hit: Rc::clone(&hit),
    }));
    let eval = |engine: &mut crate::TestEngine, expr: &str| -> String {
        crate::frames::run(engine, &format!("log = [String(({expr}))];"));
        crate::frames::log(engine)
    };
    let send = |engine: &mut crate::TestEngine, action, buttons| {
        engine.handle_mouse(&MouseInput {
            action,
            point: PointF::new(10.0, 10.0),
            buttons,
            modifiers: 0,
        });
    };
    let down = MouseAction::Down {
        button: MouseButton::Primary,
        click_count: 1,
    };
    let up = MouseAction::Up {
        button: MouseButton::Primary,
        click_count: 1,
    };

    // Before any mouse input enters the local root, pointerId 1 is unknown.
    // `NotFoundError` takes precedence over `InvalidStateError` on detached nodes.
    assert_eq!(
        eval(
            &mut engine,
            "[errName(() => a.setPointerCapture(1)), \
              errName(() => detached.setPointerCapture(1)), \
              errName(() => a.releasePointerCapture(1)), \
              a.hasPointerCapture(1)].join(',')"
        ),
        "NotFoundError,NotFoundError,NotFoundError,false"
    );

    // Once the mouse hovers (`buttons == 0`), pointerId 1 is known: unknown ids
    // still throw `NotFoundError`, detached nodes throw `InvalidStateError`, and
    // connected nodes silently ignore capture while no button is held.
    send(&mut engine, MouseAction::Move, 0);
    assert_eq!(
        eval(
            &mut engine,
            "[errName(() => a.setPointerCapture(2)), \
              errName(() => a.releasePointerCapture(2)), \
              errName(() => detached.setPointerCapture(1)), \
              errName(() => a.setPointerCapture(1)), \
              a.hasPointerCapture(1), \
              errName(() => a.releasePointerCapture(1))].join(',')"
        ),
        "NotFoundError,NotFoundError,InvalidStateError,ok,false,ok"
    );

    // Acquire capture on `b` during `pointerdown` on `a`, drag over `c`, and
    // verify boundary order, flags, retargeting, implicit release and `click@b`.
    crate::frames::run(
        &mut engine,
        "window.events = []; \
         window.flags = {}; \
         const tracked = ['pointerout', 'pointerleave', 'pointerover', 'pointerenter', \
           'gotpointercapture', 'lostpointercapture', 'pointermove', 'pointerup', 'click', 'mouseup']; \
         for (const el of [a, b, c]) { \
           for (const t of tracked) { \
             el.addEventListener(t, e => { \
               if (e.eventPhase === e.AT_TARGET) { \
                 events.push(t + '@' + el.id); \
                 if (t === 'gotpointercapture' || t === 'lostpointercapture') { \
                   flags[t] = [e.bubbles, e.cancelable, e.composed, e.button, e.detail, e.pointerId, e.pointerType].join(','); \
                 } \
               } \
             }); \
           } \
         } \
         const onDown = e => { \
           b.setPointerCapture(e.pointerId); \
           window.hasAfterSet = b.hasPointerCapture(1) + ',' + a.hasPointerCapture(1) + ',' + b.hasPointerCapture(2); \
           /* Releasing a non-capturing element leaves b's pending capture intact. */ \
           a.releasePointerCapture(e.pointerId); \
           window.hasAfterOtherRelease = b.hasPointerCapture(1); \
         }; \
         a.addEventListener('pointerdown', onDown, { once: true });",
    );
    send(&mut engine, down, 1);
    assert_eq!(
        eval(&mut engine, "hasAfterSet + ':' + hasAfterOtherRelease"),
        "true,false,false:true"
    );
    hit.set(Some(c_id));
    send(&mut engine, MouseAction::Move, 1);
    send(&mut engine, up, 0);
    assert_eq!(
        eval(&mut engine, "events.join(' ')"),
        "pointerout@a pointerleave@a pointerover@b pointerenter@b gotpointercapture@b \
         pointermove@b pointerup@b lostpointercapture@b \
         pointerout@b pointerleave@b pointerover@c pointerenter@c mouseup@b click@b"
    );
    assert_eq!(
        eval(
            &mut engine,
            "flags.gotpointercapture + '|' + flags.lostpointercapture"
        ),
        "true,false,true,-1,0,1,mouse|true,false,true,-1,0,1,mouse"
    );
    assert_eq!(eval(&mut engine, "b.hasPointerCapture(1)"), "false");

    // Calling `releasePointerCapture` inside `gotpointercapture` defers
    // `lostpointercapture` until the next pointer event, and retargeting `b -> c`
    // emits `lostpointercapture@b` before boundaries and `gotpointercapture@c`.
    hit.set(Some(a_id));
    send(&mut engine, MouseAction::Move, 0);
    crate::frames::run(
        &mut engine,
        "events = []; \
         a.addEventListener('pointerdown', e => b.setPointerCapture(e.pointerId), { once: true }); \
         b.addEventListener('gotpointercapture', e => { \
           c.setPointerCapture(e.pointerId); \
         }, { once: true }); \
         c.addEventListener('gotpointercapture', e => { \
           c.releasePointerCapture(e.pointerId); \
           window.hasAfterRelease = c.hasPointerCapture(1); \
         }, { once: true });",
    );
    send(&mut engine, down, 1);
    send(&mut engine, MouseAction::Move, 1);
    assert_eq!(
        eval(&mut engine, "events.join(' ')"),
        "pointerout@a pointerleave@a pointerover@b pointerenter@b gotpointercapture@b pointermove@b"
    );
    crate::frames::run(&mut engine, "events = [];");
    send(&mut engine, MouseAction::Move, 1);
    assert_eq!(
        eval(&mut engine, "hasAfterRelease + ':' + events.join(' ')"),
        "false:lostpointercapture@b pointerout@b pointerleave@b pointerover@c pointerenter@c gotpointercapture@c pointermove@c"
    );
    crate::frames::run(&mut engine, "events = [];");
    send(&mut engine, MouseAction::Move, 1);
    assert_eq!(
        eval(&mut engine, "events.join(' ')"),
        "lostpointercapture@c pointerout@c pointerleave@c pointerover@a pointerenter@a pointermove@a"
    );
    send(&mut engine, up, 0);

    // Removing the capturing node (including inside a shadow root) inside
    // `gotpointercapture` clears `hasPointerCapture` immediately, does NOT fire
    // `lostpointercapture` synchronously or on the removed node, and flushes
    // `lostpointercapture` at `document` prior to the pending pointer event.
    crate::frames::run(
        &mut engine,
        "window.discLog = []; \
         document.addEventListener('lostpointercapture', e => { \
           if (e.target === document) discLog.push('lost@document'); \
         }); \
         for (const node of [b, shadowChild]) { \
           node.addEventListener('lostpointercapture', () => discLog.push('BAD@' + node.id)); \
           node.addEventListener('pointermove', () => discLog.push('move@' + node.id)); \
         } \
         a.addEventListener('pointerdown', e => b.setPointerCapture(e.pointerId), { once: true }); \
         b.addEventListener('gotpointercapture', () => { \
           discLog.push('got@b'); \
           b.remove(); \
           discLog.push('has=' + b.hasPointerCapture(1)); \
           discLog.push('afterRemove'); \
         }, { once: true }); \
         a.addEventListener('pointermove', () => discLog.push('move@a'), { once: true });",
    );
    send(&mut engine, down, 1);
    send(&mut engine, MouseAction::Move, 1);
    send(&mut engine, up, 0);
    assert_eq!(
        eval(&mut engine, "discLog.join(' ')"),
        "got@b has=false afterRemove lost@document move@a"
    );

    crate::frames::run(
        &mut engine,
        "discLog = []; \
         a.addEventListener('pointerdown', e => shadowChild.setPointerCapture(e.pointerId), { once: true }); \
         shadowChild.addEventListener('gotpointercapture', () => { \
           discLog.push('got@shadowChild'); \
           shadowChild.remove(); \
         }, { once: true }); \
         a.addEventListener('pointerup', () => discLog.push('up@a'), { once: true });",
    );
    send(&mut engine, down, 1);
    send(&mut engine, up, 0);
    assert_eq!(
        eval(&mut engine, "discLog.join(' ')"),
        "got@shadowChild lost@document up@a"
    );

    // Removing the pointer from the viewport releases active capture and marks
    // pointerId 1 unknown again.
    crate::frames::run(
        &mut engine,
        "window.leaveLost = 0; \
         c.addEventListener('lostpointercapture', () => { leaveLost++; }); \
         a.addEventListener('pointerdown', e => c.setPointerCapture(e.pointerId), { once: true });",
    );
    send(&mut engine, down, 1);
    send(&mut engine, MouseAction::Move, 1);
    engine.mouse_leave();
    assert_eq!(
        eval(
            &mut engine,
            "leaveLost + ':' + errName(() => a.setPointerCapture(1))"
        ),
        "1:NotFoundError"
    );
}

#[test]
fn mouse_pointer_and_wheel_screen_coords_use_view_screen_rect() {
    use dom_api::{EngineSettings, FrameLayout, MouseAction, MouseButton, MouseInput, WheelInput};
    use gfx::{ElementBox, NodeId, PointF, RectF, SizeF, Viewport};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Instant;

    struct OffsetLayout {
        document: NodeId,
        target: NodeId,
        window_rect: Option<RectF>,
        view_rect: Rc<Cell<Option<RectF>>>,
    }

    impl FrameLayout for OffsetLayout {
        fn shows(&mut self, document: NodeId) -> bool {
            document == self.document
        }
        fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
        fn element_box(&self, node: NodeId) -> Option<ElementBox> {
            (node == self.target).then_some(ElementBox {
                border_box: RectF::new(0.0, 0.0, 200.0, 200.0),
                start: PointF::new(0.0, 0.0),
                block: None,
            })
        }
        fn client_rects(&self, _: NodeId) -> Vec<RectF> {
            Vec::new()
        }
        fn viewport(&self) -> Viewport {
            Viewport {
                size: SizeF::new(780.0, 600.0),
                device_scale_factor: 1.0,
                scroll: PointF::new(0.0, 0.0),
                content_size: SizeF::new(780.0, 600.0),
            }
        }
        fn window_screen_rect(&self) -> Option<RectF> {
            self.window_rect
        }
        fn view_screen_rect(&self) -> Option<RectF> {
            self.view_rect.get()
        }
        fn computed_style<'gc>(
            &self,
            _: &dom::Cx<'_, 'gc>,
            _: dom::NodeRef<'gc>,
        ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
            None
        }
        fn element_at(&mut self, _: PointF) -> Option<NodeId> {
            Some(self.target)
        }
        fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
            vec![self.target]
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

    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_window(top, "https://example.test/", Instant::now())
        .expect("a window");
    crate::frames::run(
        &mut engine,
        "var log = []; \
         const html = document.documentElement || document.appendChild(document.createElement('html')); \
         const body = document.body || html.appendChild(document.createElement('body')); \
         const div = document.createElement('div'); \
         div.id = 'target'; \
         body.appendChild(div); \
         window.__seen = {}; \
         for (const t of ['mousemove', 'mousedown', 'mouseup', 'click', 'contextmenu', \
                          'pointermove', 'pointerdown', 'pointerup', 'wheel']) { \
           div.addEventListener(t, e => { \
             window.__seen[t] = [e.clientX, e.clientY, e.screenX, e.screenY].join(','); \
           }); \
         }",
    );
    let doc_id = engine.documents_in_tree_order()[0];
    let div_id = engine.dom_and_layout().0.read(|cx| {
        let d = cx.node_by_id(doc_id).unwrap();
        let div = cx.element_by_id(d, "target").unwrap();
        cx.node_id(div)
    });
    let view_rect = Rc::new(Cell::new(Some(RectF::new(120.0, 134.0, 780.0, 600.0))));
    engine.set_layout(Box::new(OffsetLayout {
        document: doc_id,
        target: div_id,
        window_rect: Some(RectF::new(100.0, 50.0, 800.0, 684.0)),
        view_rect: Rc::clone(&view_rect),
    }));

    let eval = |engine: &mut crate::TestEngine, expr: &str| -> String {
        crate::frames::run(engine, &format!("log = [String(({expr}))];"));
        crate::frames::log(engine)
    };
    assert_eq!(
        eval(&mut engine, "window.screenX + ',' + window.screenY"),
        "100,50"
    );

    let send = |engine: &mut crate::TestEngine, action, buttons| {
        engine.handle_mouse(&MouseInput {
            action,
            point: PointF::new(30.0, 40.0),
            buttons,
            modifiers: 0,
        });
    };
    send(&mut engine, MouseAction::Move, 0);
    send(
        &mut engine,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        1,
    );
    send(
        &mut engine,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 1,
        },
        0,
    );
    send(
        &mut engine,
        MouseAction::Down {
            button: MouseButton::Secondary,
            click_count: 1,
        },
        2,
    );
    send(
        &mut engine,
        MouseAction::Up {
            button: MouseButton::Secondary,
            click_count: 1,
        },
        0,
    );
    engine.handle_wheel(&WheelInput {
        point: PointF::new(30.0, 40.0),
        delta: PointF::new(0.0, 12.0),
        buttons: 0,
        modifiers: 0,
        cancelable: true,
    });

    for event in [
        "mousemove",
        "mousedown",
        "mouseup",
        "click",
        "contextmenu",
        "pointermove",
        "pointerdown",
        "pointerup",
        "wheel",
    ] {
        assert_eq!(
            eval(&mut engine, &format!("window.__seen['{event}']")),
            "30,40,150,174",
            "{event} must offset screenX/Y by view_screen_rect origin (120, 134)"
        );
    }

    // Without a `view_screen_rect` (e.g., headless default), offset falls back to (0, 0).
    view_rect.set(None);
    send(&mut engine, MouseAction::Move, 0);
    engine.handle_wheel(&WheelInput {
        point: PointF::new(30.0, 40.0),
        delta: PointF::new(0.0, 12.0),
        buttons: 0,
        modifiers: 0,
        cancelable: true,
    });
    assert_eq!(
        eval(&mut engine, "window.__seen['mousemove']"),
        "30,40,30,40"
    );
    assert_eq!(eval(&mut engine, "window.__seen['wheel']"), "30,40,30,40");
}
