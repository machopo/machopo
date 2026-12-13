//! The mouse on a document through `EventHandler`, the frame's hit test
//! the tests' layout (`geometry::Fake`'s point): the boundary events and
//! their related targets, `mousemove` and its movement, clicks and their
//! targets, the secondary button's events, `:hover` and `:active`, a
//! target taken out by a listener, a checkpoint after each event; and the
//! keys' events at the body.

use std::rc::Rc;

use dom::NodeRoot;
use dom_api::{EventHandler, KeyInput, MouseAction, MouseButton, MouseInput};
use gfx::{NodeId, PointF};

use crate::geometry::{append, fake, id, page};
use crate::{Action, Arg, TestDom, This, call_on, with_host};

const TYPES: [&str; 11] = [
    "mouseover",
    "mouseout",
    "mouseenter",
    "mouseleave",
    "mousemove",
    "mousedown",
    "mouseup",
    "click",
    "dblclick",
    "auxclick",
    "contextmenu",
];

/// A page of `<section><p></p></section><div></div>` in the
/// body, every mouse event listened to at the document (capturing: the
/// boundary events don't bubble); the document, the root, the body, the
/// section (`a`), the paragraph (`b`), the div (`c`).
fn mouse_page() -> (TestDom, Vec<Rc<NodeRoot>>) {
    let (mut dom, mut nodes, _) = page(false, &["section", "div"]);
    let b = append(&mut dom, &nodes[3], "p");
    let c = nodes.remove(4);
    nodes.push(b);
    nodes.push(c);
    for (index, &event_type) in TYPES.iter().enumerate() {
        let (result, _) = call_on(
            &mut dom,
            This::Node(nodes[0].clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[
                Arg::Str(event_type),
                Arg::Callback(index as u64 + 1),
                Arg::Bool(true),
            ],
        );
        result.unwrap();
    }
    (dom, nodes)
}

/// The mouse over `at` (none: nothing the hit test finds, the root) at
/// `point`, doing `action` with `buttons` down after it.
fn mouse(
    dom: &mut TestDom,
    handler: &mut EventHandler,
    document: &Rc<NodeRoot>,
    at: Option<NodeId>,
    input: MouseInput,
) {
    fake(dom, |fake| fake.at = at);
    with_host(dom, |host| handler.handle_mouse(host, document, &input));
}

fn input(action: MouseAction, x: f32, y: f32, buttons: u16) -> MouseInput {
    MouseInput {
        action,
        point: PointF::new(x, y),
        buttons,
        modifiers: dom::modifiers::SHIFT,
    }
}

/// The events logged since the last call by the document's capturing
/// listeners: type, target, related target.
fn events(dom: &TestDom) -> Vec<String> {
    dom.1
        .log
        .borrow_mut()
        .drain(..)
        .filter(|call| call.callback <= TYPES.len() as u64)
        .map(|call| {
            let mut entry = format!("{} {}", call.event_type, call.event_target);
            if !call.related.is_empty() {
                entry.push('<');
                entry.push_str(&call.related);
            }
            entry
        })
        .collect()
}

#[test]
fn boundary_events_follow_the_pointer() {
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, _, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let (b_id, c_id) = (id(&dom, b), id(&dom, c));
    // Bubbling: `mouseenter` and `mouseleave` reach it only at the document.
    let (result, _) = call_on(
        &mut dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("mouseenter"), Arg::Callback(50), Arg::Bool(false)],
    );
    result.unwrap();
    let (result, _) = call_on(
        &mut dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("mouseleave"), Arg::Callback(51), Arg::Bool(false)],
    );
    result.unwrap();
    let mut handler = EventHandler::default();
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 10.0, 10.0, 0),
    );
    let bubbled: Vec<String> = dom
        .1
        .log
        .borrow()
        .iter()
        .filter(|call| call.callback == 50)
        .map(|call| call.event_target.clone())
        .collect();
    assert_eq!(bubbled, ["#document"]);
    assert_eq!(
        events(&dom),
        [
            "mouseover P",
            "mouseenter #document",
            "mouseenter HTML",
            "mouseenter BODY",
            "mouseenter SECTION",
            "mouseenter P",
            "mousemove P"
        ]
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, 15.0, 7.0, 0),
    );
    let log = dom.1.log.borrow().clone();
    assert!(
        !log.iter().any(|call| call.callback == 51),
        "the elements' mouseleave doesn't bubble to the document"
    );
    assert_eq!(
        events(&dom),
        [
            "mouseout P<DIV",
            "mouseleave P<DIV",
            "mouseleave SECTION<DIV",
            "mouseover DIV<P",
            "mouseenter DIV<P",
            "mousemove DIV"
        ]
    );
    // From the last point; the modifiers and the buttons as given, the
    // boundary events with no movement.
    let moved = log.last().unwrap().mouse.unwrap();
    assert_eq!(
        (
            moved.movement_x,
            moved.movement_y,
            moved.client_x,
            moved.client_y
        ),
        (5.0, -3.0, 15.0, 7.0)
    );
    assert_eq!(
        (moved.modifiers, moved.buttons, moved.button, moved.detail),
        (dom::modifiers::SHIFT, 0, 0, 0)
    );
    assert_eq!(log[0].mouse.unwrap().movement_x, 0.0);
    assert!(log.iter().all(|call| call.trusted));
    // The same element: no boundary events.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, 16.0, 7.0, 0),
    );
    assert_eq!(events(&dom), ["mousemove DIV"]);
    // Out of the viewport: nothing is under it.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, 900.0, 7.0, 0),
    );
    assert_eq!(
        events(&dom),
        [
            "mouseout DIV",
            "mouseleave DIV",
            "mouseleave BODY",
            "mouseleave HTML",
            "mouseleave #document"
        ]
    );
    // Nothing hit in the viewport: the root.
    mouse(
        &mut dom,
        &mut handler,
        document,
        None,
        input(MouseAction::Move, 1.0, 1.0, 0),
    );
    assert_eq!(
        events(&dom),
        [
            "mouseover HTML",
            "mouseenter #document",
            "mouseenter HTML",
            "mousemove HTML"
        ]
    );
    // A checkpoint after each pointer and mouse event.
    assert_eq!(dom.1.checkpoints.get(), 2 * (7 + 6 + 1 + 5 + 4));
}

#[test]
fn a_click_goes_to_what_the_press_and_the_release_share() {
    let (mut dom, nodes) = mouse_page();
    let [document, _, body, _, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let (b_id, c_id) = (id(&dom, b), id(&dom, c));
    let mut handler = EventHandler::default();
    let down = |button, count| MouseAction::Down {
        button,
        click_count: count,
    };
    let up = |button, count| MouseAction::Up {
        button,
        click_count: count,
    };
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(down(MouseButton::Primary, 1), 1.0, 1.0, 1),
    );
    events(&dom);
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(up(MouseButton::Primary, 1), 1.0, 1.0, 0),
    );
    let log = dom.1.log.borrow().clone();
    assert_eq!(events(&dom), ["mouseup P", "click P"]);
    let clicked = log[1].mouse.unwrap();
    assert_eq!((clicked.button, clicked.buttons, clicked.detail), (0, 0, 1));
    // A second click: `dblclick` after it.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(down(MouseButton::Primary, 2), 1.0, 1.0, 1),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(up(MouseButton::Primary, 2), 1.0, 1.0, 0),
    );
    assert_eq!(
        events(&dom),
        ["mousedown P", "mouseup P", "click P", "dblclick P"]
    );
    // Down on `b`, up on `c`: the click at the body, which has both.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(down(MouseButton::Primary, 1), 1.0, 1.0, 1),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(up(MouseButton::Primary, 1), 1.0, 1.0, 0),
    );
    let log = events(&dom);
    assert_eq!(log[0], "mousedown P");
    assert_eq!(&log[log.len() - 2..], ["mouseup DIV", "click BODY"]);
    let _ = body;
    // The auxiliary button: `auxclick`, no `click`, its own `button`.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(down(MouseButton::Auxiliary, 1), 1.0, 1.0, 4),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(up(MouseButton::Auxiliary, 1), 1.0, 1.0, 0),
    );
    let log = dom.1.log.borrow().clone();
    assert_eq!(
        events(&dom),
        ["mousedown DIV", "mouseup DIV", "auxclick DIV"]
    );
    assert_eq!(
        (log[0].mouse.unwrap().button, log[0].mouse.unwrap().buttons),
        (1, 4)
    );
    // The secondary one: `contextmenu` (on the press, but on Windows),
    // `auxclick`.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(down(MouseButton::Secondary, 1), 1.0, 1.0, 2),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(up(MouseButton::Secondary, 1), 1.0, 1.0, 0),
    );
    let expected: &[&str] = if cfg!(windows) {
        &[
            "mousedown DIV",
            "mouseup DIV",
            "auxclick DIV",
            "contextmenu DIV",
        ]
    } else {
        &[
            "mousedown DIV",
            "contextmenu DIV",
            "mouseup DIV",
            "auxclick DIV",
        ]
    };
    let log = dom.1.log.borrow().clone();
    assert_eq!(events(&dom), expected);
    let menu = log
        .iter()
        .find(|call| call.event_type == "contextmenu")
        .unwrap()
        .mouse
        .unwrap();
    assert_eq!((menu.button, menu.detail), (2, 0));
    // A release with no press: no click.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(up(MouseButton::Primary, 1), 1.0, 1.0, 0),
    );
    assert_eq!(events(&dom), ["mouseup DIV"]);
}

