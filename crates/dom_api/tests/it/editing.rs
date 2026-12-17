//! Typing in a text control through the user's keys (`EventHandler::
//! handle_key`), the frame the tests' layout (`geometry::Fake`): text at
//! the selection with `beforeinput`, `textInput` and `input` (their
//! `inputType` and data), each that cancels it; Backspace and Delete by
//! grapheme cluster, the arrows, Home and End, Shift extending; `maxlength`;
//! read-only; Enter in a textarea and in an input; `change` as the user's
//! change is committed (Enter, the focus going), not without a change; no
//! typing with Ctrl, nor with a canceled `keydown` or `keypress`; the
//! user's selection queues `select`. WebDriver's Element Send Keys and
//! Element Clear.

use std::rc::Rc;

use dom::NodeRoot;
use dom_api::{EventHandler, KeyInput, MemberKind};
use gfx::NodeId;

use crate::geometry::{fake, id, page};
use crate::{Action, Arg, TestDom, This, call, call_on, with_host};

struct Page {
    document: Rc<NodeRoot>,
    field: Rc<NodeRoot>,
    area: Rc<NodeRoot>,
    other: Rc<NodeRoot>,
    handler: EventHandler,
    dom: TestDom,
}

const TYPES: [&str; 7] = [
    "keydown",
    "keypress",
    "beforeinput",
    "textInput",
    "input",
    "change",
    "blur",
];

/// A page of an input, a textarea and a div that can take the focus, all
/// with boxes, the page focused; the editing events listened to at the
/// document.
fn editing_page() -> Page {
    let (mut dom, nodes, _) = page(false, &["input", "textarea", "div"]);
    let [document, _, _, field, area, other] = nodes.as_slice() else {
        unreachable!()
    };
    dom.mutate(|cx| {
        cx.set_attribute(other.get(cx.gc), "tabindex", "0");
        let window = cx.create_window(document.get(cx.gc));
        // The window's page: a document of none has no focus.
        if cx.document_page(cx.window_document(window)).is_none() {
            let page = cx.create_page(None, false, false);
            cx.set_frame_document(cx.create_frame(Some(page)), cx.window_document(window));
        }
        cx.set_page_focused(window, true);
    });
    let ids: Vec<NodeId> = nodes.iter().map(|node| id(&dom, node)).collect();
    fake(&dom, |fake| {
        for &node in &ids[1..] {
            fake.boxes.insert(node, crate::geometry::block_box(node));
        }
    });
    for (index, event_type) in TYPES.iter().enumerate() {
        listen(&mut dom, document, event_type, index as u64 + 1);
    }
    Page {
        document: document.clone(),
        field: field.clone(),
        area: area.clone(),
        other: other.clone(),
        handler: EventHandler::default(),
        dom,
    }
}

fn listen(dom: &mut TestDom, document: &Rc<NodeRoot>, event_type: &'static str, callback: u64) {
    let (result, _) = call_on(
        dom,
        This::Node(document.clone()),
        "EventTarget",
        "addEventListener",
        MemberKind::Method,
        &[
            Arg::Str(event_type),
            Arg::Callback(callback),
            Arg::Bool(true),
        ],
    );
    result.unwrap();
}

/// Cancels the events of `event_type` (a listener at the document).
fn cancel(page: &mut Page, event_type: &'static str, callback: u64) {
    page.dom
        .1
        .actions
        .borrow_mut()
        .insert(callback, Action::Cancel);
    listen(&mut page.dom, &page.document.clone(), event_type, callback);
}

/// The events since the last call, the editing ones with their
/// `inputType` and data (`textInput`'s its text).
fn events(page: &Page) -> Vec<String> {
    page.dom
        .1
        .log
        .borrow_mut()
        .drain(..)
        .filter(|call| call.callback <= 7)
        .map(|call| match (&call.input, &call.text) {
            (Some(input), _) => format!(
                "{} {} {}",
                call.event_type,
                input.input_type.to_str(),
                input
                    .data
                    .as_ref()
                    .map_or_else(|| "null".to_owned(), |data| data.to_str().into_owned())
            ),
            (None, Some(text)) => format!("{} {text}", call.event_type),
            (None, None) => call.event_type,
        })
        .collect()
}

fn focus(page: &mut Page, element: &Rc<NodeRoot>) {
    call(
        &mut page.dom,
        element,
        "HTMLElement",
        "focus",
        MemberKind::Method,
        &[Arg::Dict(vec![])],
    )
    .unwrap();
    events(page);
}

fn key(name: &str, text: &str, modifiers: u16) -> KeyInput {
    KeyInput {
        down: true,
        key: name.to_owned(),
        code: name.to_owned(),
        key_code: 0,
        text: text.to_owned(),
        location: 0,
        repeat: false,
        modifiers,
        clipboard_token: None,
        mac: cfg!(target_os = "macos"),
    }
}

/// The user types `text`, a key each character.
fn type_text(page: &mut Page, text: &str) {
    for c in text.chars() {
        let text = c.to_string();
        press_key(page, key(&text, &text, 0));
    }
}

fn press(page: &mut Page, name: &str, modifiers: u16) {
    press_key(page, key(name, "", modifiers));
}

fn press_key(page: &mut Page, input: KeyInput) {
    let document = page.document.clone();
    let handler = &mut page.handler;
    with_host(&page.dom, |host| {
        handler.handle_key(host, &document, &input)
    });
}

/// The control's value and its selection (`start,end,direction`).
fn state(page: &Page, element: &Rc<NodeRoot>) -> (String, String) {
    page.dom.read(|cx| {
        let element = element.get(cx.gc);
        let selection = cx.text_selection(element).unwrap();
        (
            cx.text_control_value(element).to_str().into_owned(),
            format!(
                "{},{},{}",
                selection.start,
                selection.end,
                selection.direction.keyword()
            ),
        )
    })
}

fn set_value(page: &mut Page, element: &Rc<NodeRoot>, value: &str) {
    page.dom.mutate(|cx| {
        let element = element.get(cx.gc);
        if cx.is_textarea(element) {
            cx.set_textarea_value(element, value);
        } else {
            cx.set_input_value(element, value).unwrap();
        }
    });
}

