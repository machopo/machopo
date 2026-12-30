//! Constraint validation flags, `willValidate`, Chrome English
//! `validationMessage`, lazy aggregate validity caching, and invalidation
//! across attribute, value, selection, radio group, fieldset, and datalist
//! mutations.

use dom::{ConsoleLevel, ConsoleSource, Dom, PendingPattern, QualName, SelectionMode};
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

        // `cloneNode` preserves the user-edit flag alongside the dirty value
        // (matching HTML and Blink/Gecko/WebKit) while dropping custom validity.
        cx.replace_by_user(input, 0, 2, "a");
        cx.set_custom_validity(input, "boom");
        let clone = cx.clone_node(input, None, false);
        assert!(cx.validity_flags(clone).too_short);
        assert!(!cx.validity_flags(clone).custom_error);
        assert!(!cx.validity_valid(clone));

        // Cloning an `<input pattern>` with a dirty value queues pattern evaluation.
        let pat_orig = input_of(cx, doc, "text");
        cx.set_attribute(pat_orig, "pattern", "[0-9]+");
        cx.set_input_value(pat_orig, "abc").unwrap();
        let _ = cx.take_pending_pattern_controls(false);
        assert!(!cx.has_pending_patterns());
        let pat_clone = cx.clone_node(pat_orig, None, false);
        assert!(cx.has_pending_patterns());
        let queued = cx.take_pending_pattern_controls(false);
        assert!(queued.iter().any(|node| Gc::ptr_eq(*node, pat_clone)));

        // Textarea normalizes CRLF to LF before measuring UTF-16 length and propagates user-edit on clone.
        let area = el(cx, doc, "textarea");
        cx.set_attribute(area, "maxlength", "1");
        cx.replace_by_user(area, 0, 0, "ab");
        let area_clone = cx.clone_node(area, None, true);
        assert!(cx.validity_flags(area_clone).too_long);
        cx.remove_attribute(area, "maxlength");
        cx.set_textarea_value(area, "");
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

        // `patternMismatch` stays false until populated via the script hook; `badInput` is always false.
        cx.set_attribute(input, "pattern", "[0-9]+");
        let flags = cx.validity_flags(input);
        assert!(!flags.pattern_mismatch);
        assert!(!flags.bad_input);
    });
}

#[test]
fn pattern_pending_check_gating_and_email_multiple() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        for kind in ["text", "search", "url", "tel", "email", "password"] {
            let input = input_of(cx, doc, kind);
            cx.set_input_value(input, "abc").unwrap();
            assert_eq!(cx.pending_pattern_check(input), None, "no attr {kind}");
            cx.set_attribute(input, "pattern", "[a-z]+");
            assert_eq!(
                cx.pending_pattern_check(input),
                Some(PendingPattern {
                    pattern: "[a-z]+".to_owned(),
                    subjects: vec!["abc".to_owned()],
                    compile: true,
                }),
                "kind={kind}"
            );
            cx.set_input_value(input, "").unwrap();
            assert_eq!(cx.pending_pattern_check(input), None, "empty {kind}");
        }

        // Present empty `pattern=""` still requests evaluation when the value is non-empty.
        let empty_pat = input_of(cx, doc, "text");
        cx.set_attribute(empty_pat, "pattern", "");
        cx.set_input_value(empty_pat, "x").unwrap();
        assert_eq!(
            cx.pending_pattern_check(empty_pat),
            Some(PendingPattern {
                pattern: String::new(),
                subjects: vec!["x".to_owned()],
                compile: true,
            })
        );

        for kind in [
            "hidden", "number", "range", "color", "checkbox", "radio", "file", "date", "submit",
            "image", "reset", "button",
        ] {
            let input = input_of(cx, doc, kind);
            cx.set_attribute(input, "pattern", "[a-z]+");
            cx.set_attribute(input, "value", "123");
            assert_eq!(cx.pending_pattern_check(input), None, "unsupported {kind}");
        }
        for tag in ["textarea", "select"] {
            let control = el(cx, doc, tag);
            cx.set_attribute(control, "pattern", "[a-z]+");
            assert_eq!(cx.pending_pattern_check(control), None, "tag={tag}");
        }

        // `email` splits on `,` only when `multiple` is specified, preserving empty tokens.
        let email = input_of(cx, doc, "email");
        cx.set_attribute(email, "pattern", ".*");
        cx.set_input_value(email, "a@b, c@d").unwrap();
        assert_eq!(
            cx.pending_pattern_check(email).unwrap().subjects,
            vec!["a@b, c@d".to_owned()]
        );
        cx.set_attribute(email, "multiple", "");
        assert_eq!(
            cx.pending_pattern_check(email).unwrap().subjects,
            vec!["a@b".to_owned(), "c@d".to_owned()]
        );
        cx.set_input_value(email, "a@b, ").unwrap();
        assert_eq!(
            cx.pending_pattern_check(email).unwrap().subjects,
            vec!["a@b".to_owned(), String::new()]
        );

        // Non-email input ignores `multiple` for `pattern` splitting.
        let text = input_of(cx, doc, "text");
        cx.set_attribute(text, "pattern", ".*");
        cx.set_attribute(text, "multiple", "");
        cx.set_input_value(text, "a,b").unwrap();
        assert_eq!(
            cx.pending_pattern_check(text).unwrap().subjects,
            vec!["a,b".to_owned()]
        );
    });
}