#[test]
fn hover_and_active_chains() {
    let (mut dom, nodes) = mouse_page();
    let [document, html, body, a, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let (b_id, c_id) = (id(&dom, b), id(&dom, c));
    let mut handler = EventHandler::default();
    let states = |dom: &TestDom| {
        dom.read(|cx| {
            [html, body, a, b, c].map(|node| {
                let node = node.get(cx.gc);
                (cx.is_hovered(node), cx.is_active(node))
            })
        })
    };
    let (none, hover, both, active) = ((false, false), (true, false), (true, true), (false, true));
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 1.0, 1.0, 0),
    );
    assert_eq!(states(&dom), [hover, hover, hover, hover, none]);
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(
            MouseAction::Down {
                button: MouseButton::Primary,
                click_count: 1,
            },
            1.0,
            1.0,
            1,
        ),
    );
    assert_eq!(states(&dom), [both, both, both, both, none]);
    // With the button down, `:hover` keeps to the active chain.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, 1.0, 1.0, 1),
    );
    assert_eq!(states(&dom), [both, both, active, active, none]);
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(
            MouseAction::Up {
                button: MouseButton::Primary,
                click_count: 1,
            },
            1.0,
            1.0,
            0,
        ),
    );
    assert_eq!(states(&dom), [hover, hover, none, none, hover]);
    assert!(dom.read(|cx| {
        let document = document.get(cx.gc);
        cx.active_element(document).is_none()
            && cx
                .hover_element(document)
                .is_some_and(|hover| elise::Gc::ptr_eq(hover, c.get(cx.gc)))
    }));
    // Outside: nothing.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, -1.0, 1.0, 0),
    );
    assert_eq!(states(&dom), [none; 5]);
}

/// A listener takes the element the pointer just entered out: the move's
/// own event goes to the nearest ancestor still there, `:hover` moves
/// there, and leaving it sends no `mouseout` at the element gone.
#[test]
fn a_target_taken_out_by_a_listener() {
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, a, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let (b_id, c_id) = (id(&dom, b), id(&dom, c));
    // The paragraph's own `mouseover` listener.
    dom.1.actions.borrow_mut().insert(100, Action::Detach);
    let mut handler = EventHandler::default();
    let (result, _) = call_on(
        &mut dom,
        This::Node(b.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("mouseover"), Arg::Callback(100), Arg::Bool(false)],
    );
    result.unwrap();
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 1.0, 1.0, 0),
    );
    assert_eq!(
        events(&dom),
        [
            "mouseover P",
            "mouseenter #document",
            "mouseenter HTML",
            "mouseenter BODY",
            "mouseenter SECTION",
            "mousemove SECTION"
        ],
        "the paragraph's `mouseenter` out of the document's path"
    );
    assert!(dom.read(|cx| {
        let (a, b) = (a.get(cx.gc), b.get(cx.gc));
        !cx.is_connected(b)
            && !cx.is_hovered(b)
            && cx.is_hovered(a)
            && cx
                .hover_element(document.get(cx.gc))
                .is_some_and(|hover| elise::Gc::ptr_eq(hover, a))
    }));
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(c_id),
        input(MouseAction::Move, 1.0, 1.0, 0),
    );
    assert_eq!(
        events(&dom),
        [
            "mouseleave SECTION<DIV",
            "mouseover DIV<SECTION",
            "mouseenter DIV<SECTION",
            "mousemove DIV"
        ]
    );
}

#[test]
fn nothing_without_a_layout() {
    let (dom, nodes) = mouse_page();
    dom.1.layout.take();
    let mut handler = EventHandler::default();
    with_host(&dom, |host| {
        handler.handle_mouse(host, &nodes[0], &input(MouseAction::Move, 1.0, 1.0, 0));
    });
    assert!(events(&dom).is_empty());
}

/// A UI event's and a mouse event's wrappers are of their interfaces,
/// whoever made them.
#[test]
fn ui_events_are_of_their_interfaces() {
    let mut dom = TestDom::new();
    let (ui, mouse, plain) = dom.mutate(|cx| {
        let api = dom_api::ApiCx::new(cx);
        let flags = dom::EventFlags::default();
        let ui = cx.create_event(dom::names::intern("u"), flags, None);
        cx.set_ui_event_data(ui, None, 1);
        let mouse = cx.create_event(dom::names::intern("m"), flags, None);
        cx.set_mouse_event_data(mouse, None, &dom::MouseEventInfo::default(), None);
        let plain = cx.create_event(dom::names::intern("e"), flags, None);
        let interface = |event| {
            dom_api::INTERFACES[dom_api::interface_of(&api, dom::ObjectRef::Event(event))].name
        };
        (interface(ui), interface(mouse), interface(plain))
    });
    assert_eq!((ui, mouse, plain), ("UIEvent", "MouseEvent", "Event"));
}

pub(crate) fn key(down: bool, key: &str, text: &str, modifiers: u16) -> KeyInput {
    KeyInput {
        down,
        key: key.to_owned(),
        code: "KeyA".to_owned(),
        key_code: 65,
        text: text.to_owned(),
        location: 0,
        repeat: false,
        modifiers,
        clipboard_token: None,
        mac: cfg!(target_os = "macos"),
    }
}

/// A key's events at the body (no focus yet), else the root: `keydown`,
/// `keypress` for one that types something (its character the codes)
/// unless the `keydown` was canceled or it is a shortcut, `keyup`.
#[test]
fn keys_go_to_the_body() {
    let (mut dom, nodes) = mouse_page();
    let document = &nodes[0];
    for event_type in ["keydown", "keypress", "keyup"] {
        let (result, _) = call_on(
            &mut dom,
            This::Node(document.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[Arg::Str(event_type), Arg::Callback(1), Arg::Bool(true)],
        );
        result.unwrap();
    }
    let mut handler = EventHandler::default();
    let keys = |dom: &mut TestDom, handler: &mut EventHandler, input: KeyInput| {
        with_host(dom, |host| handler.handle_key(host, document, &input));
        dom.1
            .log
            .borrow_mut()
            .drain(..)
            .map(|call| format!("{} {} {}", call.event_type, call.event_target, call.trusted))
            .collect::<Vec<_>>()
    };
    let checkpoints = dom.1.checkpoints.get();
    assert_eq!(
        keys(&mut dom, &mut handler, key(true, "a", "a", 0)),
        ["keydown BODY true", "keypress BODY true"]
    );
    assert_eq!(dom.1.checkpoints.get(), checkpoints + 2);
    assert_eq!(
        keys(&mut dom, &mut handler, key(false, "a", "", 0)),
        ["keyup BODY true"]
    );
    // Enter's carriage return types; other control characters, a
    // shortcut and a key that types nothing don't.
    assert_eq!(
        keys(&mut dom, &mut handler, key(true, "Enter", "\r", 0)).len(),
        2
    );
    assert_eq!(
        keys(&mut dom, &mut handler, key(true, "Backspace", "\u{8}", 0)).len(),
        1
    );
    assert_eq!(
        keys(
            &mut dom,
            &mut handler,
            key(true, "a", "a", dom::modifiers::CTRL)
        )
        .len(),
        1
    );
    assert_eq!(
        keys(
            &mut dom,
            &mut handler,
            key(true, "a", "a", dom::modifiers::META)
        )
        .len(),
        1
    );
    assert_eq!(
        keys(
            &mut dom,
            &mut handler,
            key(true, "a", "a", dom::modifiers::CTRL | dom::modifiers::ALT)
        )
        .len(),
        2,
        "AltGr"
    );
    assert_eq!(
        keys(
            &mut dom,
            &mut handler,
            key(true, "Shift", "", dom::modifiers::SHIFT)
        )
        .len(),
        1
    );
    // A canceled `keydown`: no `keypress`.
    dom.1.actions.borrow_mut().insert(1, Action::Cancel);
    assert_eq!(
        keys(&mut dom, &mut handler, key(true, "a", "a", 0)),
        ["keydown BODY true"]
    );
    dom.1.actions.borrow_mut().clear();
    // No body: the root.
    dom.mutate(|cx| cx.remove(nodes[2].get(cx.gc)));
    assert_eq!(
        keys(&mut dom, &mut handler, key(false, "a", "", 0)),
        ["keyup HTML true"]
    );
}

/// A key event's data: the input's, a `keypress`'s codes its character.
#[test]
fn a_key_events_data() {
    let (mut dom, nodes) = mouse_page();
    let document = &nodes[0];
    let mut handler = EventHandler::default();
    let (result, _) = call_on(
        &mut dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("keypress"), Arg::Callback(1), Arg::Bool(true)],
    );
    result.unwrap();
    let input = KeyInput {
        location: 3,
        repeat: true,
        ..key(true, "é", "é", dom::modifiers::SHIFT)
    };
    with_host(&dom, |host| handler.handle_key(host, document, &input));
    let keypress = dom.1.keys.borrow().last().cloned().expect("a keypress");
    assert_eq!(
        (
            keypress.key.to_string(),
            keypress.code.to_string(),
            keypress.location,
            keypress.repeat,
            keypress.modifiers
        ),
        (
            "é".to_owned(),
            "KeyA".to_owned(),
            3,
            true,
            dom::modifiers::SHIFT
        )
    );
    assert_eq!((keypress.char_code, keypress.key_code), (233, 233));
}

