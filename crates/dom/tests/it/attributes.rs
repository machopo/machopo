//! Attributes: setting, getting and removing by qualified name and by
//! namespace, their order, a change keeping the prefix, and values
//! interned.

use dom::{DomString, InputKind, QualName, names};

const XLINK: &str = "http://www.w3.org/1999/xlink";

fn xlink(prefix: &'static str, local: &'static str) -> QualName<'static> {
    QualName {
        namespace: Some(XLINK),
        prefix: Some(prefix),
        local,
    }
}

#[test]
fn attributes_set_by_name_are_found_by_name_and_in_the_null_namespace() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let div = cx.create_element(doc, QualName::html("div"));
        assert_eq!(cx.attribute_count(div), 0);
        assert_eq!(cx.get_attribute(div, "id"), None);
        cx.set_attribute(div, "id", "main");
        cx.set_attribute(div, "class", "a b");
        assert_eq!(cx.get_attribute(div, "id").unwrap(), "main");
        assert_eq!(cx.get_attribute_ns(div, None, "class").unwrap(), "a b");
        assert_eq!(cx.get_attribute_ns(div, Some(""), "class").unwrap(), "a b");
        assert_eq!(cx.get_attribute_ns(div, Some(XLINK), "class"), None);
        // No case folding here: the API lowercases in an HTML document.
        assert_eq!(cx.get_attribute(div, "ID"), None);
        // Setting again changes the value in place.
        cx.set_attribute(div, "id", "other");
        assert_eq!(cx.attribute_count(div), 2);
        let first = cx.attribute_at(div, 0).unwrap();
        assert_eq!(names::get(first.name.local), "id");
        assert_eq!(first.name.namespace, names::NONE);
        assert_eq!(first.value, "other");
        assert_eq!(cx.attribute_at(div, 1).unwrap().value, "a b");
        assert_eq!(cx.attribute_at(div, 2), None);
    });
}

#[test]
fn namespaced_attributes_keep_their_prefix_and_are_found_both_ways() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let a = cx.create_element(doc, QualName::html("a"));
        cx.set_attribute_ns(a, xlink("xl", "href"), "#one");
        cx.set_attribute(a, "href", "plain");
        assert_eq!(cx.attribute_count(a), 2);
        assert_eq!(cx.get_attribute_ns(a, Some(XLINK), "href").unwrap(), "#one");
        assert_eq!(cx.get_attribute_ns(a, None, "href").unwrap(), "plain");
        // By qualified name: the prefix, a colon and the local name.
        assert_eq!(cx.get_attribute(a, "xl:href").unwrap(), "#one");
        assert_eq!(cx.get_attribute(a, "href").unwrap(), "plain");
        assert_eq!(cx.get_attribute(a, "other:href"), None);
        assert_eq!(cx.get_attribute(a, "xl:other"), None);
        // Setting it again with another prefix changes the value, not the
        // prefix.
        cx.set_attribute_ns(a, xlink("other", "href"), "#two");
        assert_eq!(cx.attribute_count(a), 2);
        let attribute = cx.attribute_at(a, 0).unwrap();
        assert_eq!(names::get(attribute.name.prefix), "xl");
        assert_eq!(attribute.name.namespace, names::XLINK_NAMESPACE);
        assert_eq!(attribute.value, "#two");
        // `setAttribute` with the qualified name finds it too.
        cx.set_attribute(a, "xl:href", "#three");
        assert_eq!(cx.attribute_count(a), 2);
        assert_eq!(
            cx.get_attribute_ns(a, Some(XLINK), "href").unwrap(),
            "#three"
        );
    });
}

#[test]
fn removed_attributes_are_gone_and_give_their_value() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let div = cx.create_element(doc, QualName::html("div"));
        cx.set_attribute(div, "a", "1");
        cx.set_attribute_ns(div, xlink("x", "b"), "2");
        cx.set_attribute(div, "c", "3");
        assert_eq!(cx.remove_attribute(div, "a").unwrap(), "1");
        assert_eq!(cx.remove_attribute(div, "a"), None);
        assert_eq!(cx.remove_attribute_ns(div, Some(XLINK), "b").unwrap(), "2");
        assert_eq!(cx.remove_attribute_ns(div, Some(XLINK), "b"), None);
        assert_eq!(cx.remove_attribute_ns(div, None, "nothing"), None);
        assert_eq!(cx.attribute_count(div), 1);
        assert_eq!(cx.attribute_at(div, 0).unwrap().value, "3");
        assert_eq!(cx.remove_attribute(div, "c").unwrap(), "3");
        assert_eq!(cx.attribute_count(div), 0);
        // An element with no attributes yet.
        let empty = cx.create_element(doc, QualName::html("p"));
        assert_eq!(cx.remove_attribute(empty, "a"), None);
    });
}