#[test]
fn pattern_cache_invalidation_and_invalid_pattern_note() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let form = el(cx, doc, "form");
        let input = input_of(cx, doc, "email");
        cx.set_attribute(input, "pattern", "[a-z]+");
        cx.set_attribute(input, "value", "bad");
        cx.append_child(form, input).unwrap();
        cx.append_child(body.get(cx.gc), form).unwrap();

        assert!(cx.pending_pattern_check(input).unwrap().compile);
        assert!(cx.compiled_pattern_edge(input).is_none());
        let _ = cx.store_compiled_pattern(input, "[a-z]+");
        assert!(cx.compiled_pattern_edge(input).is_some());
        assert_eq!(
            cx.pattern_compiles_for_testing(),
            cfg!(debug_assertions).then_some(1)
        );
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        // Populate the clean aggregate cache before storing a mismatch so
        // `set_pattern_result` must re-mark `VALIDITY_DIRTY`.
        cx.set_attribute(input, "value", "a@b");
        assert!(cx.validity_valid(input));
        cx.set_pattern_result(input, true);
        assert_eq!(cx.pending_pattern_check(input), None);
        assert!(cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.validity_valid(input));

        // Attribute value, property value, reset, `multiple`, and `type` changes drop
        // only the cached match outcome while retaining the compiled regexp.
        cx.set_attribute(input, "value", "other");
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        cx.set_pattern_result(input, true);
        cx.set_input_value(input, "dirty").unwrap();
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        cx.set_pattern_result(input, true);
        cx.reset_form_controls(form);
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        cx.set_pattern_result(input, true);
        cx.set_attribute(input, "multiple", "");
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        // Switching between two `ValueMode::Value` types does not rewrite the
        // `value` attribute, so `input_type_changed` itself must clear the result.
        cx.set_pattern_result(input, true);
        cx.set_attribute(input, "type", "text");
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        cx.set_pattern_result(input, true);
        cx.set_attribute(input, "type", "radio");
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert_eq!(cx.pending_pattern_check(input), None);
        cx.set_attribute(input, "type", "text");
        assert!(!cx.pending_pattern_check(input).unwrap().compile);

        // Re-setting the identical `pattern` value keeps both result and compiled regexp.
        cx.set_pattern_result(input, true);
        cx.set_attribute(input, "pattern", "[a-z]+");
        assert_eq!(cx.pending_pattern_check(input), None);
        assert!(cx.validity_flags(input).pattern_mismatch);

        // Changing `pattern` drops both the cached result and compiled regexp edge.
        cx.set_attribute(input, "pattern", "[");
        assert!(cx.compiled_pattern_edge(input).is_none());
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(cx.pending_pattern_check(input).unwrap().compile);

        // Invalid pattern latches to matched across value edits and queues one console error.
        cx.store_invalid_pattern(input, "[", "unterminated");
        assert_eq!(
            cx.pattern_compiles_for_testing(),
            cfg!(debug_assertions).then_some(2)
        );
        assert_eq!(cx.pending_pattern_check(input), None);
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert!(cx.validity_valid(input));
        cx.set_input_value(input, "changed").unwrap();
        assert_eq!(cx.pending_pattern_check(input), None);

        // Updating `pattern` again resets the invalid latch.
        cx.set_attribute(input, "pattern", "ok");
        assert!(cx.pending_pattern_check(input).unwrap().compile);
        cx.set_pattern_result(input, true);
        cx.remove_attribute(input, "pattern");
        assert!(!cx.validity_flags(input).pattern_mismatch);
        assert_eq!(cx.pending_pattern_check(input), None);
    });
    let notes = dom.take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, ConsoleSource::JavaScript);
    assert_eq!(notes[0].level, ConsoleLevel::Error);
    assert_eq!(
        notes[0].text,
        "Pattern attribute value [ is not a valid regular expression: unterminated"
    );
}