#[test]
fn typing_inserts_at_the_selection() {
    let mut page = editing_page();
    let field = page.field.clone();
    focus(&mut page, &field);
    type_text(&mut page, "a");
    assert_eq!(
        events(&page),
        [
            "keydown",
            "keypress",
            "beforeinput insertText a",
            "textInput a",
            "input insertText a"
        ]
    );
    type_text(&mut page, "bc");
    assert_eq!(
        state(&page, &field),
        ("abc".to_owned(), "3,3,none".to_owned())
    );
    page.dom
        .mutate(|cx| cx.set_selection_range(field.get(cx.gc), 1, 2, dom::SelectionDirection::None));
    type_text(&mut page, "\u{1F600}");
    assert_eq!(
        state(&page, &field),
        ("a\u{1F600}c".to_owned(), "3,3,none".to_owned()),
        "in place of the selection"
    );
    // With a non-editing Ctrl shortcut, nothing is typed; with Ctrl+Alt (AltGr) it is.
    events(&page);
    press_key(&mut page, key("r", "r", dom::modifiers::CTRL));
    assert_eq!(state(&page, &field).0, "a\u{1F600}c");
    press_key(
        &mut page,
        key("z", "z", dom::modifiers::CTRL | dom::modifiers::ALT),
    );
    assert_eq!(state(&page, &field).0, "a\u{1F600}zc");
    // Not in an element that isn't a text control.
    let other = page.other.clone();
    focus(&mut page, &other);
    type_text(&mut page, "q");
    assert_eq!(events(&page), ["keydown", "keypress"]);
}

#[test]
fn each_event_can_cancel_it() {
    let mut page = editing_page();
    let field = page.field.clone();
    focus(&mut page, &field);
    cancel(&mut page, "beforeinput", 20);
    type_text(&mut page, "a");
    assert_eq!(
        events(&page),
        ["keydown", "keypress", "beforeinput insertText a"]
    );
    assert_eq!(state(&page, &field).0, "");
    page.dom.1.actions.borrow_mut().insert(20, Action::Nothing);
    cancel(&mut page, "textInput", 21);
    type_text(&mut page, "a");
    assert_eq!(
        events(&page),
        [
            "keydown",
            "keypress",
            "beforeinput insertText a",
            "textInput a"
        ]
    );
    assert_eq!(state(&page, &field).0, "");
    page.dom.1.actions.borrow_mut().insert(21, Action::Nothing);
    cancel(&mut page, "keypress", 22);
    type_text(&mut page, "a");
    assert_eq!(events(&page), ["keydown", "keypress"]);
    page.dom.1.actions.borrow_mut().insert(22, Action::Nothing);
    set_value(&mut page, &field, "ab");
    cancel(&mut page, "keydown", 23);
    press(&mut page, "Backspace", 0);
    assert_eq!(
        state(&page, &field).0,
        "ab",
        "a canceled keydown deletes nothing"
    );
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(state(&page, &field).1, "2,2,none", "nor moves");
}

#[test]
fn deleting_and_moving_by_grapheme_cluster() {
    let mut page = editing_page();
    let field = page.field.clone();
    focus(&mut page, &field);
    // e + combining acute, an emoji with a skin tone, x.
    set_value(&mut page, &field, "e\u{301}\u{1F44D}\u{1F3FD}x");
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(state(&page, &field).1, "6,6,none");
    press(&mut page, "Backspace", 0);
    assert_eq!(
        state(&page, &field),
        ("e\u{301}x".to_owned(), "2,2,none".to_owned())
    );
    events(&page);
    press(&mut page, "Delete", 0);
    assert_eq!(
        state(&page, &field),
        ("e\u{301}".to_owned(), "2,2,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput deleteContentForward null",
            "input deleteContentForward null"
        ]
    );
    // Nothing to delete: no events.
    press(&mut page, "Delete", 0);
    assert_eq!(events(&page), ["keydown"]);
    // Delete takes a whole cluster after the cursor.
    set_value(&mut page, &field, "a\u{1F44D}\u{1F3FD}");
    page.dom
        .mutate(|cx| cx.set_selection_range(field.get(cx.gc), 1, 1, dom::SelectionDirection::None));
    press(&mut page, "Delete", 0);
    assert_eq!(state(&page, &field).0, "a");
    // With unhandled modifier combinations (Ctrl+Alt), edit keys do nothing.
    set_value(&mut page, &field, "ab");
    press(
        &mut page,
        "Backspace",
        dom::modifiers::CTRL | dom::modifiers::ALT,
    );
    press(
        &mut page,
        "ArrowLeft",
        dom::modifiers::CTRL | dom::modifiers::ALT,
    );
    assert_eq!(
        state(&page, &field),
        ("ab".to_owned(), "2,2,none".to_owned())
    );
    // Shift extends from the anchor; an arrow collapses to the side.
    set_value(&mut page, &field, "abcd");
    press(&mut page, "Home", 0);
    let tasks = |page: &mut Page| {
        let document = page.document.clone();
        let due = page.dom.2.take_due();
        page.dom.mutate(|cx| {
            let window = cx.window_of(document.get(cx.gc)).unwrap();
            due.into_iter()
                .filter(|&number| {
                    cx.take_element_task_numbered(cx.window_context(window), number)
                        .is_some()
                })
                .count()
        })
    };
    tasks(&mut page);
    press(&mut page, "ArrowRight", dom::modifiers::SHIFT);
    press(&mut page, "ArrowRight", dom::modifiers::SHIFT);
    assert_eq!(state(&page, &field).1, "0,2,forward");
    assert_eq!(tasks(&mut page), 2, "the user's selection queues `select`");
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(state(&page, &field).1, "0,0,none");
    assert_eq!(tasks(&mut page), 0, "not a collapsed one");
    press(&mut page, "End", dom::modifiers::SHIFT);
    press(&mut page, "ArrowRight", 0);
    assert_eq!(state(&page, &field).1, "4,4,none");
    press(&mut page, "ArrowLeft", dom::modifiers::SHIFT);
    assert_eq!(state(&page, &field).1, "3,4,backward");
    // A selection's Backspace deletes it.
    events(&page);
    press(&mut page, "Backspace", 0);
    assert_eq!(
        state(&page, &field),
        ("abc".to_owned(), "3,3,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput deleteContentBackward null",
            "input deleteContentBackward null"
        ]
    );
    // Home and End go to the line's ends in a textarea.
    let area = page.area.clone();
    focus(&mut page, &area);
    set_value(&mut page, &area, "ab\ncd\nef");
    page.dom
        .mutate(|cx| cx.set_selection_range(area.get(cx.gc), 4, 4, dom::SelectionDirection::None));
    press(&mut page, "Home", 0);
    assert_eq!(state(&page, &area).1, "3,3,none");
    press(&mut page, "End", 0);
    assert_eq!(state(&page, &area).1, "5,5,none");
}