/// Equal values are one string, on any element (an engine finds its own
/// string of a value by its address).
#[test]
fn equal_attribute_values_are_one_string() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let [a, b] = ["a", "b"].map(|name| cx.create_element(doc, QualName::html(name)));
        cx.set_attribute(a, "class", "item");
        cx.set_attribute(b, "class", "item");
        cx.set_attribute(b, "title", "item");
        cx.set_attribute(b, "id", "other");
        let one = cx.get_attribute(a, "class").unwrap();
        assert!(DomString::ptr_eq(
            &one,
            &cx.get_attribute(b, "class").unwrap()
        ));
        assert!(DomString::ptr_eq(
            &one,
            &cx.get_attribute(b, "title").unwrap()
        ));
        assert!(!DomString::ptr_eq(
            &one,
            &cx.get_attribute(b, "id").unwrap()
        ));
        // A change interns too.
        cx.set_attribute(b, "id", "item");
        assert!(DomString::ptr_eq(&one, &cx.get_attribute(b, "id").unwrap()));
    });
    assert_eq!(dom.interned_values(), 2);
}

#[test]
#[should_panic(expected = "only an element has attributes")]
fn only_elements_have_attributes() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let text = cx.create_text(doc, "t");
        cx.set_attribute(text, "a", "b");
    });
}

/// An element the parser's fast path makes with its attributes is the one
/// set one by one makes: the same attributes in order, and what their
/// change steps do (an id, classes, the subtree's bloom filter, an event
/// handler, an input's type, checkedness and value). The input is made of
/// its type, not a text input changed to it.
#[test]
fn an_element_made_with_its_attributes_is_one_given_them_one_by_one() {
    use dom::{InputKind, TargetRef};

    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = cx.create_element(doc, QualName::html("html"));
        cx.insert(doc, html, None);
        let id = names::intern("id");
        let made = |local: &str, attributes: &[(&str, &str)]| {
            let numbered: Vec<_> = attributes
                .iter()
                .map(|&(name, value)| (names::intern(name), value))
                .collect();
            let before = dom::input_type_changes_for_testing().expect("a debug build");
            let element =
                cx.create_html_element_with_attributes(doc, names::intern(local), &numbered);
            let changes = dom::input_type_changes_for_testing().unwrap() - before;
            let one_by_one = cx.create_element(doc, QualName::html(local));
            for &(name, value) in attributes {
                cx.set_attribute(one_by_one, name, value);
            }
            (element, one_by_one, changes)
        };
        let div_attributes = [
            ("id", "x"),
            ("class", "a  b"),
            ("onclick", "f()"),
            ("data-n", "1"),
        ];
        let (div, other, changes) = made("div", &div_attributes);
        assert_eq!(changes, 0);
        assert_eq!(cx.attribute_count(div), 4);
        for index in 0..4 {
            assert_eq!(cx.attribute_at(div, index), cx.attribute_at(other, index));
        }
        assert_eq!(cx.attribute_at(div, 0).unwrap().name.local, id);
        assert_eq!(cx.class_names(div), cx.class_names(other));
        assert_eq!(cx.class_names(div).len(), 2);
        assert_eq!(cx.subtree_bloom(div), cx.subtree_bloom(other));
        assert!(
            cx.event_handler(TargetRef::Node(div), names::event::CLICK)
                .is_some()
        );
        cx.insert(html, div, None);
        assert!(
            cx.element_by_id(doc, "x")
                .is_some_and(|found| elise::Gc::ptr_eq(found, div))
        );

        let input_attributes = [("checked", ""), ("type", "checkbox"), ("value", "v")];
        let (input, other, changes) = made("input", &input_attributes);
        assert_eq!(changes, 0, "made a checkbox");
        assert_eq!(cx.input_kind(input), Some(InputKind::Checkbox));
        assert_eq!(cx.input_kind(other), Some(InputKind::Checkbox));
        assert!(cx.checkedness(input) && cx.checkedness(other));
        assert_eq!(cx.input_value(input), cx.input_value(other));
        assert_eq!(cx.input_value(input), "v");
        // The one given its type after it was made changed to it.
        let before = dom::input_type_changes_for_testing().unwrap();
        let later = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(later, "type", "checkbox");
        assert_eq!(dom::input_type_changes_for_testing().unwrap() - before, 1);

        let (radio, _, _) = made("input", &[("type", "Radio"), ("name", "r")]);
        assert_eq!(cx.input_kind(radio), Some(InputKind::Radio));
        let (plain, _, _) = made("input", &[("value", "w")]);
        assert_eq!(cx.input_kind(plain), Some(InputKind::Text));
        assert_eq!(cx.input_value(plain), "w");
        let (empty, _, _) = made("span", &[]);
        assert_eq!(cx.attribute_count(empty), 0);
    });
}