#[test]
fn pattern_validation_message_and_precedence() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let input = input_of(cx, doc, "email");
        cx.set_attribute(input, "required", "");
        cx.set_attribute(input, "minlength", "10");
        cx.set_attribute(input, "pattern", "a@example\\.com");
        cx.replace_by_user(input, 0, 0, "a@b.c");
        cx.set_pattern_result(input, true);
        assert!(cx.validity_flags(input).too_short);
        assert_eq!(
            cx.validation_message(input),
            "Please match the requested format."
        );

        // `typeMismatch` takes precedence over `patternMismatch`.
        cx.set_input_value(input, "not-an-email").unwrap();
        cx.set_pattern_result(input, true);
        assert_eq!(
            cx.validation_message(input),
            "Please enter an email address."
        );

        // `customError` overrides both.
        cx.set_custom_validity(input, "custom");
        assert_eq!(cx.validation_message(input), "custom");
    });
}

#[test]
fn form_controls_needing_pattern_filters_candidates() {
    let (mut dom, doc, _) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let form = el(cx, doc, "form");
        let a = input_of(cx, doc, "text");
        cx.set_attribute(a, "pattern", "x");
        cx.set_input_value(a, "y").unwrap();
        let cached = input_of(cx, doc, "text");
        cx.set_attribute(cached, "pattern", "x");
        cx.set_input_value(cached, "y").unwrap();
        cx.set_pattern_result(cached, false);
        let disabled = input_of(cx, doc, "text");
        cx.set_attribute(disabled, "pattern", "x");
        cx.set_attribute(disabled, "disabled", "");
        cx.set_input_value(disabled, "y").unwrap();
        let b = input_of(cx, doc, "password");
        cx.set_attribute(b, "pattern", "x");
        cx.set_input_value(b, "y").unwrap();
        for child in [a, cached, disabled, b] {
            cx.append_child(form, child).unwrap();
        }
        let pending = cx.form_controls_needing_pattern(form);
        assert_eq!(pending.len(), 2);
        assert!(Gc::ptr_eq(pending[0], a));
        assert!(Gc::ptr_eq(pending[1], b));
    });
}

