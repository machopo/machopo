//! `ValidityState` and constraint validation members invoked through
//! `dom_api`'s typed member paths (`TestFront`).

use std::rc::Rc;

use dom::{
    ConsoleLevel, ConsoleSource, NodeRoot, ObjectRef, ObjectRoot, PatternOutcome, PendingPattern,
    QualName,
};
use dom_api::{ApiError, MemberKind};
use elise::Gc;

use crate::geometry::{append, block_box, fake, id, page};
use crate::{Action, Arg, Ret, TestDom, This, call_on, get};

fn validity_object(dom: &mut TestDom, node: &Rc<NodeRoot>, interface: &str) -> Rc<ObjectRoot> {
    match get(dom, node, interface, "validity") {
        Ret::Object(object) => Rc::new(object),
        other => panic!("expected ValidityState object, got {other:?}"),
    }
}

fn flag(dom: &mut TestDom, state: &Rc<ObjectRoot>, name: &str) -> bool {
    match call_on(
        dom,
        This::Object(state.clone()),
        "ValidityState",
        name,
        MemberKind::Getter,
        &[],
    )
    .0
    {
        Ok(Ret::Bool(value)) => value,
        other => panic!("expected bool for {name}, got {other:?}"),
    }
}

fn listen_invalid(dom: &mut TestDom, node: &Rc<NodeRoot>, callback: u64) {
    let (result, _) = call_on(
        dom,
        This::Node(node.clone()),
        "EventTarget",
        "addEventListener",
        MemberKind::Method,
        &[Arg::Str("invalid"), Arg::Callback(callback), Arg::Undefined],
    );
    assert!(matches!(result, Ok(Ret::Undefined)), "{result:?}");
}

#[test]
fn typed_validity_members_and_same_object() {
    let mut dom = TestDom::new();
    let input = Rc::new(dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let input = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(input, "type", "email");
        cx.set_attribute(input, "required", "");
        cx.root(input)
    }));

    let v1 = validity_object(&mut dom, &input, "HTMLInputElement");
    let v2 = validity_object(&mut dom, &input, "HTMLInputElement");
    dom.read(|cx| match (v1.get(cx.gc), v2.get(cx.gc)) {
        (ObjectRef::ValidityState(a), ObjectRef::ValidityState(b)) => assert!(Gc::ptr_eq(a, b)),
        _ => panic!("expected ValidityState"),
    });

    assert!(matches!(
        get(&mut dom, &input, "HTMLInputElement", "willValidate"),
        Ret::Bool(true)
    ));
    assert!(flag(&mut dom, &v1, "valueMissing"));
    assert!(!flag(&mut dom, &v1, "typeMismatch"));
    assert!(!flag(&mut dom, &v1, "patternMismatch"));
    assert!(!flag(&mut dom, &v1, "tooLong"));
    assert!(!flag(&mut dom, &v1, "tooShort"));
    assert!(!flag(&mut dom, &v1, "rangeUnderflow"));
    assert!(!flag(&mut dom, &v1, "rangeOverflow"));
    assert!(!flag(&mut dom, &v1, "stepMismatch"));
    assert!(!flag(&mut dom, &v1, "badInput"));
    assert!(!flag(&mut dom, &v1, "customError"));
    assert!(!flag(&mut dom, &v1, "valid"));

    // Missing argument to `setCustomValidity` is a WebIDL TypeError.
    let (missing, _) = call_on(
        &mut dom,
        This::Node(input.clone()),
        "HTMLInputElement",
        "setCustomValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(missing, Err(ApiError::Type(_))));

    let (set, _) = call_on(
        &mut dom,
        This::Node(input.clone()),
        "HTMLInputElement",
        "setCustomValidity",
        MemberKind::Method,
        &[Arg::Str("bad")],
    );
    assert!(matches!(set, Ok(Ret::Undefined)));
    assert!(flag(&mut dom, &v1, "customError"));
    assert!(matches!(
        get(&mut dom, &input, "HTMLInputElement", "validationMessage"),
        Ret::Str(msg) if msg.to_str() == "bad"
    ));

    // All remaining interfaces expose the constraint validation members.
    for (tag, interface, expected_will_validate) in [
        ("button", "HTMLButtonElement", true),
        ("select", "HTMLSelectElement", true),
        ("textarea", "HTMLTextAreaElement", true),
        ("fieldset", "HTMLFieldSetElement", false),
        ("output", "HTMLOutputElement", false),
    ] {
        let node = Rc::new(dom.mutate(|cx| {
            let doc = cx.create_document(true);
            cx.root(cx.create_element(doc, QualName::html(tag)))
        }));
        assert!(
            matches!(
                get(&mut dom, &node, interface, "willValidate"),
                Ret::Bool(v) if v == expected_will_validate
            ),
            "{interface}"
        );
        let state = validity_object(&mut dom, &node, interface);
        assert!(flag(&mut dom, &state, "valid"), "{interface}");
    }
}