#[test]
fn max_length_and_read_only() {
    let mut page = editing_page();
    let field = page.field.clone();
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "maxlength", " 3 "));
    focus(&mut page, &field);
    set_value(&mut page, &field, "ab");
    type_text(&mut page, "cd");
    assert_eq!(state(&page, &field).0, "abc");
    events(&page);
    type_text(&mut page, "e");
    assert_eq!(events(&page), ["keydown", "keypress"], "no room: no events");
    // In place of a selection, as long as the rest leaves room.
    page.dom
        .mutate(|cx| cx.set_selection_range(field.get(cx.gc), 0, 3, dom::SelectionDirection::None));
    type_text(&mut page, "\u{1F600}");
    assert_eq!(state(&page, &field).0, "\u{1F600}");
    // Read-only: no typing, no deleting (no `beforeinput`); moving still.
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "readonly", ""));
    events(&page);
    type_text(&mut page, "x");
    press(&mut page, "Backspace", 0);
    assert_eq!(state(&page, &field).0, "\u{1F600}");
    assert_eq!(events(&page), ["keydown", "keypress", "keydown"]);
    press(&mut page, "Home", 0);
    assert_eq!(state(&page, &field).1, "0,0,none");
}

#[test]
fn enter_and_committing_the_change() {
    let mut page = editing_page();
    let (field, area, other) = (page.field.clone(), page.area.clone(), page.other.clone());
    // A textarea's Enter is a line break.
    focus(&mut page, &area);
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(state(&page, &area).0, "\n");
    assert_eq!(
        events(&page),
        [
            "keydown",
            "keypress",
            "beforeinput insertLineBreak null",
            "textInput \n",
            "input insertLineBreak null"
        ]
    );
    // Its change is committed as the focus goes: `change`, then `blur`.
    call(
        &mut page.dom,
        &other,
        "HTMLElement",
        "focus",
        MemberKind::Method,
        &[Arg::Dict(vec![])],
    )
    .unwrap();
    assert_eq!(events(&page), ["change", "blur"]);
    // An input's Enter commits; nothing more to commit after.
    focus(&mut page, &field);
    type_text(&mut page, "x");
    events(&page);
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(events(&page), ["keydown", "keypress", "change"]);
    assert_eq!(state(&page, &field).0, "x");
    call(
        &mut page.dom,
        &other,
        "HTMLElement",
        "focus",
        MemberKind::Method,
        &[Arg::Dict(vec![])],
    )
    .unwrap();
    assert_eq!(events(&page), ["blur"]);
    // A change undone before the commit: none.
    focus(&mut page, &field);
    type_text(&mut page, "y");
    press(&mut page, "Backspace", 0);
    events(&page);
    call(
        &mut page.dom,
        &other,
        "HTMLElement",
        "focus",
        MemberKind::Method,
        &[Arg::Dict(vec![])],
    )
    .unwrap();
    assert_eq!(events(&page), ["blur"]);
}

/// WebDriver's Element Send Keys before the keys (`webdriver_send_keys`)
/// and Element Clear (`webdriver_clear`).
#[test]
fn webdriver_send_keys_and_clear() {
    let mut page = editing_page();
    let (field, area, other) = (page.field.clone(), page.area.clone(), page.other.clone());
    let document = page.document.clone();
    let id_of = |page: &Page, node: &Rc<NodeRoot>| id(&page.dom, node);
    let send = |page: &mut Page, node: &Rc<NodeRoot>, text: &str| {
        let element = id_of(page, node);
        with_host(&page.dom, |host| {
            dom_api::webdriver_send_keys(host, &document, element, text)
        })
    };
    // A text control: focused, its cursor at the end; the driver types.
    set_value(&mut page, &field, "abc");
    page.dom
        .mutate(|cx| cx.set_selection_range(field.get(cx.gc), 0, 0, dom::SelectionDirection::None));
    assert_eq!(send(&mut page, &field, "x"), Ok(true));
    assert_eq!(state(&page, &field).1, "3,3,none");
    // Focused already: the cursor stays.
    page.dom
        .mutate(|cx| cx.set_selection_range(field.get(cx.gc), 1, 1, dom::SelectionDirection::None));
    assert_eq!(send(&mut page, &field, "x"), Ok(true));
    assert_eq!(state(&page, &field).1, "1,1,none");
    // A non-typeable control: its value set, no keys; read-only, not
    // interactable; a file input unsupported.
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "type", "range"));
    assert_eq!(send(&mut page, &field, "30"), Ok(false));
    assert_eq!(state_value(&page, &field), "30");
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "readonly", ""));
    assert!(matches!(
        send(&mut page, &field, "40"),
        Err(dom_api::WebDriverActionError::NotInteractable(_))
    ));
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "type", "file"));
    assert!(matches!(
        send(&mut page, &field, "f"),
        Err(dom_api::WebDriverActionError::Unsupported(_))
    ));
    // One with no box can't take the focus: not interactable.
    let other_id = id_of(&page, &other);
    fake(&page.dom, |fake| {
        fake.boxes.remove(&other_id);
    });
    assert!(matches!(
        send(&mut page, &other, "x"),
        Err(dom_api::WebDriverActionError::NotInteractable(_))
    ));
    // Clear: emptied, `input` and `change`, the focus taken and given up.
    events(&page);
    set_value(&mut page, &area, "text");
    let area_id = id_of(&page, &area);
    fake(&page.dom, |fake| {
        fake.rects
            .insert(area_id, vec![gfx::RectF::new(0.0, 0.0, 10.0, 10.0)]);
    });
    let clear = |page: &mut Page, node: &Rc<NodeRoot>| {
        let element = id_of(page, node);
        with_host(&page.dom, |host| {
            dom_api::webdriver_clear(host, &document, element)
        })
    };
    assert_eq!(clear(&mut page, &area), Ok(()));
    assert_eq!(state_value(&page, &area), "");
    // (The input that had the focus loses it first.)
    assert_eq!(events(&page), ["blur", "input", "change", "blur"]);
    // Empty: nothing.
    assert_eq!(clear(&mut page, &area), Ok(()));
    assert_eq!(events(&page), Vec::<String>::new());
    // Not editable: invalid element state (a read-only one, a div).
    page.dom
        .mutate(|cx| cx.set_attribute(area.get(cx.gc), "readonly", ""));
    assert!(matches!(
        clear(&mut page, &area),
        Err(dom_api::WebDriverActionError::InvalidElementState(_))
    ));
    assert!(matches!(
        clear(&mut page, &other),
        Err(dom_api::WebDriverActionError::InvalidElementState(_))
    ));
    // Out of view: not interactable.
    page.dom
        .mutate(|cx| cx.remove_attribute(area.get(cx.gc), "readonly"));
    set_value(&mut page, &area, "text");
    fake(&page.dom, |fake| {
        fake.rects
            .insert(area_id, vec![gfx::RectF::new(0.0, 5000.0, 10.0, 10.0)]);
    });
    assert!(matches!(
        clear(&mut page, &area),
        Err(dom_api::WebDriverActionError::NotInteractable(_))
    ));
}