#[test]
fn matches_valid_for_controls_forms_and_fieldsets() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let body = body.get(cx.gc);
        let form_a = el(cx, doc, "form");
        cx.set_attribute(form_a, "id", "a");
        cx.set_attribute(form_a, "novalidate", "");
        let form_b = el(cx, doc, "form");
        cx.set_attribute(form_b, "id", "b");
        let outer_fs = el(cx, doc, "fieldset");
        let inner_fs = el(cx, doc, "fieldset");
        let legend = el(cx, doc, "legend");
        let legend_input = input_of(cx, doc, "text");
        let inner_input = input_of(cx, doc, "text");
        cx.set_attribute(inner_input, "required", "");
        let external = input_of(cx, doc, "text");
        cx.set_attribute(external, "form", "b");
        cx.set_attribute(external, "required", "");
        cx.append_child(legend, legend_input).unwrap();
        cx.append_child(inner_fs, legend).unwrap();
        cx.append_child(inner_fs, inner_input).unwrap();
        cx.append_child(outer_fs, inner_fs).unwrap();
        cx.append_child(outer_fs, external).unwrap();
        cx.append_child(form_a, outer_fs).unwrap();
        cx.append_child(body, form_a).unwrap();
        cx.append_child(body, form_b).unwrap();

        assert_eq!(cx.matches_valid(inner_input), Some(false));
        assert_eq!(cx.matches_valid(legend_input), Some(true));
        // `novalidate` does not prevent `<form>` from matching `:invalid`.
        assert_eq!(cx.matches_valid(form_a), Some(false));
        assert_eq!(cx.matches_valid(form_b), Some(false));
        assert_eq!(cx.matches_valid(inner_fs), Some(false));
        assert_eq!(cx.matches_valid(outer_fs), Some(false));

        // Disabling `inner_fs` bars `inner_input`, leaving `legend_input` validated.
        cx.set_attribute(inner_fs, "disabled", "");
        assert_eq!(cx.matches_valid(inner_input), None);
        assert_eq!(cx.matches_valid(inner_fs), Some(true));
        assert_eq!(cx.matches_valid(form_a), Some(true));
        // `external` belongs to `form_b` yet is a descendant of `outer_fs`.
        assert_eq!(cx.matches_valid(outer_fs), Some(false));
        assert_eq!(cx.matches_valid(form_b), Some(false));

        // Making the first `<legend>`'s input invalid flips both `inner_fs` and `form_a`.
        cx.set_attribute(legend_input, "required", "");
        assert_eq!(cx.matches_valid(inner_fs), Some(false));
        assert_eq!(cx.matches_valid(form_a), Some(false));
        cx.remove_attribute(legend_input, "required");
        cx.set_input_value(external, "ok").unwrap();
        assert_eq!(cx.matches_valid(outer_fs), Some(true));
        assert_eq!(cx.matches_valid(form_b), Some(true));

        // Non-candidates match neither `:valid` nor `:invalid`.
        let hidden = input_of(cx, doc, "hidden");
        let reset = input_of(cx, doc, "reset");
        let button_input = input_of(cx, doc, "button");
        let submit = input_of(cx, doc, "submit");
        let image = input_of(cx, doc, "image");
        let readonly = input_of(cx, doc, "text");
        cx.set_attribute(readonly, "readonly", "");
        let plain_btn = el(cx, doc, "button");
        cx.set_attribute(plain_btn, "type", "button");
        let submit_btn = el(cx, doc, "button");
        let output = el(cx, doc, "output");
        let div = el(cx, doc, "div");
        for neither in [
            hidden,
            reset,
            button_input,
            readonly,
            plain_btn,
            output,
            div,
        ] {
            assert_eq!(cx.matches_valid(neither), None);
        }
        for valid in [submit, image, submit_btn] {
            assert_eq!(cx.matches_valid(valid), Some(true));
        }

        // Descendants inside `<datalist>` are barred from validation for both `<form>` and `<fieldset>`.
        let datalist_form = el(cx, doc, "form");
        let datalist_fs = el(cx, doc, "fieldset");
        let datalist = el(cx, doc, "datalist");
        let listed = input_of(cx, doc, "text");
        cx.set_attribute(listed, "required", "");
        cx.append_child(datalist, listed).unwrap();
        cx.append_child(datalist_fs, datalist).unwrap();
        cx.append_child(datalist_form, datalist_fs).unwrap();
        cx.append_child(body, datalist_form).unwrap();
        assert_eq!(cx.matches_valid(listed), None);
        assert_eq!(cx.matches_valid(datalist_form), Some(true));
        assert_eq!(cx.matches_valid(datalist_fs), Some(true));
    });
}

