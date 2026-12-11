//! Constraint validation flags, `willValidate`, Chrome English
//! `validationMessage`, lazy aggregate validity caching, and invalidation
//! across attribute, value, selection, radio group, fieldset, and datalist
//! mutations.

use dom::{Dom, QualName, SelectionMode};
use elise::Gc;

fn el<'gc>(cx: &dom::Cx<'_, 'gc>, doc: dom::NodeRef<'gc>, tag: &str) -> dom::NodeRef<'gc> {
    cx.create_element(doc, QualName::html(tag))
}

fn input_of<'gc>(cx: &dom::Cx<'_, 'gc>, doc: dom::NodeRef<'gc>, kind: &str) -> dom::NodeRef<'gc> {
    let input = el(cx, doc, "input");
    cx.set_attribute(input, "type", kind);
    input
}

fn new_doc() -> (Dom, dom::NodeRoot, dom::NodeRoot) {
    let mut dom = Dom::new();
    let (doc, body) = dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let html = el(cx, doc, "html");
        let body = el(cx, doc, "body");
        cx.append_child(doc, html).unwrap();
        cx.append_child(html, body).unwrap();
        (cx.root(doc), cx.root(body))
    });
    (dom, doc, body)
}

#[test]
fn will_validate_covers_control_types_and_barring_conditions() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let body = body.get(cx.gc);

        for barred in ["hidden", "reset", "button"] {
            let input = input_of(cx, doc, barred);
            assert!(!cx.will_validate(input), "input type={barred}");
        }
        for candidate in [
            "text",
            "search",
            "tel",
            "url",
            "email",
            "password",
            "date",
            "month",
            "week",
            "time",
            "datetime-local",
            "number",
            "range",
            "color",
            "checkbox",
            "radio",
            "file",
            "submit",
            "image",
        ] {
            let input = input_of(cx, doc, candidate);
            assert!(cx.will_validate(input), "input type={candidate}");
        }

        let textarea = el(cx, doc, "textarea");
        let select = el(cx, doc, "select");
        let button = el(cx, doc, "button");
        let fieldset = el(cx, doc, "fieldset");
        let output = el(cx, doc, "output");
        assert!(cx.will_validate(textarea));
        assert!(cx.will_validate(select));
        assert!(cx.will_validate(button));
        assert!(!cx.will_validate(fieldset));
        assert!(!cx.will_validate(output));

        // Button type toggles candidacy.
        cx.set_attribute(button, "type", "button");
        assert!(!cx.will_validate(button));
        cx.set_attribute(button, "type", "reset");
        assert!(!cx.will_validate(button));
        cx.set_attribute(button, "type", "submit");
        assert!(cx.will_validate(button));

        // `readonly` bars any `<input>` (even types where `readonly` does not apply) and `<textarea>`, not select/button.
        let text = input_of(cx, doc, "text");
        let color = input_of(cx, doc, "color");
        let file = input_of(cx, doc, "file");
        for node in [text, color, file, textarea, select, button] {
            cx.set_attribute(node, "readonly", "");
        }
        assert!(!cx.will_validate(text));
        assert!(!cx.will_validate(color));
        assert!(!cx.will_validate(file));
        assert!(!cx.will_validate(textarea));
        assert!(cx.will_validate(select));
        assert!(cx.will_validate(button));
        cx.remove_attribute(text, "readonly");
        assert!(cx.will_validate(text));

        // Disabled attribute bars candidate controls.
        cx.set_attribute(select, "disabled", "");
        assert!(!cx.will_validate(select));
        cx.remove_attribute(select, "disabled");
        assert!(cx.will_validate(select));

        // Disabled fieldset ancestor bars descendants outside its first `<legend>`.
        let legend = el(cx, doc, "legend");
        let inside_legend = input_of(cx, doc, "text");
        let outside_legend = input_of(cx, doc, "text");
        cx.set_attribute(outside_legend, "required", "");
        cx.append_child(legend, inside_legend).unwrap();
        cx.append_child(fieldset, legend).unwrap();
        cx.append_child(fieldset, outside_legend).unwrap();
        cx.append_child(body, fieldset).unwrap();
        assert!(!cx.validity_valid(outside_legend));

        cx.set_attribute(fieldset, "disabled", "");
        assert!(cx.will_validate(inside_legend));
        assert!(!cx.will_validate(outside_legend));
        assert!(cx.validity_valid(outside_legend));
        cx.remove_attribute(fieldset, "disabled");
        assert!(cx.will_validate(outside_legend));
        assert!(!cx.validity_valid(outside_legend));

        // Moving a wrapper into and out of a `<datalist>` bars and restores candidacy.
        let datalist = el(cx, doc, "datalist");
        let wrapper = el(cx, doc, "div");
        let listed = input_of(cx, doc, "text");
        cx.set_attribute(listed, "required", "");
        cx.append_child(wrapper, listed).unwrap();
        cx.append_child(body, datalist).unwrap();
        cx.append_child(datalist, wrapper).unwrap();
        assert!(!cx.will_validate(listed));
        assert!(cx.validity_flags(listed).value_missing);
        assert!(cx.validation_message(listed).is_empty());
        cx.append_child(body, wrapper).unwrap();
        assert!(cx.will_validate(listed));
        assert!(!cx.validity_valid(listed));
    });
}