fn state_value(page: &Page, element: &Rc<NodeRoot>) -> String {
    page.dom.read(|cx| {
        cx.text_control_value(element.get(cx.gc))
            .to_str()
            .into_owned()
    })
}

#[test]
fn inert_text_control_is_not_mutable() {
    let mut page = editing_page();
    let field = page.field.clone();
    focus(&mut page, &field);
    set_value(&mut page, &field, "ab");
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "inert", ""));
    events(&page);
    type_text(&mut page, "x");
    press(&mut page, "Backspace", 0);
    assert_eq!(state(&page, &field).0, "ab");
    assert_eq!(events(&page), ["keydown", "keypress", "keydown"]);
}

fn primary_mod() -> u16 {
    if cfg!(target_os = "macos") {
        dom::modifiers::META
    } else {
        dom::modifiers::CTRL
    }
}

fn word_mod() -> u16 {
    if cfg!(target_os = "macos") {
        dom::modifiers::ALT
    } else {
        dom::modifiers::CTRL
    }
}

fn editable_state(page: &Page, element: &Rc<NodeRoot>) -> (String, String, String) {
    page.dom.read(|cx| {
        let element = element.get(cx.gc);
        let selection = cx.editable_text_selection(element).unwrap();
        (
            cx.text_control_value(element).to_str().into_owned(),
            cx.text_control_display_value(element).to_str().into_owned(),
            format!(
                "{},{},{}",
                selection.start,
                selection.end,
                selection.direction.keyword()
            ),
        )
    })
}

#[test]
fn email_and_number_inputs_are_editable_with_bad_input_and_webdriver_clear() {
    let mut page = editing_page();
    let (field, other, document) = (
        page.field.clone(),
        page.other.clone(),
        page.document.clone(),
    );

    // `<input type=email>`: WebIDL selection API stays inapplicable, while user
    // typing, internal selection, and blur whitespace collapse all work.
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "type", "email"));
    focus(&mut page, &field);
    assert!(
        page.dom
            .read(|cx| cx.text_selection(field.get(cx.gc)).is_none()),
        "email does not expose WebIDL selectionStart/End"
    );
    type_text(&mut page, "  a@b.co  ");
    assert_eq!(
        editable_state(&page, &field),
        (
            "a@b.co".to_owned(),
            "  a@b.co  ".to_owned(),
            "10,10,none".to_owned(),
        )
    );
    // Select all and edit within email field.
    press(&mut page, "a", primary_mod());
    assert_eq!(editable_state(&page, &field).2, "0,10,forward");
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(editable_state(&page, &field).2, "0,0,none");
    // Blurring commits and collapses unsanitized surrounding whitespace.
    events(&page);
    call(
        &mut page.dom,
        &other,
        "HTMLElement",
        "focus",
        MemberKind::Method,
        &[Arg::Dict(vec![])],
    )
    .unwrap();
    assert_eq!(editable_state(&page, &field).1, "a@b.co");
    assert!(events(&page).contains(&"change".to_owned()));

    // `<input type=number>`: supports intermediate "-", "1e", badInput, and
    // unmodified ArrowUp stepping without editing swallowing ArrowUp.
    page.dom.mutate(|cx| {
        let node = field.get(cx.gc);
        cx.set_attribute(node, "type", "number");
        cx.set_attribute(node, "required", "");
        cx.set_attribute(node, "placeholder", "num");
        cx.set_input_value(node, "").unwrap();
    });
    focus(&mut page, &field);
    type_text(&mut page, "-");
    assert_eq!(
        editable_state(&page, &field),
        ("".to_owned(), "-".to_owned(), "1,1,none".to_owned())
    );
    page.dom.read(|cx| {
        let node = field.get(cx.gc);
        let flags = cx.validity_flags(node);
        assert!(flags.bad_input);
        assert!(!flags.value_missing);
        assert_eq!(cx.validation_message(node), "Please enter a number.");
        assert!(!cx.matches_placeholder_shown(node));
    });
    type_text(&mut page, "1e");
    assert_eq!(editable_state(&page, &field).0, "");
    assert!(
        page.dom
            .read(|cx| cx.validity_flags(field.get(cx.gc)).bad_input)
    );
    type_text(&mut page, "3");
    assert_eq!(editable_state(&page, &field).0, "-1e3");
    assert!(
        !page
            .dom
            .read(|cx| cx.validity_flags(field.get(cx.gc)).bad_input)
    );

    // Unmodified ArrowUp still steps `<input type=number>` via controls::keydown.
    press(&mut page, "ArrowUp", 0);
    assert_eq!(editable_state(&page, &field).0, "-999");

    // Enter invalid text, blur keeps it visible with badInput, and WebDriver
    // Element Clear still recognizes the non-empty display value and clears it.
    type_text(&mut page, "x");
    assert!(
        page.dom
            .read(|cx| cx.validity_flags(field.get(cx.gc)).bad_input)
    );
    focus(&mut page, &other);
    assert_eq!(editable_state(&page, &field).1, "-999x");
    assert!(
        page.dom
            .read(|cx| cx.validity_flags(field.get(cx.gc)).bad_input)
    );

    let field_id = id(&page.dom, &field);
    fake(&page.dom, |fake| {
        fake.rects
            .insert(field_id, vec![gfx::RectF::new(0.0, 0.0, 100.0, 20.0)]);
    });
    events(&page);
    let cleared = with_host(&page.dom, |host| {
        dom_api::webdriver_clear(host, &document, field_id)
    });
    assert_eq!(cleared, Ok(()));
    assert_eq!(editable_state(&page, &field).1, "");
    assert!(
        !page
            .dom
            .read(|cx| cx.validity_flags(field.get(cx.gc)).bad_input)
    );
    assert!(events(&page).contains(&"input".to_owned()));
}