#[test]
fn matches_in_range_for_number_and_range() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let body = body.get(cx.gc);
        let range = input_of(cx, doc, "range");
        assert_eq!(cx.matches_in_range(range), Some(true));

        let num = input_of(cx, doc, "number");
        cx.append_child(body, num).unwrap();
        assert_eq!(cx.matches_in_range(num), None);
        cx.set_attribute(num, "min", "not-a-number");
        assert_eq!(cx.matches_in_range(num), None);

        // Valid `min` enables range limitations; empty value is `:in-range`.
        cx.set_attribute(num, "min", "5");
        assert_eq!(cx.matches_in_range(num), Some(true));
        cx.set_input_value(num, "4").unwrap();
        assert_eq!(cx.matches_in_range(num), Some(false));
        cx.set_input_value(num, "5").unwrap();
        assert_eq!(cx.matches_in_range(num), Some(true));
        // Custom error does not alter `:in-range`.
        cx.set_custom_validity(num, "unrelated");
        assert_eq!(cx.matches_in_range(num), Some(true));
        cx.set_custom_validity(num, "");

        // `max` only, boundary, overflow, and inverted range (`min > max`).
        cx.remove_attribute(num, "min");
        cx.set_attribute(num, "max", "10");
        cx.set_input_value(num, "10").unwrap();
        assert_eq!(cx.matches_in_range(num), Some(true));
        cx.set_input_value(num, "11").unwrap();
        assert_eq!(cx.matches_in_range(num), Some(false));
        cx.set_attribute(num, "min", "20");
        cx.set_input_value(num, "15").unwrap();
        assert_eq!(cx.matches_in_range(num), Some(false));

        // Barred controls match neither `:in-range` nor `:out-of-range`.
        cx.set_attribute(num, "readonly", "");
        assert_eq!(cx.matches_in_range(num), None);
        cx.remove_attribute(num, "readonly");
        cx.set_attribute(num, "disabled", "");
        assert_eq!(cx.matches_in_range(num), None);
        cx.remove_attribute(num, "disabled");

        let text = input_of(cx, doc, "text");
        cx.set_attribute(text, "min", "1");
        let date = input_of(cx, doc, "date");
        cx.set_attribute(date, "min", "2020-01-01");
        assert_eq!(cx.matches_in_range(text), None);
        assert_eq!(cx.matches_in_range(date), None);
    });
}

#[test]
fn pending_pattern_queue_retains_disconnected_when_only_styled() {
    let (mut dom, doc, body) = new_doc();
    let input = dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let input = input_of(cx, doc, "text");
        cx.set_attribute(input, "pattern", "[0-9]+");
        assert!(!cx.has_pending_patterns());
        cx.set_input_value(input, "abc").unwrap();
        assert!(cx.has_pending_patterns());
        assert!(cx.take_pending_pattern_controls(true).is_empty());
        assert!(cx.has_pending_patterns());
        cx.root(input)
    });
    assert!(!dom.take_microtasks().patterns());

    // Connecting the input raises `Microtasks::PATTERNS` before the document has been styled.
    dom.mutate(|cx| {
        cx.append_child(body.get(cx.gc), input.get(cx.gc)).unwrap();
    });
    assert!(dom.take_microtasks().patterns());
    dom.mutate(|cx| {
        let ready = cx.take_pending_pattern_controls(true);
        assert_eq!(ready.len(), 1);
        assert!(Gc::ptr_eq(ready[0], input.get(cx.gc)));
        assert!(!cx.has_pending_patterns());
    });

    // Reverse order (`value` before `pattern`) on a disconnected element also queues for `only_styled = false`.
    dom.mutate(|cx| {
        let second = input_of(cx, doc.get(cx.gc), "text");
        cx.set_input_value(second, "xyz").unwrap();
        cx.set_attribute(second, "pattern", "ok");
        assert!(cx.has_pending_patterns());
        let all = cx.take_pending_pattern_controls(false);
        assert_eq!(all.len(), 1);
        assert!(Gc::ptr_eq(all[0], second));
    });
}