#[test]
fn value_missing_for_inputs_and_textarea() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);

        let text = input_of(cx, doc, "text");
        assert!(!cx.validity_flags(text).value_missing);
        cx.set_attribute(text, "required", "");
        assert!(cx.validity_flags(text).value_missing);
        assert!(!cx.validity_valid(text));

        // Disabled or readonly makes a text input immutable (not valueMissing).
        cx.set_attribute(text, "disabled", "");
        assert!(!cx.validity_flags(text).value_missing);
        assert!(cx.validity_valid(text));
        cx.remove_attribute(text, "disabled");
        assert!(cx.validity_flags(text).value_missing);
        cx.set_attribute(text, "readonly", "");
        assert!(!cx.validity_flags(text).value_missing);
        cx.remove_attribute(text, "readonly");
        assert!(cx.validity_flags(text).value_missing);

        cx.set_input_value(text, "ok").unwrap();
        assert!(!cx.validity_flags(text).value_missing);
        assert!(cx.validity_valid(text));

        // Checkbox and file report `valueMissing` even when disabled.
        let cb = input_of(cx, doc, "checkbox");
        cx.set_attribute(cb, "required", "");
        assert!(cx.validity_flags(cb).value_missing);
        cx.set_checked(cb, true);
        assert!(!cx.validity_flags(cb).value_missing);
        cx.set_checked(cb, false);
        cx.set_attribute(cb, "disabled", "");
        assert!(cx.validity_flags(cb).value_missing);
        assert!(!cx.will_validate(cb));

        let file = input_of(cx, doc, "file");
        cx.set_attribute(file, "required", "");
        assert!(cx.validity_flags(file).value_missing);
        cx.set_attribute(file, "disabled", "");
        assert!(cx.validity_flags(file).value_missing);
        assert!(!cx.will_validate(file));

        let date = input_of(cx, doc, "date");
        cx.set_attribute(date, "required", "");
        assert!(cx.validity_flags(date).value_missing);
        cx.set_input_value(date, "2026-12-11").unwrap();
        assert!(!cx.validity_flags(date).value_missing);

        // Input types where `required` does not apply.
        for kind in [
            "hidden", "range", "color", "submit", "image", "reset", "button",
        ] {
            let input = input_of(cx, doc, kind);
            cx.set_attribute(input, "required", "");
            assert!(!cx.validity_flags(input).value_missing, "type={kind}");
        }

        // Textarea tracks child text content until dirty, and checks mutability.
        let area = el(cx, doc, "textarea");
        cx.set_attribute(area, "required", "");
        assert!(cx.validity_flags(area).value_missing);
        assert!(!cx.validity_valid(area));
        let txt = cx.create_text(doc, "hello");
        cx.append_child(area, txt).unwrap();
        assert!(!cx.validity_flags(area).value_missing);
        assert!(cx.validity_valid(area));
        // Updating a text child on a disconnected textarea invalidates cached validity.
        cx.set_data(txt, "");
        assert!(!cx.validity_valid(area));
        cx.set_data(txt, "hello");
        assert!(cx.validity_valid(area));
        cx.set_textarea_value(area, "");
        assert!(cx.validity_flags(area).value_missing);
        cx.set_attribute(area, "readonly", "");
        assert!(!cx.validity_flags(area).value_missing);
        cx.remove_attribute(area, "readonly");
        cx.reset_form_element_for_test_via_form(doc, area);
        assert!(!cx.validity_flags(area).value_missing);
    });
}