#[test]
fn select_all_word_navigation_and_word_deletion() {
    let mut page = editing_page();
    let (field, area) = (page.field.clone(), page.area.clone());
    focus(&mut page, &field);
    set_value(&mut page, &field, "hello   world \u{1F600} end");

    // Primary+A selects all.
    press(&mut page, "a", primary_mod());
    assert_eq!(state(&page, &field).1, "0,20,forward");

    // Word left / right and Shift+word extend.
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(state(&page, &field).1, "0,0,none");
    press(&mut page, "ArrowRight", word_mod());
    assert_eq!(state(&page, &field).1, "5,5,none");
    press(&mut page, "ArrowRight", word_mod() | dom::modifiers::SHIFT);
    assert_eq!(state(&page, &field).1, "5,13,forward");
    press(&mut page, "ArrowLeft", word_mod());
    assert_eq!(state(&page, &field).1, "8,8,none");

    // Word delete forward / backward fire expected inputTypes.
    events(&page);
    press(&mut page, "Delete", word_mod());
    assert_eq!(
        state(&page, &field),
        ("hello    \u{1F600} end".to_owned(), "8,8,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput deleteWordForward null",
            "input deleteWordForward null",
        ]
    );

    events(&page);
    press(&mut page, "Backspace", word_mod());
    assert_eq!(
        state(&page, &field),
        (" \u{1F600} end".to_owned(), "0,0,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput deleteWordBackward null",
            "input deleteWordBackward null",
        ]
    );

    // Readonly still allows SelectAll and word navigation, but blocks deletion.
    page.dom
        .mutate(|cx| cx.set_attribute(field.get(cx.gc), "readonly", ""));
    press(&mut page, "a", primary_mod());
    assert_eq!(state(&page, &field).1, "0,7,forward");
    press(&mut page, "Backspace", word_mod());
    assert_eq!(state(&page, &field).0, " \u{1F600} end");

    // Document start/end on a multi-line textarea.
    focus(&mut page, &area);
    set_value(&mut page, &area, "first\nsecond\nthird");
    if cfg!(target_os = "macos") {
        press(&mut page, "ArrowUp", dom::modifiers::META);
        assert_eq!(state(&page, &area).1, "0,0,none");
        press(
            &mut page,
            "ArrowDown",
            dom::modifiers::META | dom::modifiers::SHIFT,
        );
        assert_eq!(state(&page, &area).1, "0,18,forward");
    } else {
        press(&mut page, "Home", dom::modifiers::CTRL);
        assert_eq!(state(&page, &area).1, "0,0,none");
        press(
            &mut page,
            "End",
            dom::modifiers::CTRL | dom::modifiers::SHIFT,
        );
        assert_eq!(state(&page, &area).1, "0,18,forward");
    }
}

#[test]
fn undo_and_redo_coalesce_cancel_and_reset_on_script_value() {
    let mut page = editing_page();
    let field = page.field.clone();
    focus(&mut page, &field);

    // Consecutive non-whitespace typing coalesces; space starts a separate step.
    type_text(&mut page, "hello");
    type_text(&mut page, " ");
    type_text(&mut page, "world");
    assert_eq!(
        state(&page, &field),
        ("hello world".to_owned(), "11,11,none".to_owned())
    );

    events(&page);
    press(&mut page, "z", primary_mod());
    assert_eq!(
        state(&page, &field),
        ("hello ".to_owned(), "6,6,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput historyUndo null",
            "input historyUndo null",
        ]
    );

    press(&mut page, "z", primary_mod());
    assert_eq!(
        state(&page, &field),
        ("hello".to_owned(), "5,5,none".to_owned())
    );
    press(&mut page, "z", primary_mod());
    assert_eq!(state(&page, &field), ("".to_owned(), "0,0,none".to_owned()));

    // Redo with Primary+Shift+Z (and Ctrl+Y on non-mac).
    events(&page);
    press(&mut page, "z", primary_mod() | dom::modifiers::SHIFT);
    assert_eq!(
        state(&page, &field),
        ("hello".to_owned(), "5,5,none".to_owned())
    );
    assert_eq!(
        events(&page),
        [
            "keydown",
            "beforeinput historyRedo null",
            "input historyRedo null",
        ]
    );
    if !cfg!(target_os = "macos") {
        press(&mut page, "y", dom::modifiers::CTRL);
        assert_eq!(
            state(&page, &field),
            ("hello ".to_owned(), "6,6,none".to_owned())
        );
    } else {
        press(&mut page, "z", primary_mod() | dom::modifiers::SHIFT);
        assert_eq!(
            state(&page, &field),
            ("hello ".to_owned(), "6,6,none".to_owned())
        );
    }

    // Canceling `beforeinput("historyUndo")` preserves both value and history.
    cancel(&mut page, "beforeinput", 30);
    press(&mut page, "z", primary_mod());
    assert_eq!(state(&page, &field).0, "hello ");
    page.dom.1.actions.borrow_mut().insert(30, Action::Nothing);

    // New typing invalidates remaining redo entries ("world").
    type_text(&mut page, "rust");
    assert_eq!(state(&page, &field).0, "hello rust");
    press(&mut page, "z", primary_mod() | dom::modifiers::SHIFT);
    assert_eq!(state(&page, &field).0, "hello rust");

    // Consecutive collapsed Backspaces coalesce into a single undo step.
    press(&mut page, "Backspace", 0);
    press(&mut page, "Backspace", 0);
    assert_eq!(state(&page, &field).0, "hello ru");
    press(&mut page, "z", primary_mod());
    assert_eq!(state(&page, &field).0, "hello rust");

    // Script `.value = ...` clears the undo/redo stack.
    set_value(&mut page, &field, "script");
    press(&mut page, "z", primary_mod());
    assert_eq!(state(&page, &field).0, "script");
}

fn mouse_event(
    page: &mut Page,
    target_id: NodeId,
    action: dom_api::MouseAction,
    point: gfx::PointF,
    buttons: u16,
    modifiers: u16,
) {
    fake(&page.dom, |fake| {
        fake.at = Some(target_id);
    });
    let document = page.document.clone();
    let handler = &mut page.handler;
    let input = dom_api::MouseInput {
        action,
        point,
        buttons,
        modifiers,
    };
    with_host(&page.dom, |host| {
        handler.handle_mouse(host, &document, &input)
    });
}