/// The pointer over a slotted node: the chains are the flat tree's, the
/// slot among them (its own `mouseenter` and `mouseleave`, which aren't
/// composed: heard at it, not at the document), the host the common
/// ancestor with what is next to it in the shadow tree.
#[test]
fn boundary_events_go_up_the_flat_tree() {
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, a, b, _] = nodes.as_slice() else {
        unreachable!()
    };
    // The section a host: its paragraph in its shadow tree's slot, beside
    // an `<i>` of the shadow tree.
    let (slot, i) = dom.mutate(|cx| {
        let host = a.get(cx.gc);
        let owner = cx.document_of(host);
        let root = cx.attach_shadow(
            host,
            dom::ShadowRootInit {
                mode: dom::ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: dom::SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        let slot = cx.create_element(owner, dom::QualName::html("slot"));
        let i = cx.create_element(owner, dom::QualName::html("i"));
        cx.append_child(root, slot).unwrap();
        cx.append_child(root, i).unwrap();
        cx.recalc_slot_assignments();
        (Rc::new(cx.root(slot)), Rc::new(cx.root(i)))
    });
    for (event_type, callback) in [("mouseenter", 60), ("mouseleave", 61)] {
        let (result, _) = call_on(
            &mut dom,
            This::Node(slot.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[Arg::Str(event_type), Arg::Callback(callback)],
        );
        result.unwrap();
    }
    let at_slot = |dom: &TestDom| -> Vec<String> {
        dom.1
            .log
            .borrow()
            .iter()
            .filter(|call| call.callback >= 60)
            .map(|call| call.event_type.clone())
            .collect()
    };
    let (b_id, i_id) = (id(&dom, b), id(&dom, &i));
    let mut handler = EventHandler::default();
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 10.0, 10.0, 0),
    );
    assert_eq!(at_slot(&dom), ["mouseenter"]);
    assert_eq!(
        events(&dom),
        [
            "mouseover P",
            "mouseenter #document",
            "mouseenter HTML",
            "mouseenter BODY",
            "mouseenter SECTION",
            "mouseenter P",
            "mousemove P"
        ]
    );
    // To the shadow tree's `<i>`: out of the slot and the paragraph, not
    // out of the host.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(i_id),
        input(MouseAction::Move, 12.0, 10.0, 0),
    );
    // (`events` took the log: the slot's since then.)
    assert_eq!(at_slot(&dom), ["mouseleave"]);
    // (The log's related target is the event's own, not retargeted.)
    assert_eq!(
        events(&dom),
        [
            "mouseout P<I",
            "mouseleave P<I",
            "mouseover SECTION<P",
            "mousemove SECTION"
        ]
    );
    // `:hover` the flat tree's: the host's with the `<i>`'s.
    dom.mutate(|cx| {
        assert!(cx.is_hovered(i.get(cx.gc)) && cx.is_hovered(a.get(cx.gc)));
        assert!(!cx.is_hovered(slot.get(cx.gc)));
    });
}

/// The user's click on a disabled form control, or in one, isn't
/// dispatched; the press and the release are.
#[test]
fn a_disabled_control_isnt_clicked() {
    let (mut dom, nodes, _) = page(false, &["button"]);
    let [document, _, _, button] = nodes.as_slice() else {
        unreachable!()
    };
    let span = append(&mut dom, button, "span");
    for event_type in ["mousedown", "mouseup", "click"] {
        let (result, _) = call_on(
            &mut dom,
            This::Node(document.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[Arg::Str(event_type), Arg::Callback(1), Arg::Bool(true)],
        );
        result.unwrap();
    }
    let span_id = id(&dom, &span);
    let mut handler = EventHandler::default();
    let mut click = |dom: &mut TestDom| {
        for action in [
            MouseAction::Down {
                button: MouseButton::Primary,
                click_count: 1,
            },
            MouseAction::Up {
                button: MouseButton::Primary,
                click_count: 1,
            },
        ] {
            let buttons = if matches!(action, MouseAction::Down { .. }) {
                1
            } else {
                0
            };
            mouse(
                dom,
                &mut handler,
                document,
                Some(span_id),
                input(action, 1.0, 1.0, buttons),
            );
        }
        dom.1
            .log
            .borrow_mut()
            .drain(..)
            .map(|call| call.event_type)
            .collect::<Vec<_>>()
            .join(",")
    };
    assert_eq!(click(&mut dom), "mousedown,mouseup,click");
    dom.mutate(|cx| cx.set_attribute(button.get(cx.gc), "disabled", ""));
    assert_eq!(click(&mut dom), "mousedown,mouseup");
}

/// A page whose body has an `<iframe>` whose child frame's document
/// (`<html><body><p>`) is at (100, 50) in the viewport, every mouse event
/// listened to at both documents: the document, its iframe, the child's
/// document and its paragraph.
fn frame_page() -> (TestDom, [Rc<NodeRoot>; 4]) {
    let (mut dom, nodes) = mouse_page();
    let document = nodes[0].clone();
    let iframe = append(&mut dom, &nodes[2], "iframe");
    let (child, p) = dom.mutate(|cx| {
        let child = cx.create_document(true);
        let html = cx.create_element(child, dom::QualName::html("html"));
        cx.append_child(child, html).unwrap();
        let body = cx.create_element(child, dom::QualName::html("body"));
        cx.append_child(html, body).unwrap();
        let p = cx.create_element(child, dom::QualName::html("p"));
        cx.append_child(body, p).unwrap();
        set_content_document(cx, iframe.get(cx.gc), child);
        (Rc::new(cx.root(child)), Rc::new(cx.root(p)))
    });
    for (index, &event_type) in TYPES.iter().enumerate() {
        let (result, _) = call_on(
            &mut dom,
            This::Node(child.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[
                Arg::Str(event_type),
                Arg::Callback(index as u64 + 1),
                Arg::Bool(true),
            ],
        );
        result.unwrap();
    }
    let child_id = id(&dom, &child);
    fake(&dom, |fake| {
        fake.frames.insert(child_id, PointF::new(100.0, 50.0));
    });
    (dom, [document, iframe, child, p])
}

/// The client coordinates of the events logged since the last call, with
/// their types and targets.
fn events_at(dom: &TestDom) -> Vec<String> {
    dom.1
        .log
        .borrow_mut()
        .drain(..)
        .filter(|call| call.callback <= TYPES.len() as u64)
        .map(|call| {
            let mouse = call.mouse.unwrap_or_default();
            format!(
                "{} {} {},{}",
                call.event_type, call.event_target, mouse.client_x, mouse.client_y
            )
        })
        .collect()
}

/// Over a child frame, the input goes on to it: its events at its
/// element, at the point in its viewport; the iframe is what the parent
/// has it over (its boundary events, `:hover`, `:active` while a button is
/// down) with no mouse event of its own; a button down in the child frame
/// captures it until none is (the moves and the release outside go there);
/// leaving the child frame, it is over nothing there.
#[test]
fn the_mouse_goes_on_into_a_child_frame() {
    let (mut dom, [document, iframe, child, p]) = frame_page();
    let mut handler = EventHandler::default();
    let (p_id, body_id) = (id(&dom, &p), id(&dom, &(nodes_body(&dom, &document))));
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(p_id),
        input(MouseAction::Move, 110.0, 60.0, 0),
    );
    let log = events_at(&dom);
    assert!(
        log.contains(&"mouseover IFRAME 110,60".to_owned()),
        "{log:?}"
    );
    assert!(log.contains(&"mouseover P 10,10".to_owned()), "{log:?}");
    assert!(log.contains(&"mousemove P 10,10".to_owned()), "{log:?}");
    assert!(
        !log.iter()
            .any(|entry| entry.starts_with("mousemove IFRAME")),
        "{log:?}"
    );
    let hovered = |dom: &mut TestDom| {
        dom.mutate(|cx| {
            let (document, child) = (document.get(cx.gc), child.get(cx.gc));
            (
                cx.hover_element(document)
                    .map(|node| cx.node_name(node).to_string()),
                cx.hover_element(child)
                    .map(|node| cx.node_name(node).to_string()),
                cx.active_element(document)
                    .map(|node| cx.node_name(node).to_string()),
            )
        })
    };
    assert_eq!(
        hovered(&mut dom),
        (Some("IFRAME".into()), Some("P".into()), None)
    );
    // Down in it, moved out and released: the child frame has them.
    let down = MouseAction::Down {
        button: MouseButton::Primary,
        click_count: 1,
    };
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(p_id),
        input(down, 110.0, 60.0, 1),
    );
    assert_eq!(events_at(&dom), ["mousedown P 10,10"]);
    assert_eq!(hovered(&mut dom).2.as_deref(), Some("IFRAME"));
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(body_id),
        input(MouseAction::Move, 20.0, 20.0, 1),
    );
    let log = events_at(&dom);
    assert!(
        log.contains(&"mousemove HTML -80,-30".to_owned()),
        "captured: {log:?}"
    );
    assert!(
        !log.iter().any(|entry| entry.contains(" BODY 20")),
        "captured: {log:?}"
    );
    let up = MouseAction::Up {
        button: MouseButton::Primary,
        click_count: 1,
    };
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(body_id),
        input(up, 20.0, 20.0, 0),
    );
    assert_eq!(hovered(&mut dom).2, None);
    events_at(&dom);
    // No button down: the parent's body; the child frame has it over
    // nothing.
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(body_id),
        input(MouseAction::Move, 21.0, 20.0, 0),
    );
    assert_eq!(
        events_at(&dom),
        [
            "mouseout HTML -79,-30",
            "mouseleave HTML -79,-30",
            "mouseleave #document -79,-30",
            "mouseout IFRAME 21,20",
            "mouseleave IFRAME 21,20",
            "mouseover BODY 21,20",
            "mousemove BODY 21,20"
        ],
        "the child frame's first"
    );
    assert_eq!(hovered(&mut dom).0.as_deref(), Some("BODY"));
    assert_eq!(hovered(&mut dom).1, None);
    let _ = iframe;
}

