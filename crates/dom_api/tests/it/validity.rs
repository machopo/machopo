//! `ValidityState` and constraint validation members invoked through
//! `dom_api`'s typed member paths (`TestFront`).

use std::rc::Rc;

use dom::{NodeRoot, ObjectRef, ObjectRoot, QualName};
use dom_api::{ApiError, MemberKind};
use elise::Gc;

use crate::{Arg, Ret, TestDom, This, call_on, get};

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