#[test]
fn mouse_click_drag_shift_double_and_triple_click_in_text_controls() {
    use dom_api::{MouseAction, MouseButton};
    use gfx::PointF;

    let mut page = editing_page();
    let (field, area) = (page.field.clone(), page.area.clone());
    let field_id = id(&page.dom, &field);
    let area_id = id(&page.dom, &area);
    set_value(&mut page, &field, "hello world end");
    set_value(&mut page, &area, "first line\nsecond line\nthird");
    fake(&page.dom, |fake| {
        fake.text_lines.insert(field_id, vec![(0, 15)]);
        fake.text_lines
            .insert(area_id, vec![(0, 10), (11, 22), (23, 28)]);
    });

    // Single click places caret at offset 3 (30px / 10px).
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(30.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "3,3,none");

    // Drag right to offset 9 (90px) extends selection forward and reveals caret.
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Move,
        PointF::new(90.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "3,9,forward");
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(90.0, 5.0),
        0,
        0,
    );
    fake(&page.dom, |fake| {
        assert!(fake.revealed_offsets.contains(&(field_id, 9)));
    });

    // Shift+click extends from existing anchor (3) backward to offset 1 (10px).
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(10.0, 5.0),
        1,
        dom::modifiers::SHIFT,
    );
    assert_eq!(state(&page, &field).1, "1,3,backward");
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(10.0, 5.0),
        0,
        dom::modifiers::SHIFT,
    );

    // Double-click selects word "world" (6..11), and dragging by word extends to "end" (6..15).
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 2,
        },
        PointF::new(80.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "6,11,forward");
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Move,
        PointF::new(130.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "6,15,forward");
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 2,
        },
        PointF::new(130.0, 5.0),
        0,
        0,
    );

    // Triple-click on `<input>` selects all (0..15).
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 3,
        },
        PointF::new(20.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "0,15,forward");
    mouse_event(
        &mut page,
        field_id,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 3,
        },
        PointF::new(20.0, 5.0),
        0,
        0,
    );

    // Triple-click on `<textarea>` line 1 selects only line 1 (11..22), and
    // dragging up to line 0 extends by line to (0..22).
    mouse_event(
        &mut page,
        area_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 3,
        },
        PointF::new(20.0, 25.0),
        1,
        0,
    );
    assert_eq!(state(&page, &area).1, "11,22,forward");
    mouse_event(
        &mut page,
        area_id,
        MouseAction::Move,
        PointF::new(20.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &area).1, "0,22,backward");
    mouse_event(
        &mut page,
        area_id,
        MouseAction::Up {
            button: MouseButton::Primary,
            click_count: 3,
        },
        PointF::new(20.0, 5.0),
        0,
        0,
    );

    // Canceled `mousedown` suppresses caret repositioning and drag.
    cancel(&mut page, "mousedown", 40);
    mouse_event(
        &mut page,
        area_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(10.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &area).1, "0,22,backward");
    page.dom.1.actions.borrow_mut().insert(40, Action::Nothing);

    // Clicking a `<input type=search>` cancel button does NOT move selection.
    page.dom.mutate(|cx| {
        let node = field.get(cx.gc);
        cx.set_attribute(node, "type", "search");
        cx.set_input_value(node, "query").unwrap();
        cx.set_selection_range(node, 1, 4, dom::SelectionDirection::Forward);
        cx.ensure_shadow_tree(node);
    });
    let cancel_btn_id = page.dom.read(|cx| {
        let node = field.get(cx.gc);
        let root = cx.user_agent_shadow_root(node).unwrap();
        let mut stack = vec![root];
        while let Some(cur) = stack.pop() {
            if cx.cancel_button_field(cur).is_some() {
                return cx.node_id(cur);
            }
            let mut ch = cx.first_child(cur);
            while let Some(c) = ch {
                stack.push(c);
                ch = cx.next_sibling(c);
            }
        }
        panic!("search cancel button missing");
    });
    mouse_event(
        &mut page,
        cancel_btn_id,
        MouseAction::Down {
            button: MouseButton::Primary,
            click_count: 1,
        },
        PointF::new(0.0, 5.0),
        1,
        0,
    );
    assert_eq!(state(&page, &field).1, "1,4,forward");
}

#[test]
fn textarea_vertical_navigation_preserves_preferred_x_and_visual_home_end() {
    let mut page = editing_page();
    let area = page.area.clone();
    let area_id = id(&page.dom, &area);
    focus(&mut page, &area);
    // Soft-wrapped layout: line 0 = 0..6 ("abcdef"), line 1 = 6..8 ("xy"), line 2 = 8..14 ("ghijkl").
    set_value(&mut page, &area, "abcdefxyghijkl");
    fake(&page.dom, |fake| {
        fake.text_lines
            .insert(area_id, vec![(0, 6), (6, 8), (8, 14)]);
    });

    // Place caret at col 5 on line 0 (`offset = 5`).
    page.dom
        .mutate(|cx| cx.set_selection_range(area.get(cx.gc), 5, 5, dom::SelectionDirection::None));
    // ArrowDown -> line 1 clamps to end of short line (offset 8, Upstream), remembering preferred_x = 50px.
    press(&mut page, "ArrowDown", 0);
    assert_eq!(state(&page, &area).1, "8,8,none");
    assert_eq!(
        page.dom
            .read(|cx| cx.editable_caret_affinity(area.get(cx.gc))),
        gfx::CaretAffinity::Upstream
    );
    // Second ArrowDown -> line 2 restores col 5 (`8 + 5 = 13`) using preferred_x!
    press(&mut page, "ArrowDown", 0);
    assert_eq!(state(&page, &area).1, "13,13,none");

    // Horizontal move resets preferred_x: ArrowLeft -> 12 (col 4), then ArrowUp -> line 1 -> line 0 col 4 (`4`).
    press(&mut page, "ArrowLeft", 0);
    assert_eq!(state(&page, &area).1, "12,12,none");
    press(&mut page, "ArrowUp", 0);
    assert_eq!(state(&page, &area).1, "8,8,none");
    press(&mut page, "ArrowUp", 0);
    assert_eq!(state(&page, &area).1, "4,4,none");

    // Visual End on soft-wrapped line 0 goes to 6 with Upstream affinity;
    // visual Home on line 0 goes to 0 with Downstream affinity.
    press(&mut page, "End", 0);
    assert_eq!(state(&page, &area).1, "6,6,none");
    assert_eq!(
        page.dom
            .read(|cx| cx.editable_caret_affinity(area.get(cx.gc))),
        gfx::CaretAffinity::Upstream
    );
    press(&mut page, "Home", 0);
    assert_eq!(state(&page, &area).1, "0,0,none");
    assert_eq!(
        page.dom
            .read(|cx| cx.editable_caret_affinity(area.get(cx.gc))),
        gfx::CaretAffinity::Downstream
    );

    // PageDown jumps by page (2 lines in Fake) from line 0 to line 2; Shift+PageUp extends back.
    press(&mut page, "PageDown", 0);
    assert_eq!(state(&page, &area).1, "8,8,none");
    press(&mut page, "PageUp", dom::modifiers::SHIFT);
    assert_eq!(state(&page, &area).1, "0,8,backward");
}