/// The page's `<body>`.
fn nodes_body(dom: &TestDom, document: &Rc<NodeRoot>) -> Rc<NodeRoot> {
    Rc::new(dom.0.borrow_mut().read(|cx| {
        let html = cx.first_child(document.get(cx.gc)).unwrap();
        cx.root(cx.last_child(html).unwrap())
    }))
}

/// On the iframe's own border (the hit test finds the iframe), the input
/// stays the parent's: its events at the iframe, none in the child frame.
/// A wheel over the child frame's element: its `wheel` there, at the point
/// in its viewport. The child frame's state goes with its iframe.
#[test]
fn the_iframe_itself_and_wheels_in_a_child_frame() {
    let (mut dom, [document, iframe, child, p]) = frame_page();
    let mut handler = EventHandler::default();
    let (iframe_id, p_id) = (id(&dom, &iframe), id(&dom, &p));
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(iframe_id),
        input(MouseAction::Move, 99.0, 49.0, 0),
    );
    assert_eq!(
        events_at(&dom),
        [
            "mouseover IFRAME 99,49",
            "mouseenter #document 99,49",
            "mouseenter HTML 99,49",
            "mouseenter BODY 99,49",
            "mouseenter IFRAME 99,49",
            "mousemove IFRAME 99,49"
        ]
    );
    let (result, _) = call_on(
        &mut dom,
        This::Node(child.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("wheel"), Arg::Callback(60), Arg::Bool(true)],
    );
    result.unwrap();
    fake(&dom, |fake| fake.at = Some(p_id));
    let wheel = dom_api::WheelInput {
        point: PointF::new(130.0, 70.0),
        delta: PointF::new(0.0, 10.0),
        buttons: 0,
        modifiers: 0,
        cancelable: false,
    };
    with_host(&dom, |host| handler.handle_wheel(host, &document, &wheel));
    let wheels: Vec<String> = dom
        .1
        .log
        .borrow_mut()
        .drain(..)
        .filter(|call| call.callback == 60)
        .map(|call| {
            let mouse = call.mouse.unwrap_or_default();
            format!(
                "{} {},{}",
                call.event_target, mouse.client_x, mouse.client_y
            )
        })
        .collect();
    assert_eq!(wheels, ["P 30,20"]);
    // Into the child frame, then its iframe removed: its state let go of.
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(p_id),
        input(MouseAction::Move, 110.0, 60.0, 0),
    );
    events_at(&dom);
    dom.mutate(|cx| cx.remove(iframe.get(cx.gc)));
    let body = nodes_body(&dom, &document);
    let body_id = id(&dom, &body);
    mouse(
        &mut dom,
        &mut handler,
        &document,
        Some(body_id),
        input(MouseAction::Move, 10.0, 10.0, 0),
    );
    let log = events_at(&dom);
    assert!(
        !log.iter().any(|entry| entry.contains(" P ")),
        "the child frame is gone: {log:?}"
    );
}

/// `elementFromPoint` over a child frame finds the iframe (its hit test
/// doesn't go into child frames), the child frame's own at its point its
/// element; one of the parent's there, the child's root.
#[test]
fn element_from_point_stays_in_its_document() {
    let (mut dom, [document, iframe, child, p]) = frame_page();
    let p_id = id(&dom, &p);
    let body = nodes_body(&dom, &document);
    let body_id = id(&dom, &body);
    let found = |dom: &mut TestDom, at: &Rc<NodeRoot>, hit: NodeId| {
        fake(dom, |fake| fake.at = Some(hit));
        let (result, _) = call_on(
            dom,
            This::Node(at.clone()),
            "Document",
            "elementFromPoint",
            dom_api::MemberKind::Method,
            &[Arg::Number(10.0), Arg::Number(10.0)],
        );
        match result.unwrap() {
            crate::Ret::Node(node) => dom.mutate(|cx| cx.node_name(node.get(cx.gc)).to_string()),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(found(&mut dom, &document, p_id), "IFRAME");
    assert_eq!(found(&mut dom, &child, p_id), "P");
    assert_eq!(found(&mut dom, &child, body_id), "HTML");
    let _ = iframe;
}

/// The cursor is what the pointer is over asks for, as the hit test found
/// it before the events (`auto` resolved): the hand over a link or in one,
/// the I-beam over text that can be selected, the arrow beside it, over
/// text `user-select: none` makes unselectable, or over nothing; any
/// other keyword as it is.
#[test]
fn the_cursor_is_what_the_pointer_is_over() {
    use dom_api::CursorKeyword;
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, a, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let link = append(&mut dom, a, "a");
    let in_link = append(&mut dom, &link, "span");
    let (b_id, c_id, link_id, in_link_id) = (
        id(&dom, b),
        id(&dom, c),
        id(&dom, &link),
        id(&dom, &in_link),
    );
    let mut handler = EventHandler::default();
    let mut cursor = |dom: &mut TestDom, at: Option<NodeId>, text: bool| {
        fake(dom, |fake| {
            fake.at = at;
            fake.over_text = text;
        });
        let point = input(MouseAction::Move, 5.0, 5.0, 0);
        with_host(dom, |host| handler.handle_mouse(host, document, &point))
    };
    assert_eq!(cursor(&mut dom, Some(c_id), false), CursorKeyword::Default);
    assert_eq!(cursor(&mut dom, Some(c_id), true), CursorKeyword::Text);
    fake(&dom, |fake| fake.unselectable.push(c_id));
    assert_eq!(cursor(&mut dom, Some(c_id), true), CursorKeyword::Default);
    // Not a link without an `href`.
    assert_eq!(
        cursor(&mut dom, Some(in_link_id), true),
        CursorKeyword::Text
    );
    dom.mutate(|cx| cx.set_attribute(link.get(cx.gc), "href", "/next"));
    assert_eq!(
        cursor(&mut dom, Some(link_id), false),
        CursorKeyword::Pointer
    );
    assert_eq!(
        cursor(&mut dom, Some(in_link_id), true),
        CursorKeyword::Pointer
    );
    fake(&dom, |fake| {
        fake.cursors.insert(b_id, CursorKeyword::Crosshair);
        fake.cursors.insert(in_link_id, CursorKeyword::Move);
    });
    assert_eq!(cursor(&mut dom, Some(b_id), true), CursorKeyword::Crosshair);
    assert_eq!(
        cursor(&mut dom, Some(in_link_id), true),
        CursorKeyword::Move
    );
    // Nothing hit: the root, styled `auto`.
    assert_eq!(cursor(&mut dom, None, false), CursorKeyword::Default);
    // Out of the viewport, no button down: over nothing.
    fake(&dom, |fake| fake.at = Some(link_id));
    let out = input(MouseAction::Move, 900.0, 5.0, 0);
    assert_eq!(
        with_host(&dom, |host| handler.handle_mouse(host, document, &out)),
        CursorKeyword::Default
    );
}

/// What is under a pointer that stays is found again where it last was,
/// as after a layout: the boundary events (with the keys held now) and
/// `:hover`, no `mousemove`, and its cursor; nothing before the pointer
/// was over the page.
#[test]
fn what_is_under_a_still_pointer_is_found_again() {
    use dom_api::CursorKeyword;
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, _, b, c] = nodes.as_slice() else {
        unreachable!()
    };
    let (b_id, c_id) = (id(&dom, b), id(&dom, c));
    let mut handler = EventHandler::default();
    assert_eq!(
        with_host(&dom, |host| handler.recompute_under_mouse(host, document)),
        None
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 3.0, 4.0, 0),
    );
    events(&dom);
    // The move had Shift; Ctrl alone is held now (a key says so).
    with_host(&dom, |host| {
        handler.handle_key(
            host,
            document,
            &key(true, "Control", "", dom::modifiers::CTRL),
        )
    });
    fake(&dom, |fake| {
        fake.at = Some(c_id);
        fake.cursors.insert(c_id, CursorKeyword::Wait);
    });
    assert_eq!(
        with_host(&dom, |host| handler.recompute_under_mouse(host, document)),
        Some(CursorKeyword::Wait)
    );
    let modifiers: Vec<u16> = dom
        .1
        .log
        .borrow()
        .iter()
        .filter_map(|call| call.mouse.as_ref().map(|mouse| mouse.modifiers))
        .collect();
    assert_eq!(modifiers.len(), 5);
    assert!(
        modifiers
            .iter()
            .all(|&modifiers| modifiers == dom::modifiers::CTRL),
        "{modifiers:?}"
    );
    assert_eq!(
        events(&dom),
        [
            "mouseout P<DIV",
            "mouseleave P<DIV",
            "mouseleave SECTION<DIV",
            "mouseover DIV<P",
            "mouseenter DIV<P"
        ]
    );
    let hovered = dom.read(|cx| {
        cx.hover_element(document.get(cx.gc))
            .is_some_and(|hover| elise::Gc::ptr_eq(hover, c.get(cx.gc)))
    });
    assert!(hovered, ":hover follows");
    // Nothing changed under it: no events.
    with_host(&dom, |host| handler.recompute_under_mouse(host, document));
    assert!(events(&dom).is_empty());
}