/// An input is made with its type and state and no form association: it
/// has one from when it has a form owner or its labels are asked for. Its
/// type, checkedness, value and selection need none.
#[test]
fn an_input_has_no_form_association_until_it_needs_one() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let body = cx.create_element(doc, QualName::html("body"));
        cx.append_child(doc, body).unwrap();
        let associated = |element| cx.has_form_association_for_testing(element);
        let local = |name| names::intern(name);
        let parsed = cx.create_html_element_with_attributes(
            doc,
            local("input"),
            &[(local("type"), "checkbox"), (local("checked"), "")],
        );
        let made = cx.create_element(doc, QualName::html("input"));
        for input in [parsed, made] {
            assert!(!associated(input));
            cx.append_child(body, input).unwrap();
            assert!(!associated(input), "inserted in no form");
            assert!(cx.form_owner(input).is_none());
        }
        assert_eq!(cx.input_kind(parsed), Some(InputKind::Checkbox));
        assert!(cx.checkedness(parsed));
        cx.set_checked(parsed, false);
        assert!(!cx.checkedness(parsed));
        assert_eq!(cx.input_kind(made), Some(InputKind::Text));
        cx.set_input_value(made, "typed").unwrap();
        assert_eq!(cx.input_value(made), "typed");
        cx.set_attribute(made, "type", "radio");
        assert_eq!(cx.input_kind(made), Some(InputKind::Radio));
        let copy = cx.clone_node(parsed, None, false);
        assert_eq!(cx.input_kind(copy), Some(InputKind::Checkbox));
        assert!(!associated(parsed) && !associated(made) && !associated(copy));
        // Its labels asked for; a form owner.
        assert!(cx.labels(made).is_some());
        assert!(associated(made));
        let form = cx.create_element(doc, QualName::html("form"));
        cx.append_child(body, form).unwrap();
        cx.append_child(form, parsed).unwrap();
        assert!(
            cx.form_owner(parsed)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, form))
        );
        assert!(associated(parsed));
        // With the association as without: its type and state where they were.
        assert_eq!(cx.input_kind(parsed), Some(InputKind::Checkbox));
        assert_eq!(cx.input_kind(made), Some(InputKind::Radio));
        assert_eq!(cx.input_value(made), "typed");
        // Another element has neither.
        let div = cx.create_element(doc, QualName::html("div"));
        assert!(!associated(div));
        assert_eq!(cx.input_kind(div), None);
    });
}