trait ResetHelper<'gc> {
    fn reset_form_element_for_test_via_form(
        &self,
        doc: dom::NodeRef<'gc>,
        control: dom::NodeRef<'gc>,
    );
}

impl<'gc> ResetHelper<'gc> for dom::Cx<'_, 'gc> {
    fn reset_form_element_for_test_via_form(
        &self,
        doc: dom::NodeRef<'gc>,
        control: dom::NodeRef<'gc>,
    ) {
        let form = el(self, doc, "form");
        self.append_child(form, control).unwrap();
        self.reset_form_controls(form);
    }
}

#[test]
fn value_missing_for_radio_groups_and_invalidations() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let body = body.get(cx.gc);

        // Unnamed or empty-name radios belong to no radio button group.
        let solo = input_of(cx, doc, "radio");
        cx.set_attribute(solo, "required", "");
        assert!(!cx.validity_flags(solo).value_missing);
        cx.set_attribute(solo, "name", "");
        assert!(!cx.validity_flags(solo).value_missing);
        cx.set_attribute(solo, "name", "solo");
        assert!(cx.validity_flags(solo).value_missing);
        cx.set_checked(solo, true);
        assert!(!cx.validity_flags(solo).value_missing);

        // Grouped radios share `required` and `checked` state (even if the required one is disabled).
        let form = el(cx, doc, "form");
        let r1 = input_of(cx, doc, "radio");
        let r2 = input_of(cx, doc, "radio");
        cx.set_attribute(r1, "name", "g");
        cx.set_attribute(r2, "name", "g");
        cx.set_attribute(r1, "required", "");
        cx.set_attribute(r1, "disabled", "");
        cx.append_child(form, r1).unwrap();
        cx.append_child(form, r2).unwrap();
        cx.append_child(body, form).unwrap();

        assert!(!cx.will_validate(r1));
        assert!(cx.will_validate(r2));
        assert!(!cx.validity_valid(r1));
        assert!(!cx.validity_valid(r2));

        cx.set_checked(r2, true);
        assert!(cx.validity_valid(r1));
        assert!(cx.validity_valid(r2));

        // Renaming r2 leaves r1 unsatisfied and clears r2 (no longer in required group).
        cx.set_attribute(r2, "name", "other");
        assert!(!cx.validity_valid(r1));
        assert!(cx.validity_valid(r2));

        // Moving r2 back into name "g" satisfies r1 again, then changing its type breaks it.
        cx.set_attribute(r2, "name", "g");
        assert!(cx.validity_valid(r1));
        cx.set_attribute(r2, "type", "checkbox");
        assert!(!cx.validity_valid(r1));

        // Disconnected radio subtree invalidates both trees when the checked peer is removed.
        let box_el = el(cx, doc, "div");
        let d1 = input_of(cx, doc, "radio");
        let d2 = input_of(cx, doc, "radio");
        cx.set_attribute(d1, "name", "detached");
        cx.set_attribute(d2, "name", "detached");
        cx.set_attribute(d1, "required", "");
        cx.set_checked(d2, true);
        cx.append_child(box_el, d1).unwrap();
        cx.append_child(box_el, d2).unwrap();
        assert!(cx.validity_valid(d1));
        cx.remove(d2);
        assert!(!cx.validity_valid(d1));
        assert!(cx.validity_valid(d2));
    });
}