#[test]
fn user_validity_tracks_commit_form_submit_and_reset() {
    let (mut dom, doc, body) = new_doc();
    let (form, input, external, fieldset) = dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let body = body.get(cx.gc);
        let form = el(cx, doc, "form");
        cx.set_attribute(form, "id", "uv-form");
        let fieldset = el(cx, doc, "fieldset");
        let input = input_of(cx, doc, "text");
        cx.set_attribute(input, "required", "");
        let external = input_of(cx, doc, "text");
        cx.set_attribute(external, "form", "uv-form");
        cx.append_child(fieldset, input).unwrap();
        cx.append_child(form, fieldset).unwrap();
        cx.append_child(body, form).unwrap();
        cx.append_child(body, external).unwrap();

        // Starts false; non-listed `<form>` and `<fieldset>` never match `:user-*`.
        assert!(!cx.user_validity(input));
        assert_eq!(cx.matches_user_valid(input), None);
        cx.set_user_validity(form, true);
        cx.set_user_validity(fieldset, true);
        assert_eq!(cx.matches_user_valid(form), None);
        assert_eq!(cx.matches_user_valid(fieldset), None);

        // Committing without a user edit leaves user validity false.
        assert!(!cx.commit_edit(input));
        assert!(!cx.user_validity(input));

        // Typing and deleting back to empty still marks user validity on commit without firing `change`.
        cx.replace_by_user(input, 0, 0, "a");
        assert!(!cx.user_validity(input));
        cx.replace_by_user(input, 0, 1, "");
        assert!(!cx.commit_edit(input));
        assert!(cx.user_validity(input));
        assert_eq!(cx.matches_user_valid(input), Some(false));

        // Filling a valid value flips `:user-invalid` to `:user-valid`; disabling matches neither.
        cx.set_input_value(input, "ok").unwrap();
        assert_eq!(cx.matches_user_valid(input), Some(true));
        cx.set_attribute(input, "disabled", "");
        assert_eq!(cx.matches_user_valid(input), None);
        cx.remove_attribute(input, "disabled");
        assert_eq!(cx.matches_user_valid(input), Some(true));

        // Reset clears user validity and drops any pending edit so a later commit stays false.
        cx.replace_by_user(input, 0, 2, "draft");
        cx.reset_form_controls(form);
        assert!(!cx.user_validity(input));
        assert_eq!(cx.matches_user_valid(input), None);
        assert!(!cx.commit_edit(input));
        assert!(!cx.user_validity(input));

        // Setting user validity with a queued pattern schedules `Microtasks::PATTERNS`.
        cx.set_attribute(external, "pattern", "[0-9]+");
        cx.set_input_value(external, "abc").unwrap();
        (
            cx.root(form),
            cx.root(input),
            cx.root(external),
            cx.root(fieldset),
        )
    });
    let _ = dom.take_microtasks();
    dom.mutate(|cx| {
        cx.mark_form_controls_user_valid(form.get(cx.gc));
        assert_eq!(cx.matches_user_valid(input.get(cx.gc)), Some(false));
        assert_eq!(cx.matches_user_valid(external.get(cx.gc)), Some(true));
        assert_eq!(cx.matches_user_valid(form.get(cx.gc)), None);
        assert_eq!(cx.matches_user_valid(fieldset.get(cx.gc)), None);
    });
    assert!(dom.take_microtasks().patterns());
}