#[test]
fn inline_connected_form_insert_and_remove_preserve_owners_and_form_attr() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let body = cx.create_element(doc, QualName::html("body"));
        cx.append_child(doc, body).unwrap();

        // Mark `FORMS_SEEN` via a connected `<form>` (without any `form="..."`
        // attribute, radios, selects, or patterns so the inline connected
        // walk runs).
        let outer_form = cx.create_element(doc, QualName::html("form"));
        cx.append_child(body, outer_form).unwrap();

        // 1. Fresh subtree inserted outside any form keeps `owner == None` and
        // does not allocate a `FormAssociation`.
        let list = cx.create_element(doc, QualName::html("ul"));
        let free_input = cx.create_element(doc, QualName::html("input"));
        cx.append_child(list, free_input).unwrap();
        cx.append_child(body, list).unwrap();
        assert!(cx.form_owner(free_input).is_none());
        assert!(!cx.has_form_association_for_testing(free_input));

        // 2. Subtree containing a shadow host (before any inner `<form>` so
        // `above` is active) and a nested `<form>` inserted into `outer_form`:
        // light-DOM controls bind to their nearest form while controls inside
        // the host's shadow tree keep `owner == None`.
        let wrapper = cx.create_element(doc, QualName::html("div"));
        let outer_input = cx.create_element(doc, QualName::html("input"));
        let inner_form = cx.create_element(doc, QualName::html("form"));
        let inner_input = cx.create_element(doc, QualName::html("input"));
        let host = cx.create_element(doc, QualName::html("div"));
        let shadow = cx.attach_shadow(
            host,
            dom::ShadowRootInit {
                mode: dom::ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: dom::SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        let shadow_input = cx.create_element(doc, QualName::html("input"));
        cx.append_child(shadow, shadow_input).unwrap();
        cx.append_child(inner_form, inner_input).unwrap();
        cx.append_child(wrapper, host).unwrap();
        cx.append_child(wrapper, outer_input).unwrap();
        cx.append_child(wrapper, inner_form).unwrap();
        cx.append_child(outer_form, wrapper).unwrap();

        assert!(
            cx.form_owner(outer_input)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, outer_form))
        );
        assert!(
            cx.form_owner(inner_input)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, inner_form))
        );
        assert!(
            cx.form_owner(shadow_input).is_none(),
            "shadow tree descendant must not inherit light-DOM form owner"
        );

        // 3. Removing `wrapper` from `outer_form` clears `outer_input`'s
        // owner while keeping `inner_input` bound to `inner_form`.
        cx.remove(wrapper);
        assert!(cx.form_owner(outer_input).is_none());
        assert!(
            cx.form_owner(inner_input)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, inner_form))
        );

        // 4. Parser-associated outside control loses its owner when its
        // `<form>` is removed via the inline connected removal path.
        let outside = cx.create_element(doc, QualName::html("input"));
        cx.set_parser_form_owner(outside, outer_form);
        cx.append_child(body, outside).unwrap();
        assert!(
            cx.form_owner(outside)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, outer_form))
        );
        cx.remove(outer_form);
        assert!(cx.form_owner(outside).is_none());

        // 5. Setting a `form="..."` attribute activates `FORM_ATTR_SEEN` and
        // binds to a forward-declared `<form id="target">` inside the same
        // inserted subtree, and updates when `id` changes.
        let frag_wrap = cx.create_element(doc, QualName::html("section"));
        let by_attr = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(by_attr, "form", "target");
        let target_form = cx.create_element(doc, QualName::html("form"));
        cx.set_attribute(target_form, "id", "target");
        cx.append_child(frag_wrap, by_attr).unwrap();
        cx.append_child(frag_wrap, target_form).unwrap();
        cx.append_child(body, frag_wrap).unwrap();
        assert!(
            cx.form_owner(by_attr)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, target_form))
        );
        cx.remove_attribute(target_form, "id");
        assert!(cx.form_owner(by_attr).is_none());

        // 6. Removing `form="..."` clears `has_connected_attributed`; a
        // shadow-tree element with `form="..."` inside a newly connected host
        // still resolves against its shadow root's `<form id="sform">`.
        cx.remove_attribute(by_attr, "form");
        let shost = cx.create_element(doc, QualName::html("div"));
        let sroot = cx.attach_shadow(
            shost,
            dom::ShadowRootInit {
                mode: dom::ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: dom::SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        let sform = cx.create_element(doc, QualName::html("form"));
        cx.set_attribute(sform, "id", "sform");
        let sinput = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(sinput, "form", "sform");
        cx.append_child(sroot, sform).unwrap();
        cx.append_child(sroot, sinput).unwrap();
        assert!(cx.form_owner(sinput).is_none());
        cx.append_child(body, shost).unwrap();
        assert!(
            cx.form_owner(sinput)
                .is_some_and(|owner| elise::Gc::ptr_eq(owner, sform))
        );
        cx.remove(shost);
        assert!(cx.form_owner(sinput).is_none());
    });
}