#[test]
fn value_missing_for_select_placeholder_rules() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let select = el(cx, doc, "select");
        cx.set_attribute(select, "required", "");
        // No options selected -> missing.
        assert!(!cx.validity_valid(select));

        // First direct child `<option>` with empty value is the placeholder label option.
        let first = el(cx, doc, "option");
        let text = cx.create_text(doc, "   ");
        cx.append_child(first, text).unwrap();
        let second = el(cx, doc, "option");
        cx.set_attribute(second, "value", "a");
        cx.append_child(select, first).unwrap();
        cx.append_child(select, second).unwrap();
        assert!(cx.validity_flags(select).value_missing);
        assert!(!cx.validity_valid(select));

        // Disabled `<select required>` still reports `valueMissing` while `!willValidate`.
        cx.set_attribute(select, "disabled", "");
        assert!(!cx.will_validate(select));
        assert!(cx.validity_flags(select).value_missing);
        cx.remove_attribute(select, "disabled");

        // Changing placeholder option text to non-empty clears `valueMissing`.
        cx.set_data(text, "Pick");
        assert!(cx.validity_valid(select));
        cx.set_data(text, "");
        assert!(!cx.validity_valid(select));

        // Explicit whitespace `value` attribute is non-empty, so not a placeholder.
        cx.set_attribute(first, "value", "   ");
        assert!(cx.validity_valid(select));
        cx.set_attribute(first, "value", "");
        assert!(!cx.validity_valid(select));

        // Selecting the second option satisfies `required`.
        cx.set_option_selected(second, true);
        assert!(cx.validity_valid(select));
        cx.set_option_selected(first, true);
        assert!(!cx.validity_valid(select));

        // `size="2"` or `multiple` disables placeholder label option semantics.
        cx.set_attribute(select, "size", "2");
        assert!(cx.validity_valid(select));
        cx.remove_attribute(select, "size");
        assert!(!cx.validity_valid(select));
        cx.set_attribute(select, "multiple", "");
        assert!(cx.validity_valid(select));
        cx.remove_attribute(select, "multiple");
        assert!(!cx.validity_valid(select));

        // Empty `<option>` wrapped in `<optgroup>` is not a direct child placeholder.
        let grouped = el(cx, doc, "select");
        cx.set_attribute(grouped, "required", "");
        let optgroup = el(cx, doc, "optgroup");
        let opt = el(cx, doc, "option");
        cx.set_attribute(opt, "value", "");
        cx.append_child(optgroup, opt).unwrap();
        cx.append_child(grouped, optgroup).unwrap();
        assert!(cx.validity_valid(grouped));

        // Empty second `<option>` is not the placeholder label option.
        let second_empty = el(cx, doc, "select");
        cx.set_attribute(second_empty, "required", "");
        let o1 = el(cx, doc, "option");
        cx.set_attribute(o1, "value", "x");
        let o2 = el(cx, doc, "option");
        cx.set_attribute(o2, "value", "");
        cx.append_child(second_empty, o1).unwrap();
        cx.append_child(second_empty, o2).unwrap();
        cx.set_option_selected(o2, true);
        assert!(cx.validity_valid(second_empty));
    });
}

#[test]
fn type_mismatch_for_email_and_url() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let email = input_of(cx, doc, "email");
        let label_63 = "a".repeat(63);
        let label_64 = "a".repeat(64);
        for valid in [
            "",
            "a@b",
            "user.name+tag_1!#$%&'*/=?^`{|}~-@sub-1.example.com",
            &format!("u@{label_63}.com"),
            "  a@b  ",
        ] {
            cx.set_input_value(email, valid).unwrap();
            assert!(!cx.validity_flags(email).type_mismatch, "valid={valid:?}");
            assert!(cx.validity_valid(email), "valid={valid:?}");
        }
        for invalid in [
            "plain",
            "@example.com",
            "user@",
            "user@.com",
            "user@com.",
            "user@a..b",
            "user@-a.com",
            "user@a-.com",
            "a@b@c",
            "user name@example.com",
            "ü@example.com",
            "user@bücher.example",
            &format!("u@{label_64}.com"),
        ] {
            cx.set_input_value(email, invalid).unwrap();
            assert!(
                cx.validity_flags(email).type_mismatch,
                "invalid={invalid:?}"
            );
            assert!(!cx.validity_valid(email), "invalid={invalid:?}");
        }

        // `disabled` does not clear `typeMismatch`.
        cx.set_input_value(email, "bad").unwrap();
        cx.set_attribute(email, "disabled", "");
        assert!(cx.validity_flags(email).type_mismatch);
        assert!(!cx.validity_valid(email));
        assert!(cx.validation_message(email).is_empty());
        cx.remove_attribute(email, "disabled");

        // `multiple` validates each comma-separated address with no empty entries.
        cx.set_input_value(email, "a@b, c@d").unwrap();
        assert!(!cx.validity_valid(email));
        cx.set_attribute(email, "multiple", "");
        assert!(cx.validity_valid(email));
        for bad_list in [",", "a@b,", ",a@b", "a@b,,c@d", "a@b, nope"] {
            cx.set_input_value(email, bad_list).unwrap();
            assert!(cx.validity_flags(email).type_mismatch, "list={bad_list:?}");
        }

        let url = input_of(cx, doc, "url");
        for valid in [
            "",
            "https://example.com/path?q=1#frag",
            "mailto:a@b",
            "  http://localhost:8080  ",
        ] {
            cx.set_input_value(url, valid).unwrap();
            assert!(!cx.validity_flags(url).type_mismatch, "url={valid:?}");
        }
        for invalid in ["example.com", "/relative", "http://", "http://exa mple.com"] {
            cx.set_input_value(url, invalid).unwrap();
            assert!(cx.validity_flags(url).type_mismatch, "url={invalid:?}");
        }
    });
}