#[test]
fn check_validity_dispatches_trusted_cancelable_non_bubbling_invalid() {
    let mut dom = TestDom::new();
    let (form, first, second, external, fieldset) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = cx.create_element(doc, QualName::html("html"));
        let body = cx.create_element(doc, QualName::html("body"));
        let form = cx.create_element(doc, QualName::html("form"));
        cx.set_attribute(form, "id", "f");
        let first = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(first, "required", "");
        let second = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(second, "type", "number");
        cx.set_attribute(second, "min", "10");
        cx.set_input_value(second, "5").unwrap();
        let external = cx.create_element(doc, QualName::html("textarea"));
        cx.set_attribute(external, "form", "f");
        cx.set_attribute(external, "required", "");
        let fieldset = cx.create_element(doc, QualName::html("fieldset"));
        cx.set_custom_validity(fieldset, "not validated");
        cx.append_child(doc, html).unwrap();
        cx.append_child(html, body).unwrap();
        cx.append_child(body, form).unwrap();
        cx.append_child(form, first).unwrap();
        cx.append_child(form, second).unwrap();
        cx.append_child(form, fieldset).unwrap();
        cx.append_child(body, external).unwrap();
        (
            Rc::new(cx.root(form)),
            Rc::new(cx.root(first)),
            Rc::new(cx.root(second)),
            Rc::new(cx.root(external)),
            Rc::new(cx.root(fieldset)),
        )
    });

    listen_invalid(&mut dom, &form, 1);
    listen_invalid(&mut dom, &first, 2);
    listen_invalid(&mut dom, &second, 3);
    listen_invalid(&mut dom, &external, 4);
    listen_invalid(&mut dom, &fieldset, 5);

    // Non-candidate fieldset fires no event and returns true despite customError.
    dom.1.log.borrow_mut().clear();
    let (fieldset_ok, _) = call_on(
        &mut dom,
        This::Node(fieldset),
        "HTMLFieldSetElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(fieldset_ok, Ok(Ret::Bool(true))));
    assert!(dom.1.log.borrow().is_empty());

    // Form `checkValidity()` visits owned invalid controls (including `form`-associated) in tree order.
    dom.1.log.borrow_mut().clear();
    let (form_ok, _) = call_on(
        &mut dom,
        This::Node(form),
        "HTMLFormElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(form_ok, Ok(Ret::Bool(false))));
    let calls = dom.1.log.borrow().clone();
    let ids: Vec<u64> = calls.iter().map(|call| call.callback).collect();
    assert_eq!(ids, vec![2, 3, 4]);
    for call in &calls {
        assert_eq!(call.event_type, "invalid");
        assert!(!call.bubbles);
        assert!(call.cancelable);
        assert!(!call.composed);
        assert!(call.trusted);
    }

    // Valid control fires no event and returns true.
    dom.mutate(|cx| cx.set_input_value(first.get(cx.gc), "ok").unwrap());
    dom.1.log.borrow_mut().clear();
    let (first_ok, _) = call_on(
        &mut dom,
        This::Node(first),
        "HTMLInputElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(first_ok, Ok(Ret::Bool(true))));
    assert!(dom.1.log.borrow().is_empty());
}

#[test]
fn pattern_hook_routes_through_script_host_and_reuses_compiled() {
    let mut dom = TestDom::new();
    *dom.1.pattern_matcher.borrow_mut() = Some(Rc::new(|pending: &PendingPattern| {
        if pending.pattern == "INVALID" {
            PatternOutcome::InvalidPattern("bad syntax".to_owned())
        } else if pending.subjects.iter().all(|s| *s == pending.pattern) {
            PatternOutcome::Matched
        } else {
            PatternOutcome::Mismatched
        }
    }));

    let (form, input, valid_entry, disabled) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let form = cx.create_element(doc, QualName::html("form"));
        let input = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(input, "pattern", "ok");
        cx.set_input_value(input, "nope").unwrap();
        let valid_entry = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(valid_entry, "pattern", "yes");
        cx.set_input_value(valid_entry, "no").unwrap();
        let disabled = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(disabled, "pattern", "ok");
        cx.set_attribute(disabled, "disabled", "");
        cx.set_input_value(disabled, "nope").unwrap();
        cx.append_child(form, input).unwrap();
        cx.append_child(form, valid_entry).unwrap();
        cx.append_child(form, disabled).unwrap();
        (
            Rc::new(cx.root(form)),
            Rc::new(cx.root(input)),
            Rc::new(cx.root(valid_entry)),
            Rc::new(cx.root(disabled)),
        )
    });

    // `ValidityState.patternMismatch` evaluates once with `compile = true`, then caches.
    let state = validity_object(&mut dom, &input, "HTMLInputElement");
    assert!(flag(&mut dom, &state, "patternMismatch"));
    assert!(flag(&mut dom, &state, "patternMismatch"));
    assert_eq!(
        *dom.1.pattern_log.borrow(),
        vec![PendingPattern {
            pattern: "ok".to_owned(),
            subjects: vec!["nope".to_owned()],
            compile: true,
        }]
    );

    // Changing the value reuses the compiled regexp (`compile = false`) via `ValidityState.valid`.
    dom.1.pattern_log.borrow_mut().clear();
    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "ok").unwrap());
    assert!(flag(&mut dom, &state, "valid"));
    assert_eq!(
        *dom.1.pattern_log.borrow(),
        vec![PendingPattern {
            pattern: "ok".to_owned(),
            subjects: vec!["ok".to_owned()],
            compile: false,
        }]
    );

    // Disabled input skips the hook for `validationMessage` and `checkValidity()`.
    dom.1.pattern_log.borrow_mut().clear();
    assert!(matches!(
        get(&mut dom, &disabled, "HTMLInputElement", "validationMessage"),
        Ret::Str(msg) if msg.to_str().is_empty()
    ));
    let (disabled_ok, _) = call_on(
        &mut dom,
        This::Node(disabled.clone()),
        "HTMLInputElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(disabled_ok, Ok(Ret::Bool(true))));
    assert!(dom.1.pattern_log.borrow().is_empty());

    // Enabled input evaluates `pattern` on `validationMessage`.
    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "bad").unwrap());
    assert!(matches!(
        get(&mut dom, &input, "HTMLInputElement", "validationMessage"),
        Ret::Str(msg) if msg.to_str() == "Please match the requested format."
    ));
    assert_eq!(dom.1.pattern_log.borrow().len(), 1);

    // Enabled input evaluates `pattern` on `checkValidity()` when dirty and dispatches `invalid`.
    listen_invalid(&mut dom, &input, 10);
    listen_invalid(&mut dom, &valid_entry, 11);
    dom.1.pattern_log.borrow_mut().clear();
    dom.1.log.borrow_mut().clear();
    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "still-bad").unwrap());
    let (input_ok, _) = call_on(
        &mut dom,
        This::Node(input.clone()),
        "HTMLInputElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(input_ok, Ok(Ret::Bool(false))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 1);
    assert_eq!(dom.1.log.borrow().len(), 1);

    // `form.checkValidity()` evaluates pending candidate controls (skipping disabled).
    dom.1.pattern_log.borrow_mut().clear();
    dom.1.log.borrow_mut().clear();
    let (form_ok, _) = call_on(
        &mut dom,
        This::Node(form),
        "HTMLFormElement",
        "checkValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(form_ok, Ok(Ret::Bool(false))));
    assert_eq!(
        *dom.1.pattern_log.borrow(),
        vec![PendingPattern {
            pattern: "yes".to_owned(),
            subjects: vec!["no".to_owned()],
            compile: true,
        }]
    );
    let ids: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(ids, vec![10, 11]);

    // `InvalidPattern` treats the control as valid and logs one console error until `pattern` changes.
    dom.1.pattern_log.borrow_mut().clear();
    let _ = dom.0.borrow().take_console_notes();
    dom.mutate(|cx| cx.set_attribute(input.get(cx.gc), "pattern", "INVALID"));
    assert!(!flag(&mut dom, &state, "patternMismatch"));
    assert!(flag(&mut dom, &state, "valid"));
    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "another").unwrap());
    assert!(!flag(&mut dom, &state, "patternMismatch"));
    assert_eq!(dom.1.pattern_log.borrow().len(), 1);
    let notes = dom.0.borrow().take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, ConsoleSource::JavaScript);
    assert_eq!(notes[0].level, ConsoleLevel::Error);
    assert_eq!(
        notes[0].text,
        "Pattern attribute value INVALID is not a valid regular expression: bad syntax"
    );
}