#[test]
fn inline_connected_form_handles_all_form_features_after_detached_form_attr() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let body = cx.create_element(doc, QualName::html("body"));
        cx.append_child(doc, body).unwrap();

        // Simulate library startup feature-detection: detached elements set
        // FORMS_SEEN, FIELDSETS_SEEN, RADIOS_SEEN, SELECTS_SEEN, DATALISTS_SEEN,
        // PATTERNS_SEEN, and FORM_ATTR_SEEN, without keeping any connected
        // element with a `form` attribute.
        let _d_form = cx.create_element(doc, QualName::html("form"));
        let _d_fieldset = cx.create_element(doc, QualName::html("fieldset"));
        let d_radio = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(d_radio, "type", "radio");
        let _d_select = cx.create_element(doc, QualName::html("select"));
        let _d_datalist = cx.create_element(doc, QualName::html("datalist"));
        let d_pattern = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(d_pattern, "pattern", "[a-z]+");
        let d_attr = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(d_attr, "form", "ghost");

        // 1. Radio insertion unchecks an existing checked radio in the same
        // group, and removal updates radio validity for remaining radios.
        let r1 = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(r1, "type", "radio");
        cx.set_attribute(r1, "name", "grp");
        cx.set_attribute(r1, "required", "");
        cx.set_attribute(r1, "checked", "");
        cx.append_child(body, r1).unwrap();
        assert!(cx.checkedness(r1));
        assert!(cx.validity_valid(r1));

        let r2_wrap = cx.create_element(doc, QualName::html("div"));
        let r2 = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(r2, "type", "radio");
        cx.set_attribute(r2, "name", "grp");
        cx.set_attribute(r2, "checked", "");
        cx.append_child(r2_wrap, r2).unwrap();
        cx.append_child(body, r2_wrap).unwrap();
        assert!(
            !cx.checkedness(r1),
            "newly connected checked radio must uncheck prior checked radio"
        );
        assert!(cx.checkedness(r2));
        assert!(cx.validity_valid(r1));

        // Removing `r2_wrap` leaves `r1` unchecked and required -> cached
        // validity must be invalidated.
        cx.remove(r2_wrap);
        assert!(
            !cx.validity_valid(r1),
            "removing checked radio must invalidate remaining required radio in group"
        );

        // 2. `<select>` option insertion, option text insertion/removal, and
        // option removal work via the inline path.
        let select = cx.create_element(doc, QualName::html("select"));
        cx.set_attribute(select, "required", "");
        cx.append_child(body, select).unwrap();
        let opt1 = cx.create_element(doc, QualName::html("option"));
        cx.append_child(select, opt1).unwrap();
        assert!(cx.option_selectedness(opt1));

        // First `<option>` with empty text is the placeholder label option:
        // inserting/removing text inside `opt1` toggles `select`'s cached
        // `validity_valid` via `option_shown_changed`.
        assert!(!cx.validity_valid(select));
        let opt1_text = cx.create_text(doc, "one");
        cx.append_child(opt1, opt1_text).unwrap();
        assert!(cx.validity_valid(select));
        cx.remove(opt1_text);
        assert!(!cx.validity_valid(select));

        let opt2 = cx.create_element(doc, QualName::html("option"));
        cx.set_attribute(opt2, "selected", "");
        cx.append_child(select, opt2).unwrap();
        assert!(!cx.option_selectedness(opt1));
        assert!(cx.option_selectedness(opt2));

        // Removing `opt2` re-selects `opt1`.
        cx.remove(opt2);
        assert!(cx.option_selectedness(opt1));

        // 3. `<input pattern>` inserted via inline path enqueues pending pattern.
        let pat_wrap = cx.create_element(doc, QualName::html("div"));
        let pat_input = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(pat_input, "pattern", "[0-9]+");
        cx.set_attribute(pat_input, "value", "abc");
        cx.append_child(pat_wrap, pat_input).unwrap();
        let _ = cx.take_pending_pattern_controls(false);
        assert!(!cx.has_pending_patterns());
        cx.append_child(body, pat_wrap).unwrap();
        assert!(
            cx.has_pending_patterns(),
            "inline connected insert must enqueue pending <input pattern>"
        );

        // 4. `<fieldset disabled>` invalidates cached `ancestor_disabled` and
        // notifies ancestor `<fieldset>` validity when listed child enters/leaves.
        let fs = cx.create_element(doc, QualName::html("fieldset"));
        cx.set_attribute(fs, "disabled", "");
        cx.append_child(body, fs).unwrap();
        let ctrl = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(ctrl, "required", "");
        assert!(!cx.is_disabled_form_control(ctrl));
        assert!(!cx.validity_valid(ctrl));
        cx.append_child(fs, ctrl).unwrap();
        assert!(cx.is_disabled_form_control(ctrl));
        assert!(cx.validity_valid(ctrl));
        cx.remove(ctrl);
        assert!(!cx.is_disabled_form_control(ctrl));
        assert!(!cx.validity_valid(ctrl));

        // Ancestor `<fieldset>` style invalidation when a required invalid input
        // is inserted into a connected enabled `<fieldset>`.
        let mut names = dom::StyleNames::default();
        names.states |= dom::AttributeChanges::VALIDITY;
        cx.set_style_names(doc, names);
        let enabled_fs = cx.create_element(doc, QualName::html("fieldset"));
        cx.append_child(body, enabled_fs).unwrap();
        cx.clear_style_flags(enabled_fs);
        let inner = cx.create_element(doc, QualName::html("div"));
        let req = cx.create_element(doc, QualName::html("input"));
        cx.set_attribute(req, "required", "");
        cx.append_child(inner, req).unwrap();
        cx.append_child(enabled_fs, inner).unwrap();
        assert!(
            cx.style_flags(enabled_fs)
                .contains(dom::StyleFlags::ATTRIBUTES_CHANGED),
            "inserting a listed element must notify ancestor <fieldset> validity"
        );
    });
}