#[test]
fn too_long_and_too_short_require_user_edit_and_count_utf16() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let input = input_of(cx, doc, "text");
        cx.set_attribute(input, "minlength", "3");
        cx.set_attribute(input, "maxlength", "4");

        // Content attribute and script assignment never trigger length errors.
        cx.set_attribute(input, "value", "a");
        assert!(cx.validity_valid(input));
        cx.set_input_value(input, "abcdef").unwrap();
        assert!(!cx.validity_flags(input).too_long);
        assert!(cx.validity_valid(input));

        // User edit triggers `tooShort` and ignores empty string.
        cx.replace_by_user(input, 0, 6, "😀"); // 2 UTF-16 code units < 3.
        assert!(cx.validity_flags(input).too_short);
        assert!(!cx.validity_flags(input).too_long);
        assert!(!cx.validity_valid(input));

        cx.replace_by_user(input, 0, 2, "");
        assert!(!cx.validity_flags(input).too_short);
        assert!(cx.validity_valid(input));

        // Exact `minlength` boundary is valid.
        cx.replace_by_user(input, 0, 0, "abc");
        assert!(!cx.validity_flags(input).too_short);
        assert!(!cx.validity_flags(input).too_long);
        cx.replace_by_user(input, 0, 3, "");

        // User edit triggers `tooLong` counting UTF-16 code units.
        cx.replace_by_user(input, 0, 0, "😀😀x"); // 5 UTF-16 code units > 4.
        assert!(cx.validity_flags(input).too_long);
        assert!(!cx.validity_valid(input));

        // Re-setting the exact same value from script clears the user-edit flag.
        cx.set_input_value(input, "😀😀x").unwrap();
        assert!(!cx.validity_flags(input).too_long);
        assert!(cx.validity_valid(input));

        // `setRangeText` is a script change and clears the user-edit flag.
        cx.replace_by_user(input, 0, 5, "ab");
        assert!(cx.validity_flags(input).too_short);
        cx.set_range_text(input, "ab", Some((0, 2)), SelectionMode::End);
        assert!(!cx.validity_flags(input).too_short);

        // `cloneNode` drops custom validity and the user-edit flag.
        cx.replace_by_user(input, 0, 2, "a");
        cx.set_custom_validity(input, "boom");
        let clone = cx.clone_node(input, None, false);
        assert!(!cx.validity_flags(clone).too_short);
        assert!(!cx.validity_flags(clone).custom_error);
        assert!(cx.validity_valid(clone));

        // Textarea normalizes CRLF to LF before measuring UTF-16 length.
        let area = el(cx, doc, "textarea");
        cx.set_attribute(area, "maxlength", "3");
        cx.replace_by_user(area, 0, 0, "a\r\nb"); // normalized "a\nb" -> 3 code units.
        assert!(!cx.validity_flags(area).too_long);
        cx.replace_by_user(area, 3, 3, "c"); // 4 code units > 3.
        assert!(cx.validity_flags(area).too_long);
        cx.reset_form_element_for_test_via_form(doc, area);
        assert!(!cx.validity_flags(area).too_long);

        // Negative length limits are ignored; `-0` parses as `0`.
        let zero = input_of(cx, doc, "text");
        cx.set_attribute(zero, "maxlength", "-1");
        cx.replace_by_user(zero, 0, 0, "hello");
        assert!(!cx.validity_flags(zero).too_long);
        cx.set_attribute(zero, "maxlength", "-0");
        assert!(cx.validity_flags(zero).too_long);
        cx.replace_by_user(zero, 0, 5, "");
        assert!(!cx.validity_flags(zero).too_long);
    });
}