#[test]
fn mouse_leave_clears_hover_and_local_capture_drags_outside_viewport() {
    let (mut dom, nodes) = mouse_page();
    let [document, _, _, _, b, _] = nodes.as_slice() else {
        unreachable!()
    };
    let b_id = id(&dom, b);
    let mut handler = EventHandler::default();

    // Hover `b`, then leave the local root's viewport.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(MouseAction::Move, 3.0, 4.0, 0),
    );
    events(&dom);
    with_host(&dom, |host| handler.mouse_leave(host, document));
    assert_eq!(
        events(&dom),
        [
            "mouseout P",
            "mouseleave P",
            "mouseleave SECTION",
            "mouseleave BODY",
            "mouseleave HTML",
            "mouseleave #document",
        ]
    );
    let hovered = dom.read(|cx| cx.hover_element(document.get(cx.gc)).is_some());
    assert!(!hovered, ":hover cleared by mouse_leave");
    assert_eq!(
        with_host(&dom, |host| handler.recompute_under_mouse(host, document)),
        None,
        "mouse_leave clears last_mouse so recompute_under_mouse does not resurrect :hover"
    );

    // Press inside `b`, then drag and release outside the viewport (`at = None`):
    // local_capture must route mousemove and mouseup to the document root (`HTML`).
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(b_id),
        input(
            MouseAction::Down {
                button: MouseButton::Primary,
                click_count: 1,
            },
            3.0,
            4.0,
            1,
        ),
    );
    events(&dom);
    mouse(
        &mut dom,
        &mut handler,
        document,
        None,
        input(MouseAction::Move, -10.0, -10.0, 1),
    );
    assert!(
        events(&dom).iter().any(|ev| ev == "mousemove HTML"),
        "out-of-viewport drag mousemove falls back to documentElement"
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        None,
        input(
            MouseAction::Up {
                button: MouseButton::Primary,
                click_count: 1,
            },
            -10.0,
            -10.0,
            0,
        ),
    );
    assert!(
        events(&dom).iter().any(|ev| ev == "mouseup HTML"),
        "out-of-viewport drag mouseup falls back to documentElement"
    );
}

/// A scrolling key nobody took scrolls from the focused element out (its
/// ancestors and its document: the layout's chain), else from what the
/// mouse last went down on, else from the document; not one canceled,
/// with Ctrl, Alt or Meta, nor a Space a button takes (its release clicks
/// it), nor one typed into a text control, nor one whose `keypress` was
/// canceled.
#[test]
fn a_key_scrolls_from_the_focused_element() {
    let (mut dom, nodes, log) = page(false, &["div", "button", "input"]);
    let [document, html, body, div, button, field] = nodes.as_slice() else {
        unreachable!()
    };
    let ids: Vec<String> = [div, body, html, document]
        .iter()
        .map(|node| id(&dom, node).get().to_string())
        .collect();
    let from_div = ids.join(",");
    let from_document = ids[3].clone();
    let mut handler = EventHandler::default();
    let mut press = |dom: &mut TestDom, input: KeyInput| {
        with_host(dom, |host| handler.handle_key(host, document, &input));
        log.borrow_mut()
            .drain(..)
            .filter(|entry| entry.starts_with("key "))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        press(&mut dom, key(true, "ArrowDown", "", 0)),
        [format!("key ArrowDown false {from_document}")]
    );
    assert!(
        press(&mut dom, key(false, "ArrowDown", "", 0)).is_empty(),
        "the release"
    );
    dom.mutate(|cx| {
        cx.set_focused_element(document.get(cx.gc), Some(div.get(cx.gc)), false);
    });
    assert_eq!(
        press(&mut dom, key(true, "End", "", dom::modifiers::SHIFT)),
        [format!("key End true {from_div}")]
    );
    assert_eq!(
        press(&mut dom, key(true, " ", " ", 0)),
        [format!("key   false {from_div}")]
    );
    for modifier in [
        dom::modifiers::CTRL,
        dom::modifiers::ALT,
        dom::modifiers::META,
    ] {
        assert!(press(&mut dom, key(true, "End", "", modifier)).is_empty());
    }
    // A button's Space is the button's.
    dom.mutate(|cx| {
        cx.set_focused_element(document.get(cx.gc), Some(button.get(cx.gc)), false);
    });
    assert!(press(&mut dom, key(true, " ", " ", 0)).is_empty());
    assert_eq!(
        press(&mut dom, key(true, "PageDown", "", 0)).len(),
        1,
        "another key"
    );
    // A text field's Space types: its `keypress` is the field's.
    dom.mutate(|cx| {
        cx.set_focused_element(document.get(cx.gc), Some(field.get(cx.gc)), false);
    });
    assert!(press(&mut dom, key(true, " ", " ", 0)).is_empty());
    let typed = dom.read(|cx| cx.input_value(field.get(cx.gc)).to_string());
    assert_eq!(typed, " ", "typed");
    // A `keypress` canceled.
    dom.mutate(|cx| {
        cx.set_focused_element(document.get(cx.gc), Some(div.get(cx.gc)), false);
    });
    let (result, _) = call_on(
        &mut dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("keypress"), Arg::Callback(91), Arg::Bool(false)],
    );
    result.unwrap();
    dom.1.actions.borrow_mut().insert(91, Action::Cancel);
    assert!(press(&mut dom, key(true, " ", " ", 0)).is_empty());
    assert_eq!(
        press(&mut dom, key(true, "PageDown", "", 0)).len(),
        1,
        "no keypress"
    );
    // Canceled.
    let (result, _) = call_on(
        &mut dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[Arg::Str("keydown"), Arg::Callback(90), Arg::Bool(false)],
    );
    result.unwrap();
    dom.1.actions.borrow_mut().insert(90, Action::Cancel);
    assert!(press(&mut dom, key(true, "PageDown", "", 0)).is_empty());
}

/// With no focused element, a key scrolls from what the mouse last went
/// down on in the focused frame, after its release too.
#[test]
fn a_key_scrolls_from_where_the_mouse_went_down() {
    let (mut dom, nodes, log) = page(false, &["div"]);
    let [document, html, body, div] = nodes.as_slice() else {
        unreachable!()
    };
    let chain: Vec<String> = [div, body, html, document]
        .iter()
        .map(|node| id(&dom, node).get().to_string())
        .collect();
    let mut handler = EventHandler::default();
    let div_id = id(&dom, div);
    let button = MouseButton::Primary;
    for action in [
        MouseAction::Down {
            button,
            click_count: 1,
        },
        MouseAction::Up {
            button,
            click_count: 1,
        },
    ] {
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(div_id),
            input(action, 5.0, 5.0, 0),
        );
    }
    log.borrow_mut().clear();
    // The press focused nothing (a div isn't focusable).
    with_host(&dom, |host| {
        handler.handle_key(host, document, &key(true, "ArrowDown", "", 0))
    });
    assert_eq!(
        log.borrow()
            .iter()
            .filter(|e| e.starts_with("key "))
            .collect::<Vec<_>>(),
        [&format!("key ArrowDown false {}", chain.join(","))]
    );
}