#[test]
fn contenteditable_core_editing_in_dom_api() {
    let mut page = editing_page();
    let ce = page.other.clone();
    let html_of = |page: &mut Page, node: &Rc<NodeRoot>| -> String {
        let Ok(crate::Ret::Str(s)) = call(
            &mut page.dom,
            node,
            "Element",
            "innerHTML",
            MemberKind::Getter,
            &[],
        ) else {
            panic!("innerHTML getter");
        };
        s.to_str().into_owned()
    };
    fake(&page.dom, |f| f.html_block_display = true);
    let set_html = |page: &mut Page, node: &Rc<NodeRoot>, html: &'static str| {
        call(
            &mut page.dom,
            node,
            "Element",
            "innerHTML",
            MemberKind::Setter,
            &[Arg::Str(html)],
        )
        .unwrap();
    };

    // 1. Typing, NBSP rebalancing, and Shift+Enter placeholder cleanup.
    page.dom
        .mutate(|cx| cx.set_attribute(ce.get(cx.gc), "contenteditable", "true"));
    focus(&mut page, &ce);
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let sel = cx.document_selection(doc);
        let r = cx.create_range((ce.get(cx.gc), 0), (ce.get(cx.gc), 0));
        cx.set_selection(sel, Some(r), false);
    });
    type_text(&mut page, "a ");
    assert_eq!(html_of(&mut page, &ce), "a&nbsp;");
    type_text(&mut page, "b");
    assert_eq!(html_of(&mut page, &ce), "a b");
    press_key(&mut page, key("Enter", "\r", dom::modifiers::SHIFT));
    assert_eq!(html_of(&mut page, &ce), "a b<br><br>");
    type_text(&mut page, "z");
    assert_eq!(html_of(&mut page, &ce), "a b<br>z");

    // 2. Paragraph split cloning inline format & stripping `id`, then Backspace merge.
    set_html(&mut page, &ce, "<p id=\"p1\"><b>hello</b></p>");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let p = cx.first_child(ce.get(cx.gc)).unwrap();
        let b = cx.first_child(p).unwrap();
        let t = cx.first_child(b).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 3), (t, 3));
        cx.set_selection(sel, Some(r), false);
    });
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(
        html_of(&mut page, &ce),
        "<p id=\"p1\"><b>hel</b></p><p><b>lo</b></p>"
    );
    press(&mut page, "Backspace", 0);
    assert_eq!(
        html_of(&mut page, &ce),
        "<p id=\"p1\"><b>hel</b><b>lo</b></p>"
    );

    // 3. Heading end Enter creates `<div>`, empty `<li>` exits list.
    set_html(&mut page, &ce, "<h1>Hi</h1>");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let h1 = cx.first_child(ce.get(cx.gc)).unwrap();
        let t = cx.first_child(h1).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 2), (t, 2));
        cx.set_selection(sel, Some(r), false);
    });
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(html_of(&mut page, &ce), "<h1>Hi</h1><div><br></div>");

    set_html(&mut page, &ce, "<ul><li>a</li><li><br></li><li>b</li></ul>");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let ul = cx.first_child(ce.get(cx.gc)).unwrap();
        let li2 = cx.next_sibling(cx.first_child(ul).unwrap()).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((li2, 0), (li2, 0));
        cx.set_selection(sel, Some(r), false);
    });
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(
        html_of(&mut page, &ce),
        "<ul><li>a</li></ul><div><br></div><ul><li>b</li></ul>"
    );

    // 4. Atomic `contenteditable="false"` whole-node deletion + cross-paragraph range delete.
    set_html(
        &mut page,
        &ce,
        "ab<span contenteditable=\"false\">NO</span>cd",
    );
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let t2 = cx.last_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t2, 0), (t2, 0));
        cx.set_selection(sel, Some(r), false);
    });
    press(&mut page, "Backspace", 0);
    assert_eq!(html_of(&mut page, &ce), "abcd");

    // 5. `plaintext-only` Enter does not split blocks.
    page.dom
        .mutate(|cx| cx.set_attribute(ce.get(cx.gc), "contenteditable", "plaintext-only"));
    set_html(&mut page, &ce, "xy");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let t = cx.first_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 1), (t, 1));
        cx.set_selection(sel, Some(r), false);
    });
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(html_of(&mut page, &ce), "x<br>y");

    // 6. Canceling `beforeinput` blocks typing in `contenteditable`.
    cancel(&mut page, "beforeinput", 20);
    type_text(&mut page, "Q");
    assert_eq!(html_of(&mut page, &ce), "x<br>y");
}