#[test]
fn numeric_range_step_and_date_exclusions() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let num = input_of(cx, doc, "number");
        cx.set_attribute(num, "min", "10");
        cx.set_attribute(num, "max", "20");
        cx.set_attribute(num, "step", "2");

        // Exact `min` and `max` boundaries are valid.
        for edge in ["10", "20"] {
            cx.set_input_value(num, edge).unwrap();
            let flags = cx.validity_flags(num);
            assert!(
                !flags.range_underflow && !flags.range_overflow,
                "edge={edge}"
            );
        }

        // Empty value has no numeric error.
        cx.set_input_value(num, "").unwrap();
        assert!(cx.validity_valid(num));

        cx.set_input_value(num, "9").unwrap();
        let flags = cx.validity_flags(num);
        assert!(flags.range_underflow);
        assert!(!flags.range_overflow);
        assert!(flags.step_mismatch);

        cx.set_input_value(num, "21").unwrap();
        let flags = cx.validity_flags(num);
        assert!(!flags.range_underflow);
        assert!(flags.range_overflow);
        assert!(flags.step_mismatch);

        cx.set_input_value(num, "15").unwrap();
        let flags = cx.validity_flags(num);
        assert!(!flags.range_underflow);
        assert!(!flags.range_overflow);
        assert!(flags.step_mismatch);
        assert_eq!(
            cx.validation_message(num),
            "Please enter a valid value. The two nearest valid values are 14 and 16."
        );

        // Single nearest value when the upper neighbor exceeds `max`.
        cx.set_attribute(num, "step", "6");
        cx.set_input_value(num, "19").unwrap();
        assert_eq!(
            cx.validation_message(num),
            "Please select a valid value. The nearest valid value is 16."
        );

        // `step="any"` suppresses `stepMismatch`.
        cx.set_attribute(num, "step", "any");
        assert!(!cx.validity_flags(num).step_mismatch);
        assert!(cx.validity_valid(num));

        // Step base falls back to the `value` content attribute when `min` is absent.
        let based = input_of(cx, doc, "number");
        cx.set_attribute(based, "value", "1.5");
        cx.set_input_value(based, "2.5").unwrap();
        assert!(!cx.validity_flags(based).step_mismatch);
        cx.set_input_value(based, "2").unwrap();
        assert!(cx.validity_flags(based).step_mismatch);

        // Inverted bounds flag both underflow and overflow.
        let inverted = input_of(cx, doc, "number");
        cx.set_attribute(inverted, "min", "10");
        cx.set_attribute(inverted, "max", "5");
        cx.set_input_value(inverted, "7").unwrap();
        let flags = cx.validity_flags(inverted);
        assert!(flags.range_underflow && flags.range_overflow);

        // Date/time inputs leave range and step errors false.
        let date = input_of(cx, doc, "date");
        cx.set_attribute(date, "min", "2026-01-10");
        cx.set_attribute(date, "max", "2026-01-20");
        cx.set_attribute(date, "step", "2");
        cx.set_input_value(date, "2026-01-01").unwrap();
        assert!(cx.validity_valid(date));

        // Range inputs are sanitized into bounds and step.
        let range = input_of(cx, doc, "range");
        cx.set_attribute(range, "min", "0");
        cx.set_attribute(range, "max", "10");
        cx.set_attribute(range, "step", "2");
        cx.set_input_value(range, "5").unwrap();
        assert!(cx.validity_valid(range));
    });
}