/// `document` is `iframe`'s content document now: its frame's (made if
/// it has none).
fn set_content_document<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    iframe: dom::NodeRef<'gc>,
    document: dom::NodeRef<'gc>,
) {
    let frame = cx
        .content_frame(iframe)
        .unwrap_or_else(|| cx.create_child_frame(iframe));
    cx.set_frame_document(frame, document);
}

const POINTER_TYPES: [&str; 7] = [
    "pointerover",
    "pointerout",
    "pointerenter",
    "pointerleave",
    "pointermove",
    "pointerdown",
    "pointerup",
];

const POINTER_CALLBACK_BASE: u64 = 101;

fn pointer_callback(name: &str) -> u64 {
    let index = POINTER_TYPES
        .iter()
        .position(|&event_type| event_type == name)
        .unwrap();
    POINTER_CALLBACK_BASE + index as u64
}

fn attach_pointer_listeners(dom: &mut TestDom, document: &Rc<NodeRoot>, base: u64) {
    for (index, &event_type) in POINTER_TYPES.iter().enumerate() {
        let (result, _) = call_on(
            dom,
            This::Node(document.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[
                Arg::Str(event_type),
                Arg::Callback(base + index as u64),
                Arg::Bool(true),
            ],
        );
        result.unwrap();
    }
}

fn pointer_and_mouse_page() -> (TestDom, Vec<Rc<NodeRoot>>) {
    let (mut dom, nodes) = mouse_page();
    attach_pointer_listeners(&mut dom, &nodes[0], POINTER_CALLBACK_BASE);
    (dom, nodes)
}

fn format_call(call: &crate::Call) -> String {
    let mut entry = format!("{} {}", call.event_type, call.event_target);
    if !call.related.is_empty() {
        entry.push('<');
        entry.push_str(&call.related);
    }
    entry
}

fn drain_all_calls(dom: &TestDom) -> Vec<crate::Call> {
    dom.1
        .log
        .borrow_mut()
        .drain(..)
        .filter(|call| {
            call.callback <= TYPES.len() as u64
                || (POINTER_CALLBACK_BASE..POINTER_CALLBACK_BASE + POINTER_TYPES.len() as u64)
                    .contains(&call.callback)
        })
        .collect()
}

fn all_events(dom: &TestDom) -> Vec<String> {
    drain_all_calls(dom).iter().map(format_call).collect()
}

#[test]
fn pointer_events_follow_grouped_boundary_order_and_flags() {
    let (mut dom, nodes) = pointer_and_mouse_page();
    let [document, _, _, _, p, div] = nodes.as_slice() else {
        unreachable!()
    };
    let (p_id, div_id) = (id(&dom, p), id(&dom, div));
    let mut handler = EventHandler::default();

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(p_id),
        input(MouseAction::Move, 10.0, 20.0, 0),
    );
    let calls = drain_all_calls(&dom);
    assert_eq!(
        calls.iter().map(format_call).collect::<Vec<_>>(),
        [
            "pointerover P",
            "pointerenter #document",
            "pointerenter HTML",
            "pointerenter BODY",
            "pointerenter SECTION",
            "pointerenter P",
            "mouseover P",
            "mouseenter #document",
            "mouseenter HTML",
            "mouseenter BODY",
            "mouseenter SECTION",
            "mouseenter P",
            "pointermove P",
            "mousemove P",
        ]
    );
    let expected_pointer = Some(dom::PointerEventInfo::mouse(0));
    assert_eq!(
        expected_pointer.as_ref().map(|info| (
            info.pointer_id,
            info.pointer_type.to_str().into_owned(),
            info.is_primary,
            info.pressure,
            info.width,
            info.height,
        )),
        Some((1, "mouse".to_owned(), true, 0.0, 1.0, 1.0))
    );
    for call in &calls {
        if call.event_type.starts_with("pointer") {
            let enter = call.event_type == "pointerenter";
            assert_eq!(call.interface, "PointerEvent");
            assert!(call.trusted);
            assert_eq!(call.bubbles, !enter);
            assert_eq!(call.cancelable, !enter);
            assert_eq!(call.composed, !enter);
            assert_eq!(call.mouse.unwrap().button, -1);
            assert_eq!(call.mouse.unwrap().detail, 0);
            assert_eq!(call.pointer, expected_pointer);
        } else {
            assert_eq!(call.interface, "MouseEvent");
            assert_eq!(call.mouse.unwrap().button, 0);
        }
    }

    // Moving within the same element forwards movement delta to `pointermove`.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(p_id),
        input(MouseAction::Move, 13.0, 25.0, 0),
    );
    let calls = drain_all_calls(&dom);
    assert_eq!(
        calls.iter().map(format_call).collect::<Vec<_>>(),
        ["pointermove P", "mousemove P"]
    );
    assert_eq!(calls[0].mouse.unwrap().movement_x, 3.0);
    assert_eq!(calls[0].mouse.unwrap().movement_y, 5.0);
    assert_eq!(calls[0].mouse.unwrap().button, -1);

    // Crossing from `p` (inside `section`) to sibling `div` dispatches all
    // pointer boundary events before the mouse boundary group.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(MouseAction::Move, 30.0, 25.0, 0),
    );
    let calls = drain_all_calls(&dom);
    assert_eq!(
        calls.iter().map(format_call).collect::<Vec<_>>(),
        [
            "pointerout P<DIV",
            "pointerleave P<DIV",
            "pointerleave SECTION<DIV",
            "pointerover DIV<P",
            "pointerenter DIV<P",
            "mouseout P<DIV",
            "mouseleave P<DIV",
            "mouseleave SECTION<DIV",
            "mouseover DIV<P",
            "mouseenter DIV<P",
            "pointermove DIV",
            "mousemove DIV",
        ]
    );
    assert!((calls[0].bubbles, calls[0].cancelable, calls[0].composed) == (true, true, true));
    assert!((calls[1].bubbles, calls[1].cancelable, calls[1].composed) == (false, false, false));

    // `recompute_under_mouse` updates both boundary groups without move events.
    fake(&dom, |fake| fake.at = Some(p_id));
    with_host(&dom, |host| handler.recompute_under_mouse(host, document));
    assert_eq!(
        all_events(&dom),
        [
            "pointerout DIV<P",
            "pointerleave DIV<P",
            "pointerover P<DIV",
            "pointerenter SECTION<DIV",
            "pointerenter P<DIV",
            "mouseout DIV<P",
            "mouseleave DIV<P",
            "mouseover P<DIV",
            "mouseenter SECTION<DIV",
            "mouseenter P<DIV",
        ]
    );

    // Leaving the viewport clears both chains in grouped order.
    with_host(&dom, |host| handler.mouse_leave(host, document));
    assert_eq!(
        all_events(&dom),
        [
            "pointerout P",
            "pointerleave P",
            "pointerleave SECTION",
            "pointerleave BODY",
            "pointerleave HTML",
            "pointerleave #document",
            "mouseout P",
            "mouseleave P",
            "mouseleave SECTION",
            "mouseleave BODY",
            "mouseleave HTML",
            "mouseleave #document",
        ]
    );

    // Detaching the target inside `pointerover` routes subsequent mouse
    // boundary events and move events to its nearest connected ancestor.
    let (result, _) = call_on(
        &mut dom,
        This::Node(p.clone()),
        "EventTarget",
        "addEventListener",
        dom_api::MemberKind::Method,
        &[
            Arg::Str("pointerover"),
            Arg::Callback(200),
            Arg::Bool(false),
        ],
    );
    result.unwrap();
    dom.1.actions.borrow_mut().insert(200, Action::Detach);
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(p_id),
        input(MouseAction::Move, 10.0, 20.0, 0),
    );
    let log = all_events(&dom);
    assert!(log.iter().any(|entry| entry == "mouseover SECTION"));
    assert!(log.iter().any(|entry| entry == "pointermove SECTION"));
    assert!(log.iter().any(|entry| entry == "mousemove SECTION"));
    assert!(!log.iter().any(|entry| entry == "mouseover P"));
}