#[test]
fn selector_queries_flush_pending_patterns_only_for_validity_selectors() {
    let mut dom = TestDom::new();
    *dom.1.pattern_matcher.borrow_mut() = Some(Rc::new(|pending: &PendingPattern| {
        if pending.subjects.iter().all(|s| *s == pending.pattern) {
            PatternOutcome::Matched
        } else {
            PatternOutcome::Mismatched
        }
    }));

    let (doc, form, input) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let form = cx.create_element(doc, QualName::html("form"));
        let input = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(input, "pattern", "ok");
        cx.set_input_value(input, "nope").unwrap();
        cx.append_child(form, input).unwrap();
        cx.append_child(doc, form).unwrap();
        (
            Rc::new(cx.root(doc)),
            Rc::new(cx.root(form)),
            Rc::new(cx.root(input)),
        )
    });

    // Non-validity selectors keep the single-operation fast path and do not invoke the pattern hook.
    for selector in ["input", "[pattern]", ":in-range"] {
        let ops_before = dom.1.operations.get();
        let _ = call_on(
            &mut dom,
            This::Node(input.clone()),
            "Element",
            "matches",
            MemberKind::Method,
            &[Arg::Str(selector)],
        );
        assert_eq!(
            dom.1.operations.get(),
            ops_before + 1,
            "selector={selector}"
        );
    }
    let ops_before = dom.1.operations.get();
    let _ = call_on(
        &mut dom,
        This::Node(doc.clone()),
        "Document",
        "querySelector",
        MemberKind::Method,
        &[Arg::Str("input")],
    );
    assert_eq!(dom.1.operations.get(), ops_before + 1);
    assert!(dom.1.pattern_log.borrow().is_empty());

    // Validity selectors flush queued patterns before matching.
    let (matched, _) = call_on(
        &mut dom,
        This::Node(input.clone()),
        "Element",
        "matches",
        MemberKind::Method,
        &[Arg::Str(":not(:valid)")],
    );
    assert!(matches!(matched, Ok(Ret::Bool(true))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 1);

    // `closest`, `querySelector`, and `querySelectorAll` each flush after a value change.
    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "ok").unwrap());
    let (closest_valid, _) = call_on(
        &mut dom,
        This::Node(input.clone()),
        "Element",
        "closest",
        MemberKind::Method,
        &[Arg::Str("form:valid")],
    );
    assert!(matches!(closest_valid, Ok(Ret::Node(_))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 2);

    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "bad").unwrap());
    let (queried, _) = call_on(
        &mut dom,
        This::Node(doc.clone()),
        "Document",
        "querySelector",
        MemberKind::Method,
        &[Arg::Str("input:invalid")],
    );
    assert!(matches!(queried, Ok(Ret::Node(_))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 3);

    dom.mutate(|cx| cx.set_input_value(input.get(cx.gc), "ok").unwrap());
    let (all, _) = call_on(
        &mut dom,
        This::Node(form),
        "Element",
        "querySelectorAll",
        MemberKind::Method,
        &[Arg::Str("input:valid")],
    );
    let list = match all {
        Ok(Ret::Object(obj)) => obj,
        other => panic!("expected NodeList, got {other:?}"),
    };
    dom.read(|cx| match list.get(cx.gc) {
        ObjectRef::NodeList(list) => assert_eq!(cx.node_list_length(list), 1),
        _ => panic!("expected NodeList"),
    });
    assert_eq!(dom.1.pattern_log.borrow().len(), 4);

    // `:user-invalid` / `:user-valid` queries also flush queued patterns.
    dom.mutate(|cx| {
        let node = input.get(cx.gc);
        cx.set_user_validity(node, true);
        cx.set_input_value(node, "bad").unwrap();
    });
    let (user_invalid, _) = call_on(
        &mut dom,
        This::Node(input),
        "Element",
        "matches",
        MemberKind::Method,
        &[Arg::Str(":user-invalid")],
    );
    assert!(matches!(user_invalid, Ok(Ret::Bool(true))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 5);
}

fn listen_event(dom: &mut TestDom, node: &Rc<NodeRoot>, event_name: &'static str, callback: u64) {
    let (result, _) = call_on(
        dom,
        This::Node(node.clone()),
        "EventTarget",
        "addEventListener",
        MemberKind::Method,
        &[
            Arg::Str(event_name),
            Arg::Callback(callback),
            Arg::Undefined,
        ],
    );
    assert!(result.is_ok());
}

fn attach_focused_window(
    dom: &mut TestDom,
    document: &Rc<NodeRoot>,
) -> elise::Persistent<dom::Window> {
    dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        let window = cx.create_window(doc);
        if cx.document_page(doc).is_none() {
            let p = cx.create_page(None, false, false);
            cx.set_frame_document(cx.create_frame(Some(p)), doc);
        }
        cx.set_page_focused(window, true);
        cx.set_focused_frame(doc, doc);
        elise::Persistent::new(cx.gc, window)
    })
}