#[test]
fn contenteditable_undo_redo_and_ime_in_dom_api() {
    let mut page = editing_page();
    let ce = page.other.clone();
    let html_of = |page: &mut Page, node: &Rc<NodeRoot>| -> String {
        let Ok(crate::Ret::Str(s)) = call(
            &mut page.dom,
            node,
            "Element",
            "innerHTML",
            MemberKind::Getter,
            &[],
        ) else {
            panic!("innerHTML getter");
        };
        s.to_str().into_owned()
    };
    let set_html = |page: &mut Page, node: &Rc<NodeRoot>, html: &'static str| {
        call(
            &mut page.dom,
            node,
            "Element",
            "innerHTML",
            MemberKind::Setter,
            &[Arg::Str(html)],
        )
        .unwrap();
    };
    let primary = if cfg!(target_os = "macos") {
        dom::modifiers::META
    } else {
        dom::modifiers::CTRL
    };
    fake(&page.dom, |f| f.html_block_display = true);
    page.dom
        .mutate(|cx| cx.set_attribute(ce.get(cx.gc), "contenteditable", "true"));
    focus(&mut page, &ce);

    // 1. Typing coalesces words; space splits into its own undo step; Undo/Redo round-trip.
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let sel = cx.document_selection(doc);
        let r = cx.create_range((ce.get(cx.gc), 0), (ce.get(cx.gc), 0));
        cx.set_selection(sel, Some(r), false);
    });
    type_text(&mut page, "hi");
    type_text(&mut page, " ");
    type_text(&mut page, "ok");
    assert_eq!(html_of(&mut page, &ce), "hi ok");

    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "hi&nbsp;");
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "hi");
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "");
    press(&mut page, "z", primary | dom::modifiers::SHIFT);
    assert_eq!(html_of(&mut page, &ce), "hi");
    press(&mut page, "z", primary | dom::modifiers::SHIFT);
    assert_eq!(html_of(&mut page, &ce), "hi&nbsp;");
    press(&mut page, "z", primary | dom::modifiers::SHIFT);
    assert_eq!(html_of(&mut page, &ce), "hi ok");

    // 2. Consecutive single-character Backspace deletions coalesce into one undo step.
    press(&mut page, "Backspace", 0);
    press(&mut page, "Backspace", 0);
    assert_eq!(html_of(&mut page, &ce), "hi&nbsp;");
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "hi ok");

    // 3. Structural Enter split + Backspace merge undo preserves exact node identity.
    set_html(&mut page, &ce, "<p id=\"p1\"><b>hello</b></p>");
    let bold_root = page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let p = cx.first_child(ce.get(cx.gc)).unwrap();
        let b = cx.first_child(p).unwrap();
        let t = cx.first_child(b).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 3), (t, 3));
        cx.set_selection(sel, Some(r), false);
        cx.root(b)
    });
    press_key(&mut page, key("Enter", "\r", 0));
    assert_eq!(
        html_of(&mut page, &ce),
        "<p id=\"p1\"><b>hel</b></p><p><b>lo</b></p>"
    );
    press(&mut page, "Backspace", 0);
    assert_eq!(
        html_of(&mut page, &ce),
        "<p id=\"p1\"><b>hel</b><b>lo</b></p>"
    );
    press(&mut page, "z", primary);
    assert_eq!(
        html_of(&mut page, &ce),
        "<p id=\"p1\"><b>hel</b></p><p><b>lo</b></p>"
    );
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "<p id=\"p1\"><b>hello</b></p>");
    page.dom.read(|cx| {
        let p = cx.first_child(ce.get(cx.gc)).unwrap();
        let b = cx.first_child(p).unwrap();
        assert!(
            elise::Gc::ptr_eq(b, bold_root.get(cx.gc)),
            "DOM undo must preserve original inline element identity"
        );
    });

    // 4. Atomic `contenteditable="false"` deletion + Undo restores exact span instance.
    set_html(
        &mut page,
        &ce,
        "ab<span contenteditable=\"false\">NO</span>cd",
    );
    let atom_root = page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let atom = cx
            .next_sibling(cx.first_child(ce.get(cx.gc)).unwrap())
            .unwrap();
        let t2 = cx.last_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t2, 0), (t2, 0));
        cx.set_selection(sel, Some(r), false);
        cx.root(atom)
    });
    press(&mut page, "Backspace", 0);
    assert_eq!(html_of(&mut page, &ce), "abcd");
    press(&mut page, "z", primary);
    assert_eq!(
        html_of(&mut page, &ce),
        "ab<span contenteditable=\"false\">NO</span>cd"
    );
    page.dom.read(|cx| {
        let atom = cx
            .next_sibling(cx.first_child(ce.get(cx.gc)).unwrap())
            .unwrap();
        assert!(
            elise::Gc::ptr_eq(atom, atom_root.get(cx.gc)),
            "undo must restore the exact same contenteditable=false node"
        );
    });

    // 5. Cancelable `beforeinput("historyUndo")` prevents undo.
    press(&mut page, "Backspace", 0);
    assert_eq!(html_of(&mut page, &ce), "abcd");
    cancel(&mut page, "beforeinput", 20);
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "abcd");
    page.dom.1.actions.borrow_mut().insert(20, Action::Nothing);
    press(&mut page, "z", primary);
    assert_eq!(
        html_of(&mut page, &ce),
        "ab<span contenteditable=\"false\">NO</span>cd"
    );

    // 6. System IME preedit -> update -> commit replaces selection as one atomic Undo step.
    set_html(&mut page, &ce, "hello world");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let t = cx.first_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 6), (t, 11));
        cx.set_selection(sel, Some(r), false);
    });
    let doc_root = page.document.clone();
    with_host(&page.dom, |host| {
        page.handler
            .handle_ime_preedit(host, &doc_root, "ni", Some((2, 2)));
    });
    assert_eq!(html_of(&mut page, &ce), "hello&nbsp;ni");
    assert!(
        page.dom
            .read(|cx| cx.has_dom_composition(page.document.get(cx.gc)))
    );
    // Keys while composing do not mutate the preedit span.
    press(&mut page, "Backspace", 0);
    assert_eq!(html_of(&mut page, &ce), "hello&nbsp;ni");
    with_host(&page.dom, |host| {
        page.handler
            .handle_ime_preedit(host, &doc_root, "nihao", Some((0, 5)));
        page.handler.handle_ime_commit(host, &doc_root, "你好");
    });
    assert_eq!(html_of(&mut page, &ce), "hello 你好");
    assert!(
        !page
            .dom
            .read(|cx| cx.has_dom_composition(page.document.get(cx.gc)))
    );
    // Single Undo reverts the entire IME commit and restores the replaced "world" selection.
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "hello world");
    page.dom.read(|cx| {
        let sel = cx.document_selection(page.document.get(cx.gc));
        let (s, e) = cx.selection_composed_endpoints(sel).unwrap();
        assert_eq!((s.1, e.1), (6, 11));
    });

    // 7. IME empty preedit cancels composition and restores placeholder `<br>` cleanly.
    set_html(&mut page, &ce, "<p><br></p>");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let p = cx.first_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((p, 0), (p, 0));
        cx.set_selection(sel, Some(r), false);
    });
    with_host(&page.dom, |host| {
        page.handler
            .handle_ime_preedit(host, &doc_root, "ka", Some((2, 2)));
    });
    assert_eq!(html_of(&mut page, &ce), "<p>ka</p>");
    with_host(&page.dom, |host| {
        page.handler.handle_ime_preedit(host, &doc_root, "", None);
    });
    assert_eq!(html_of(&mut page, &ce), "<p><br></p>");
    assert!(
        !page
            .dom
            .read(|cx| cx.has_dom_composition(page.document.get(cx.gc)))
    );

    // 8. Blur during IME preedit finalizes composition in place and records one undo step.
    set_html(&mut page, &ce, "x");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        let t = cx.first_child(ce.get(cx.gc)).unwrap();
        let sel = cx.document_selection(doc);
        let r = cx.create_range((t, 1), (t, 1));
        cx.set_selection(sel, Some(r), false);
    });
    with_host(&page.dom, |host| {
        page.handler
            .handle_ime_preedit(host, &doc_root, "漢", Some((3, 3)));
    });
    assert_eq!(html_of(&mut page, &ce), "x漢");
    let field = page.field.clone();
    focus(&mut page, &field);
    assert!(
        !page
            .dom
            .read(|cx| cx.has_dom_composition(page.document.get(cx.gc)))
    );
    assert_eq!(html_of(&mut page, &ce), "x漢");
    focus(&mut page, &ce);
    press(&mut page, "z", primary);
    assert_eq!(html_of(&mut page, &ce), "x");
}