#[test]
fn pointer_click_chorded_buttons_and_interfaces() {
    let (mut dom, nodes) = pointer_and_mouse_page();
    let [document, _, _, _, _, div] = nodes.as_slice() else {
        unreachable!()
    };
    let div_id = id(&dom, div);
    let mut handler = EventHandler::default();

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(MouseAction::Move, 5.0, 5.0, 0),
    );
    drain_all_calls(&dom);

    let down = |button, click_count| MouseAction::Down {
        button,
        click_count,
    };
    let up = |button, click_count| MouseAction::Up {
        button,
        click_count,
    };

    for count in [1, 2] {
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(div_id),
            input(down(MouseButton::Primary, count), 5.0, 5.0, 1),
        );
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(div_id),
            input(up(MouseButton::Primary, count), 5.0, 5.0, 0),
        );
    }
    let calls = drain_all_calls(&dom);
    assert_eq!(
        calls.iter().map(format_call).collect::<Vec<_>>(),
        [
            "pointerdown DIV",
            "mousedown DIV",
            "pointerup DIV",
            "mouseup DIV",
            "click DIV",
            "pointerdown DIV",
            "mousedown DIV",
            "pointerup DIV",
            "mouseup DIV",
            "click DIV",
            "dblclick DIV",
        ]
    );
    assert_eq!(calls[0].interface, "PointerEvent");
    assert_eq!(calls[0].mouse.unwrap().button, 0);
    assert_eq!(calls[0].mouse.unwrap().detail, 0);
    assert_eq!(calls[0].pointer.as_ref().unwrap().pressure, 0.5);
    assert_eq!(calls[1].interface, "MouseEvent");
    assert_eq!(calls[1].mouse.unwrap().detail, 1);
    assert_eq!(calls[2].interface, "PointerEvent");
    assert_eq!(calls[2].mouse.unwrap().detail, 0);
    assert_eq!(calls[2].pointer.as_ref().unwrap().pressure, 0.0);
    assert_eq!(calls[3].interface, "MouseEvent");
    assert_eq!(calls[4].interface, "PointerEvent");
    assert_eq!(calls[4].mouse.unwrap().detail, 1);
    assert_eq!(calls[4].pointer, Some(dom::PointerEventInfo::mouse(0)));
    assert_eq!(calls[10].interface, "MouseEvent");
    assert_eq!(calls[10].mouse.unwrap().detail, 2);

    // Chorded secondary press and release emit `pointermove` (with the changed
    // button and `detail = 0`) rather than duplicate `pointerdown` / `pointerup`.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Primary, 1), 5.0, 5.0, 1),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Secondary, 1), 5.0, 5.0, 3),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(up(MouseButton::Secondary, 1), 5.0, 5.0, 1),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(up(MouseButton::Primary, 1), 5.0, 5.0, 0),
    );
    let calls = drain_all_calls(&dom);
    let summary: Vec<(&str, &str, i16, u16, i32)> = calls
        .iter()
        .map(|call| {
            let m = call.mouse.unwrap();
            (
                call.event_type.as_str(),
                call.interface,
                m.button,
                m.buttons,
                m.detail,
            )
        })
        .collect();
    let expected = if cfg!(windows) {
        vec![
            ("pointerdown", "PointerEvent", 0, 1, 0),
            ("mousedown", "MouseEvent", 0, 1, 1),
            ("pointermove", "PointerEvent", 2, 3, 0),
            ("mousedown", "MouseEvent", 2, 3, 1),
            ("pointermove", "PointerEvent", 2, 1, 0),
            ("mouseup", "MouseEvent", 2, 1, 1),
            ("auxclick", "PointerEvent", 2, 1, 1),
            ("contextmenu", "PointerEvent", 2, 1, 0),
            ("pointerup", "PointerEvent", 0, 0, 0),
            ("mouseup", "MouseEvent", 0, 0, 1),
            ("click", "PointerEvent", 0, 0, 1),
        ]
    } else {
        vec![
            ("pointerdown", "PointerEvent", 0, 1, 0),
            ("mousedown", "MouseEvent", 0, 1, 1),
            ("pointermove", "PointerEvent", 2, 3, 0),
            ("mousedown", "MouseEvent", 2, 3, 1),
            ("contextmenu", "PointerEvent", 2, 3, 0),
            ("pointermove", "PointerEvent", 2, 1, 0),
            ("mouseup", "MouseEvent", 2, 1, 1),
            ("auxclick", "PointerEvent", 2, 1, 1),
            ("pointerup", "PointerEvent", 0, 0, 0),
            ("mouseup", "MouseEvent", 0, 0, 1),
            ("click", "PointerEvent", 0, 0, 1),
        ]
    };
    assert_eq!(summary, expected);
    assert_eq!(calls[2].pointer.as_ref().unwrap().pressure, 0.5);
    let release_move = calls
        .iter()
        .find(|call| call.event_type == "pointermove" && call.mouse.unwrap().buttons == 1)
        .unwrap();
    assert_eq!(release_move.pointer.as_ref().unwrap().pressure, 0.5);
}

#[test]
fn canceling_pointerdown_suppresses_compat_mouse_but_keeps_boundaries_and_click() {
    let (mut dom, nodes) = pointer_and_mouse_page();
    let [document, _, _, _, p, div] = nodes.as_slice() else {
        unreachable!()
    };
    let _window = dom.mutate(|cx| {
        cx.set_attribute(div.get(cx.gc), "tabindex", "0");
        let doc = document.get(cx.gc);
        let window = cx.create_window(doc);
        let page = cx.create_page(None, false, false);
        cx.set_frame_document(cx.create_frame(Some(page)), doc);
        cx.set_page_focused(window, true);
        elise::Persistent::new(cx.gc, window)
    });
    let (p_id, div_id) = (id(&dom, p), id(&dom, div));
    fake(&dom, |fake| {
        let rect = gfx::RectF::new(0.0, 0.0, 50.0, 50.0);
        fake.boxes.insert(
            div_id,
            gfx::ElementBox {
                border_box: rect,
                start: gfx::PointF::new(0.0, 0.0),
                block: None,
            },
        );
    });
    let mut handler = EventHandler::default();

    let down = |button| MouseAction::Down {
        button,
        click_count: 1,
    };
    let up = |button| MouseAction::Up {
        button,
        click_count: 1,
    };

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(MouseAction::Move, 5.0, 5.0, 0),
    );
    drain_all_calls(&dom);

    dom.1
        .actions
        .borrow_mut()
        .insert(pointer_callback("pointerdown"), Action::Cancel);

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Primary), 5.0, 5.0, 1),
    );
    assert_eq!(all_events(&dom), ["pointerdown DIV"]);
    assert!(dom.read(|cx| cx.focused_element(document.get(cx.gc)).is_none()));

    // Dragging off and back still fires mouse boundary events, but suppresses `mousemove`.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(p_id),
        input(MouseAction::Move, 10.0, 5.0, 1),
    );
    let drag_out = all_events(&dom);
    assert!(drag_out.contains(&"mouseout DIV<P".to_owned()));
    assert!(drag_out.contains(&"mouseover P<DIV".to_owned()));
    assert!(drag_out.contains(&"pointermove P".to_owned()));
    assert!(!drag_out.contains(&"mousemove P".to_owned()));

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(MouseAction::Move, 5.0, 5.0, 1),
    );
    drain_all_calls(&dom);

    // Chorded button press/release stays suppressed until the last button lifts.
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Secondary), 5.0, 5.0, 3),
    );
    let chord_down = all_events(&dom);
    assert!(chord_down.contains(&"pointermove DIV".to_owned()));
    assert!(!chord_down.contains(&"mousedown DIV".to_owned()));

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(up(MouseButton::Secondary), 5.0, 5.0, 1),
    );
    let chord_up = all_events(&dom);
    assert!(chord_up.contains(&"pointermove DIV".to_owned()));
    assert!(chord_up.contains(&"auxclick DIV".to_owned()));
    assert!(!chord_up.contains(&"mouseup DIV".to_owned()));

    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(up(MouseButton::Primary), 5.0, 5.0, 0),
    );
    assert_eq!(all_events(&dom), ["pointerup DIV", "click DIV"]);

    // Releasing the final button clears suppression for the next gesture.
    dom.1.actions.borrow_mut().clear();
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(MouseAction::Move, 6.0, 5.0, 0),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Primary), 6.0, 5.0, 1),
    );
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(up(MouseButton::Primary), 6.0, 5.0, 0),
    );
    assert_eq!(
        all_events(&dom),
        [
            "pointermove DIV",
            "mousemove DIV",
            "pointerdown DIV",
            "mousedown DIV",
            "pointerup DIV",
            "mouseup DIV",
            "click DIV",
        ]
    );
    assert!(dom.read(|cx| {
        cx.focused_element(document.get(cx.gc))
            .is_some_and(|focused| elise::Gc::ptr_eq(focused, div.get(cx.gc)))
    }));

    // Canceling any pointer event other than `pointerdown` suppresses nothing.
    for event_type in ["pointerover", "pointerout", "pointermove", "pointerup"] {
        dom.1.actions.borrow_mut().clear();
        dom.1
            .actions
            .borrow_mut()
            .insert(pointer_callback(event_type), Action::Cancel);
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(p_id),
            input(MouseAction::Move, 10.0, 5.0, 0),
        );
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(p_id),
            input(down(MouseButton::Primary), 10.0, 5.0, 1),
        );
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(p_id),
            input(up(MouseButton::Primary), 10.0, 5.0, 0),
        );
        mouse(
            &mut dom,
            &mut handler,
            document,
            Some(div_id),
            input(MouseAction::Move, 5.0, 5.0, 0),
        );
        let log = all_events(&dom);
        assert!(log.contains(&"mousemove P".to_owned()), "{event_type}");
        assert!(log.contains(&"mousedown P".to_owned()), "{event_type}");
        assert!(log.contains(&"mouseup P".to_owned()), "{event_type}");
    }

    // `mouse_leave` mid-gesture clears `last_buttons` and `prevent_mouse_event`.
    dom.1.actions.borrow_mut().clear();
    dom.1
        .actions
        .borrow_mut()
        .insert(pointer_callback("pointerdown"), Action::Cancel);
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Primary), 5.0, 5.0, 1),
    );
    with_host(&dom, |host| handler.mouse_leave(host, document));
    drain_all_calls(&dom);
    dom.1.actions.borrow_mut().clear();
    mouse(
        &mut dom,
        &mut handler,
        document,
        Some(div_id),
        input(down(MouseButton::Primary), 5.0, 5.0, 1),
    );
    let after_leave = all_events(&dom);
    assert!(after_leave.contains(&"pointerdown DIV".to_owned()));
    assert!(after_leave.contains(&"mousedown DIV".to_owned()));
}