#[test]
fn number_input_bad_input_editing_value_and_reset() {
    let (mut dom, doc, body) = new_doc();
    dom.mutate(|cx| {
        let (doc, body) = (doc.get(cx.gc), body.get(cx.gc));
        let form = el(cx, doc, "form");
        let num = input_of(cx, doc, "number");
        cx.set_attribute(num, "required", "");
        cx.set_attribute(num, "placeholder", "0");
        cx.append_child(form, num).unwrap();
        cx.append_child(body, form).unwrap();

        // Empty required number: valueMissing is true, badInput is false, placeholder shown.
        assert!(!cx.validity_flags(num).bad_input);
        assert!(cx.validity_flags(num).value_missing);
        assert!(cx.matches_placeholder_shown(num));

        // Incomplete user input "-" sets badInput, suppresses valueMissing and placeholder.
        cx.replace_by_user(num, 0, 0, "-");
        assert_eq!(cx.input_value(num).to_str(), "");
        assert_eq!(cx.text_control_display_value(num).to_str(), "-");
        let flags = cx.validity_flags(num);
        assert!(flags.bad_input);
        assert!(!flags.value_missing);
        assert!(!cx.validity_valid(num));
        assert_eq!(cx.validation_message(num), "Please enter a number.");
        assert!(!cx.matches_placeholder_shown(num));

        // Completing "-5" resolves badInput and collapses editing_value.
        cx.replace_by_user(num, 1, 1, "5");
        assert_eq!(cx.input_value(num).to_str(), "-5");
        assert_eq!(cx.text_control_display_value(num).to_str(), "-5");
        assert!(!cx.validity_flags(num).bad_input);
        assert!(cx.validity_valid(num));

        // Incomplete scientific notation "-5e" enters badInput again; "-5e2" exits.
        cx.replace_by_user(num, 2, 2, "e");
        assert_eq!(cx.input_value(num).to_str(), "");
        assert!(cx.validity_flags(num).bad_input);
        cx.replace_by_user(num, 3, 3, "2");
        assert_eq!(cx.input_value(num).to_str(), "-5e2");
        assert!(!cx.validity_flags(num).bad_input);

        // Clearing by user removes badInput and restores valueMissing + placeholder.
        cx.replace_by_user(num, 0, 4, "");
        assert!(!cx.validity_flags(num).bad_input);
        assert!(cx.validity_flags(num).value_missing);
        assert!(cx.matches_placeholder_shown(num));

        // Script `.value = ...` clears editing_value and badInput.
        cx.replace_by_user(num, 0, 0, "abc");
        assert!(cx.validity_flags(num).bad_input);
        cx.set_input_value(num, "12").unwrap();
        assert!(!cx.validity_flags(num).bad_input);
        assert_eq!(cx.text_control_display_value(num).to_str(), "12");
        assert!(!cx.can_undo(num));

        // Form reset clears editing_value, badInput, and undo stack.
        cx.replace_by_user(num, 2, 2, "x");
        assert!(cx.validity_flags(num).bad_input);
        assert!(cx.can_undo(num));
        cx.reset_form_controls(form);
        assert!(!cx.validity_flags(num).bad_input);
        assert_eq!(cx.text_control_display_value(num).to_str(), "");
        assert!(!cx.can_undo(num));

        // Changing type clears editing_value and badInput.
        cx.replace_by_user(num, 0, 0, "bad");
        assert!(cx.validity_flags(num).bad_input);
        cx.set_attribute(num, "type", "text");
        assert!(!cx.validity_flags(num).bad_input);
        assert!(!cx.can_undo(num));
    });
}