#[test]
fn validation_message_wording_and_precedence() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let email = input_of(cx, doc, "email");
        assert_eq!(cx.validation_message(email), "");

        cx.set_attribute(email, "required", "");
        assert_eq!(cx.validation_message(email), "Please fill out this field.");

        cx.set_custom_validity(email, "Taken");
        assert_eq!(cx.validation_message(email), "Taken");
        cx.set_custom_validity(email, "");

        cx.set_attribute(email, "minlength", "10");
        cx.replace_by_user(email, 0, 0, "bad");
        assert_eq!(
            cx.validation_message(email),
            "Please enter an email address."
        );

        cx.replace_by_user(email, 0, 3, "a@b.c");
        assert_eq!(
            cx.validation_message(email),
            "Please lengthen this text to 10 characters or more (you are currently using 5 characters)."
        );

        cx.set_attribute(email, "maxlength", "1");
        assert_eq!(
            cx.validation_message(email),
            "Please shorten this text to 1 character or less (you are currently using 5 characters)."
        );

        let url = input_of(cx, doc, "url");
        cx.set_input_value(url, "nope").unwrap();
        assert_eq!(cx.validation_message(url), "Please enter a URL.");

        let cb = input_of(cx, doc, "checkbox");
        cx.set_attribute(cb, "required", "");
        assert_eq!(
            cx.validation_message(cb),
            "Please check this box if you want to proceed."
        );

        let radio = input_of(cx, doc, "radio");
        cx.set_attribute(radio, "name", "r");
        cx.set_attribute(radio, "required", "");
        assert_eq!(
            cx.validation_message(radio),
            "Please select one of these options."
        );

        let file = input_of(cx, doc, "file");
        cx.set_attribute(file, "required", "");
        assert_eq!(cx.validation_message(file), "Please select a file.");

        let select = el(cx, doc, "select");
        cx.set_attribute(select, "required", "");
        assert_eq!(
            cx.validation_message(select),
            "Please select an item in the list."
        );

        let num = input_of(cx, doc, "number");
        cx.set_attribute(num, "min", "5");
        cx.set_attribute(num, "max", "10");
        cx.set_input_value(num, "2").unwrap();
        assert_eq!(
            cx.validation_message(num),
            "Value must be greater than or equal to 5."
        );
        cx.set_input_value(num, "12").unwrap();
        assert_eq!(
            cx.validation_message(num),
            "Value must be less than or equal to 10."
        );

        // Non-candidate elements keep `customError` but report an empty message.
        let fieldset = el(cx, doc, "fieldset");
        cx.set_custom_validity(fieldset, "ignored");
        assert!(cx.validity_flags(fieldset).custom_error);
        assert!(!cx.validity_valid(fieldset));
        assert_eq!(cx.validation_message(fieldset), "");
    });
}

#[test]
fn cached_validity_recomputes_lazily_and_same_object_identity() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let input = input_of(cx, doc, "email");
        let s1 = cx.validity_state(input);
        let s2 = cx.validity_state(input);
        assert!(Gc::ptr_eq(s1, s2));

        // 100 mutations without a read trigger zero recomputations until queried.
        let before = cx.validity_recomputations_for_testing();
        for i in 0..100 {
            cx.set_input_value(input, &format!("user{i}@example.com"))
                .unwrap();
        }
        assert_eq!(cx.validity_recomputations_for_testing(), before);
        assert!(cx.validity_valid(input));
        if let Some(before) = before {
            assert_eq!(cx.validity_recomputations_for_testing(), Some(before + 1));
        }

        // Repeated reads while clean hit the cache.
        let after_first = cx.validity_recomputations_for_testing();
        for _ in 0..100 {
            assert!(cx.validity_valid(input));
        }
        assert_eq!(cx.validity_recomputations_for_testing(), after_first);

        // Setting the same custom error leaves the cache clean; changing it dirties once.
        cx.set_custom_validity(input, "");
        assert_eq!(cx.validity_recomputations_for_testing(), after_first);
        for i in 0..100 {
            cx.set_input_value(input, &format!("bad{i}")).unwrap();
        }
        assert_eq!(cx.validity_recomputations_for_testing(), after_first);
        assert!(!cx.validity_valid(input));
        if let Some(after_first) = after_first {
            assert_eq!(
                cx.validity_recomputations_for_testing(),
                Some(after_first + 1)
            );
        }

        // `patternMismatch` and `badInput` remain false without pattern/bad-input support.
        cx.set_attribute(input, "pattern", "[0-9]+");
        let flags = cx.validity_flags(input);
        assert!(!flags.pattern_mismatch);
        assert!(!flags.bad_input);
    });
}