#[test]
fn pointer_boundary_events_cross_subframe() {
    let (mut dom, nodes, _) = page(false, &["iframe", "span"]);
    let [parent_doc, _, _, iframe, span] = nodes.as_slice() else {
        unreachable!()
    };
    let (child_doc, child_div) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = cx.create_element(doc, dom::QualName::html("html"));
        cx.append_child(doc, html).unwrap();
        let body = cx.create_element(doc, dom::QualName::html("body"));
        cx.append_child(html, body).unwrap();
        let div = cx.create_element(doc, dom::QualName::html("div"));
        cx.append_child(body, div).unwrap();
        set_content_document(cx, iframe.get(cx.gc), doc);
        (Rc::new(cx.root(doc)), Rc::new(cx.root(div)))
    });
    let child_div_id = id(&dom, &child_div);
    for (doc, mouse_base, pointer_base) in [
        (parent_doc, 1_u64, POINTER_CALLBACK_BASE),
        (&child_doc, 21_u64, 121_u64),
    ] {
        for (index, &event_type) in TYPES.iter().enumerate() {
            let (result, _) = call_on(
                &mut dom,
                This::Node(doc.clone()),
                "EventTarget",
                "addEventListener",
                dom_api::MemberKind::Method,
                &[
                    Arg::Str(event_type),
                    Arg::Callback(mouse_base + index as u64),
                    Arg::Bool(true),
                ],
            );
            result.unwrap();
        }
        attach_pointer_listeners(&mut dom, doc, pointer_base);
    }
    let mut handler = EventHandler::default();
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(child_div_id),
        input(MouseAction::Move, 5.0, 5.0, 0),
    );
    let entered: Vec<String> = dom
        .1
        .log
        .borrow_mut()
        .drain(..)
        .map(|c| format_call(&c))
        .collect();
    let p_iframe = entered
        .iter()
        .position(|e| e == "pointerover IFRAME")
        .unwrap();
    let m_iframe = entered
        .iter()
        .position(|e| e == "mouseover IFRAME")
        .unwrap();
    let p_div = entered.iter().position(|e| e == "pointerover DIV").unwrap();
    let m_div = entered.iter().position(|e| e == "mouseover DIV").unwrap();
    assert!(p_iframe < m_iframe && m_iframe < p_div && p_div < m_div);

    let span_id = id(&dom, span);
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(span_id),
        input(MouseAction::Move, 20.0, 5.0, 0),
    );
    let left: Vec<String> = dom
        .1
        .log
        .borrow_mut()
        .drain(..)
        .map(|c| format_call(&c))
        .collect();
    let p_out_div = left.iter().position(|e| e == "pointerout DIV").unwrap();
    let m_out_div = left.iter().position(|e| e == "mouseout DIV").unwrap();
    let p_over_span = left
        .iter()
        .position(|e| e == "pointerover SPAN<IFRAME")
        .unwrap();
    assert!(p_out_div < m_out_div && m_out_div < p_over_span);
}

#[test]
fn pointer_capture_subframe_recompute_and_detach_semantics() {
    let (mut dom, nodes, _) = page(false, &["iframe", "span", "div"]);
    let [parent_doc, _, _, iframe, span, div] = nodes.as_slice() else {
        unreachable!()
    };
    let (child_doc, child_div) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = cx.create_element(doc, dom::QualName::html("html"));
        cx.append_child(doc, html).unwrap();
        let body = cx.create_element(doc, dom::QualName::html("body"));
        cx.append_child(html, body).unwrap();
        let inner = cx.create_element(doc, dom::QualName::html("div"));
        cx.append_child(body, inner).unwrap();
        set_content_document(cx, iframe.get(cx.gc), doc);
        (Rc::new(cx.root(doc)), Rc::new(cx.root(inner)))
    });
    let span_id = id(&dom, span);
    let child_div_id = id(&dom, &child_div);
    let mut handler = EventHandler::default();

    for (index, &event_type) in ["gotpointercapture", "lostpointercapture", "pointermove"]
        .iter()
        .enumerate()
    {
        let (result, _) = call_on(
            &mut dom,
            This::Node(parent_doc.clone()),
            "EventTarget",
            "addEventListener",
            dom_api::MemberKind::Method,
            &[
                Arg::Str(event_type),
                Arg::Callback(301 + index as u64),
                Arg::Bool(true),
            ],
        );
        result.unwrap();
    }
    attach_pointer_listeners(&mut dom, &child_doc, 401);

    let down = MouseAction::Down {
        button: MouseButton::Primary,
        click_count: 1,
    };
    let up = MouseAction::Up {
        button: MouseButton::Primary,
        click_count: 1,
    };
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(span_id),
        input(down, 5.0, 5.0, 1),
    );
    // Element in a same-origin sibling document silently ignores capture (no
    // `NotFoundError`, because the local root knows mouse pointerId 1).
    dom.mutate(|cx| {
        assert_eq!(cx.set_pointer_capture(child_div.get(cx.gc), 1), Ok(()));
        assert!(!cx.has_pointer_capture(child_div.get(cx.gc), 1));
        assert_eq!(cx.set_pointer_capture(div.get(cx.gc), 1), Ok(()));
        assert!(cx.has_pointer_capture(div.get(cx.gc), 1));
    });
    dom.1.log.borrow_mut().clear();

    // `recompute_under_mouse` with an unchanged hit target does not flush
    // pending capture before the next pointer event.
    with_host(&dom, |host| handler.recompute_under_mouse(host, parent_doc));
    assert!(dom.1.log.borrow().is_empty());

    // Dragging over the child iframe stays routed to `parent_doc`'s capturer
    // instead of descending into `child_doc`.
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(child_div_id),
        input(MouseAction::Move, 20.0, 5.0, 1),
    );
    let log: Vec<String> = dom
        .1
        .log
        .borrow_mut()
        .drain(..)
        .map(|call| format_call(&call))
        .collect();
    assert_eq!(log, ["gotpointercapture DIV", "pointermove DIV"]);

    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(span_id),
        input(up, 5.0, 5.0, 0),
    );

    // Capturing inside the child frame silently rejects the parent document and
    // is cleared when the child frame navigates to a replacement document.
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(child_div_id),
        input(down, 20.0, 5.0, 1),
    );
    dom.mutate(|cx| {
        assert_eq!(cx.set_pointer_capture(div.get(cx.gc), 1), Ok(()));
        assert!(!cx.has_pointer_capture(div.get(cx.gc), 1));
        assert_eq!(cx.set_pointer_capture(child_div.get(cx.gc), 1), Ok(()));
        assert!(cx.has_pointer_capture(child_div.get(cx.gc), 1));
        let replacement = cx.create_document(true);
        set_content_document(cx, iframe.get(cx.gc), replacement);
        assert!(!cx.has_pointer_capture(child_div.get(cx.gc), 1));
        assert!(!cx.has_pointer_capture_in(child_doc.get(cx.gc)));
    });
    // Detaching a child frame whose document held capture also clears the root
    // document's capture state.
    let (grand_doc, grand_div) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = cx.create_element(doc, dom::QualName::html("html"));
        cx.append_child(doc, html).unwrap();
        let body = cx.create_element(doc, dom::QualName::html("body"));
        cx.append_child(html, body).unwrap();
        let inner = cx.create_element(doc, dom::QualName::html("div"));
        cx.append_child(body, inner).unwrap();
        set_content_document(cx, iframe.get(cx.gc), doc);
        (Rc::new(cx.root(doc)), Rc::new(cx.root(inner)))
    });
    let grand_div_id = id(&dom, &grand_div);
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(grand_div_id),
        input(up, 20.0, 5.0, 0),
    );
    mouse(
        &mut dom,
        &mut handler,
        parent_doc,
        Some(grand_div_id),
        input(down, 20.0, 5.0, 1),
    );
    dom.mutate(|cx| {
        assert_eq!(cx.set_pointer_capture(grand_div.get(cx.gc), 1), Ok(()));
        assert!(cx.has_pointer_capture_in(grand_doc.get(cx.gc)));
        let frame = cx.content_frame(iframe.get(cx.gc)).unwrap();
        cx.detach_frame(frame);
        assert!(!cx.has_pointer_capture_in(grand_doc.get(cx.gc)));
    });
}