/// Each reason there is, as `validationMessage` tells it of a control made so.
fn every_message(dom: &mut Dom, doc: &elise::Persistent<dom::Node>) -> Vec<String> {
    dom.mutate(|cx| {
        let doc = doc.get(cx.gc);
        let mut out = Vec::new();
        let mut say = |control| out.push(cx.validation_message(control));
        for ty in ["text", "checkbox", "radio", "file"] {
            let control = input_of(cx, doc, ty);
            cx.set_attribute(control, "name", "n");
            cx.set_attribute(control, "required", "");
            say(control);
        }
        let select = el(cx, doc, "select");
        cx.set_attribute(select, "required", "");
        say(select);
        for ty in ["email", "url"] {
            let control = input_of(cx, doc, ty);
            cx.set_input_value(control, "nope").unwrap();
            say(control);
        }
        let pattern = input_of(cx, doc, "text");
        cx.set_attribute(pattern, "pattern", "a");
        cx.set_input_value(pattern, "b").unwrap();
        cx.set_pattern_result(pattern, true);
        say(pattern);

        for (name, limit, text) in [
            ("maxlength", "1", "ab"),
            ("maxlength", "2000", "x".repeat(2001).as_str()),
            ("minlength", "1500", "a"),
        ] {
            let control = el(cx, doc, "textarea");
            cx.replace_by_user(control, 0, 0, text);
            cx.set_attribute(control, name, limit);
            say(control);
        }

        let number = input_of(cx, doc, "number");
        cx.replace_by_user(number, 0, 0, "-");
        say(number);
        let number = input_of(cx, doc, "number");
        for (name, value) in [("min", "0.5"), ("max", "20000"), ("step", "6")] {
            cx.set_attribute(number, name, value);
        }
        for value in ["0", "20001", "7", "19999"] {
            cx.set_input_value(number, value).unwrap();
            say(number);
        }
        out
    })
}

#[test]
fn every_message_in_english() {
    let (mut dom, doc, _) = new_doc();
    assert_eq!(
        every_message(&mut dom, &doc),
        [
            "Please fill out this field.",
            "Please check this box if you want to proceed.",
            "Please select one of these options.",
            "Please select a file.",
            "Please select an item in the list.",
            "Please enter an email address.",
            "Please enter a URL.",
            "Please match the requested format.",
            "Please shorten this text to 1 character or less (you are currently using 2 characters).",
            "Please shorten this text to 2000 characters or less (you are currently using 2001 characters).",
            "Please lengthen this text to 1500 characters or more (you are currently using 1 character).",
            "Please enter a number.",
            "Value must be greater than or equal to 0.5.",
            "Value must be less than or equal to 20000.",
            "Please enter a valid value. The two nearest valid values are 6.5 and 12.5.",
            "Please select a valid value. The nearest valid value is 19998.5.",
        ]
    );
}

#[test]
fn every_message_in_the_users_language() {
    let (mut dom, doc, _) = new_doc();
    crate::user_reads(&mut dom, "zh-TW");
    let messages = every_message(&mut dom, &doc);
    assert_eq!(
        messages,
        [
            "請填寫這個欄位。",
            "如要繼續，請勾選這個方塊。",
            "請選取其中一個選項。",
            "請選取檔案。",
            "請在清單中選取一個項目。",
            "請輸入電子郵件地址。",
            "請輸入網址。",
            "請依照要求的格式填寫。",
            "請將這段文字縮短到 1 個字元以內（目前有 2 個）。",
            "請將這段文字縮短到 2000 個字元以內（目前有 2001 個）。",
            "請將這段文字加長到至少 1500 個字元（目前有 1 個）。",
            "請輸入數字。",
            // Without what keeps a value's direction: the page reads these.
            "值必須大於或等於 0.5。",
            "值必須小於或等於 20000。",
            "請輸入有效的值。最接近的兩個有效值是 6.5 和 12.5。",
            "請選取有效的值。最接近的有效值是 19998.5。",
        ]
    );
    // What the page said itself stays as it is.
    dom.mutate(|cx| {
        let control = input_of(cx, doc.get(cx.gc), "text");
        cx.set_custom_validity(control, "Taken");
        assert_eq!(cx.validation_message(control), "Taken");
    });
}