fn give_box(dom: &TestDom, node: &Rc<NodeRoot>) {
    let node_id = id(dom, node);
    fake(dom, |f| {
        f.boxes.insert(node_id, block_box(node_id));
    });
}

#[test]
fn report_validity_focuses_scrolls_and_logs_unfocusable() {
    let (mut dom, nodes, layout_log) = page(false, &["form"]);
    let [document, _, _, form] = nodes.as_slice() else {
        unreachable!()
    };
    let _window = attach_focused_window(&mut dom, document);
    let canceled = append(&mut dom, form, "input");
    let hidden_req = append(&mut dom, form, "input");
    let vis_hidden = append(&mut dom, form, "input");
    let first_ok = append(&mut dom, form, "input");
    let second_ok = append(&mut dom, form, "input");
    let pat = append(&mut dom, form, "input");
    let fieldset = append(&mut dom, form, "fieldset");
    dom.mutate(|cx| {
        for input in [&canceled, &hidden_req, &vis_hidden, &first_ok, &second_ok] {
            cx.set_attribute(input.get(cx.gc), "required", "");
        }
        cx.set_attribute(hidden_req.get(cx.gc), "name", "secret");
        cx.set_attribute(vis_hidden.get(cx.gc), "name", "ghost");
        cx.set_attribute(pat.get(cx.gc), "pattern", "ok");
        cx.set_input_value(pat.get(cx.gc), "bad").unwrap();
        cx.set_custom_validity(fieldset.get(cx.gc), "ignored");
    });
    give_box(&dom, &canceled);
    give_box(&dom, &vis_hidden);
    let vis_id = id(&dom, &vis_hidden);
    fake(&dom, |f| f.hidden.push(vis_id));
    give_box(&dom, &first_ok);
    give_box(&dom, &second_ok);
    give_box(&dom, &pat);
    *dom.1.pattern_matcher.borrow_mut() = Some(Rc::new(|pending: &PendingPattern| {
        if pending.subjects == ["ok"] {
            PatternOutcome::Matched
        } else {
            PatternOutcome::Mismatched
        }
    }));

    dom.1.actions.borrow_mut().insert(1, Action::Cancel);
    listen_invalid(&mut dom, &canceled, 1);
    listen_invalid(&mut dom, &hidden_req, 2);
    listen_invalid(&mut dom, &vis_hidden, 3);
    listen_invalid(&mut dom, &first_ok, 4);
    listen_invalid(&mut dom, &second_ok, 5);
    listen_invalid(&mut dom, &pat, 6);

    let (ok, _) = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(ok, Ok(Ret::Bool(false))));
    assert_eq!(dom.1.pattern_log.borrow().len(), 1);
    let fired: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(fired, vec![1, 2, 3, 4, 5, 6]);
    dom.read(|cx| {
        let focused = cx.focused_element(document.get(cx.gc)).expect("focused");
        assert!(Gc::ptr_eq(focused, first_ok.get(cx.gc)));
        // `reportValidity()` alone does not set HTML user validity.
        assert!(!cx.user_validity(first_ok.get(cx.gc)));
    });
    let first_scroll = format!("into view {} CenterIfNeeded", id(&dom, &first_ok).get());
    assert!(
        layout_log
            .borrow()
            .iter()
            .any(|entry| entry.starts_with(&first_scroll))
    );
    let notes = dom.0.borrow().take_console_notes();
    let texts: Vec<&str> = notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "An invalid form control with name='secret' is not focusable.",
            "An invalid form control with name='ghost' is not focusable.",
        ]
    );
    assert!(notes.iter().all(|n| n.level == ConsoleLevel::Error));
    assert!(notes.iter().all(|n| n.source == ConsoleSource::Other));

    // Calling `reportValidity()` on an already-focused invalid control still scrolls it into view.
    layout_log.borrow_mut().clear();
    let (single_ok, _) = call_on(
        &mut dom,
        This::Node(first_ok.clone()),
        "HTMLInputElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(single_ok, Ok(Ret::Bool(false))));
    assert!(
        layout_log
            .borrow()
            .iter()
            .any(|entry| entry.starts_with(&first_scroll))
    );

    // Canceling `invalid` or detaching the control suppresses reporting and console notes.
    dom.1.actions.borrow_mut().insert(2, Action::Cancel);
    let _ = call_on(
        &mut dom,
        This::Node(hidden_req.clone()),
        "HTMLInputElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(dom.0.borrow().take_console_notes().is_empty());
    dom.1.actions.borrow_mut().remove(&2);
    dom.mutate(|cx| cx.remove(hidden_req.get(cx.gc)));
    let _ = call_on(
        &mut dom,
        This::Node(hidden_req),
        "HTMLInputElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(dom.0.borrow().take_console_notes().is_empty());

    // Non-candidate fieldset and valid input return `true`.
    let (fs_ok, _) = call_on(
        &mut dom,
        This::Node(fieldset),
        "HTMLFieldSetElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(fs_ok, Ok(Ret::Bool(true))));
    dom.mutate(|cx| cx.set_input_value(first_ok.get(cx.gc), "ok").unwrap());
    let (valid_ok, _) = call_on(
        &mut dom,
        This::Node(first_ok),
        "HTMLInputElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(valid_ok, Ok(Ret::Bool(true))));
}

#[test]
fn submit_form_validates_unless_bypassed_and_marks_user_valid() {
    let (mut dom, nodes, _) = page(false, &["form"]);
    let [document, _, _, form] = nodes.as_slice() else {
        unreachable!()
    };
    let _window = attach_focused_window(&mut dom, document);
    let req = append(&mut dom, form, "input");
    let bypass = append(&mut dom, form, "button");
    let checkbox = append(&mut dom, form, "input");
    let radio_a = append(&mut dom, form, "input");
    let radio_b = append(&mut dom, form, "input");
    dom.mutate(|cx| {
        cx.set_attribute(req.get(cx.gc), "required", "");
        cx.set_attribute(bypass.get(cx.gc), "type", "submit");
        cx.set_attribute(bypass.get(cx.gc), "formnovalidate", "");
        cx.set_attribute(checkbox.get(cx.gc), "type", "checkbox");
        cx.set_attribute(radio_a.get(cx.gc), "type", "radio");
        cx.set_attribute(radio_a.get(cx.gc), "name", "grp");
        cx.set_attribute(radio_b.get(cx.gc), "type", "radio");
        cx.set_attribute(radio_b.get(cx.gc), "name", "grp");
    });
    give_box(&dom, &req);
    listen_invalid(&mut dom, &req, 10);
    listen_event(&mut dom, form, "submit", 20);
    dom.1.actions.borrow_mut().insert(20, Action::Cancel);

    // Invalid `requestSubmit()` blocks `submit`, focuses `req`, and marks controls user-valid.
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "requestSubmit",
        MemberKind::Method,
        &[],
    );
    let fired: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(fired, vec![10]);
    dom.read(|cx| {
        assert!(cx.user_validity(req.get(cx.gc)));
        assert!(cx.user_validity(checkbox.get(cx.gc)));
        assert!(!cx.form_firing_submission_events(form.get(cx.gc)));
        let focused = cx.focused_element(document.get(cx.gc)).expect("focused");
        assert!(Gc::ptr_eq(focused, req.get(cx.gc)));
    });

    // `reset()` clears user validity.
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "reset",
        MemberKind::Method,
        &[],
    );
    dom.read(|cx| assert!(!cx.user_validity(req.get(cx.gc))));

    // Bypass 1: `formnovalidate` on submitter.
    dom.1.log.borrow_mut().clear();
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "requestSubmit",
        MemberKind::Method,
        &[Arg::Node(bypass.clone())],
    );
    let fired: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(fired, vec![20]);
    dom.read(|cx| assert!(!cx.user_validity(req.get(cx.gc))));

    // Bypass 2: `novalidate` on `<form>`.
    dom.1.log.borrow_mut().clear();
    dom.mutate(|cx| cx.set_attribute(form.get(cx.gc), "novalidate", ""));
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "requestSubmit",
        MemberKind::Method,
        &[],
    );
    let fired: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(fired, vec![20]);
    dom.read(|cx| assert!(!cx.user_validity(req.get(cx.gc))));
    // `form.reportValidity()` still validates even when `novalidate` is present.
    dom.1.log.borrow_mut().clear();
    let (report_ok, _) = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "reportValidity",
        MemberKind::Method,
        &[],
    );
    assert!(matches!(report_ok, Ok(Ret::Bool(false))));
    dom.mutate(|cx| cx.remove_attribute(form.get(cx.gc), "novalidate"));

    // Bypass 3: `form.submit()`.
    dom.1.log.borrow_mut().clear();
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "submit",
        MemberKind::Method,
        &[],
    );
    assert!(dom.1.log.borrow().is_empty());
    dom.read(|cx| assert!(!cx.user_validity(req.get(cx.gc))));

    // Activating a checkbox marks it user-valid; clicking a radio marks only that radio, not its sibling.
    let _ = call_on(
        &mut dom,
        This::Node(checkbox.clone()),
        "HTMLElement",
        "click",
        MemberKind::Method,
        &[],
    );
    let _ = call_on(
        &mut dom,
        This::Node(radio_a.clone()),
        "HTMLElement",
        "click",
        MemberKind::Method,
        &[],
    );
    dom.read(|cx| {
        assert!(cx.user_validity(checkbox.get(cx.gc)));
        assert!(cx.user_validity(radio_a.get(cx.gc)));
        assert!(!cx.user_validity(radio_b.get(cx.gc)));
    });

    // Valid `requestSubmit()` marks listed controls user-valid and dispatches `submit`.
    dom.1.log.borrow_mut().clear();
    dom.mutate(|cx| cx.set_input_value(req.get(cx.gc), "ready").unwrap());
    let _ = call_on(
        &mut dom,
        This::Node(form.clone()),
        "HTMLFormElement",
        "requestSubmit",
        MemberKind::Method,
        &[],
    );
    let fired: Vec<u64> = dom.1.log.borrow().iter().map(|c| c.callback).collect();
    assert_eq!(fired, vec![20]);
    dom.read(|cx| {
        assert!(cx.user_validity(req.get(cx.gc)));
        assert!(cx.user_validity(radio_b.get(cx.gc)));
    });
}
