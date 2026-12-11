//! End-to-end JS exposure of `ValidityState` and constraint validation
//! members on form controls and `HTMLFormElement`.

use crate::env::Env;

#[test]
fn validity_interface_and_members_on_form_elements() {
    let mut env = Env::window("about:blank");
    let result = env.eval(
        r#"
        const tags = ['input', 'button', 'select', 'textarea', 'fieldset', 'output'];
        const form = document.createElement('form');
        const out = [
          typeof ValidityState,
          (() => { try { new ValidityState(); return 'ok'; } catch (e) { return e.name; } })(),
          typeof form.checkValidity,
          typeof form.reportValidity,
        ];
        for (const tag of tags) {
          const el = document.createElement(tag);
          out.push(
            tag,
            el.validity === el.validity,
            el.validity instanceof ValidityState,
            typeof el.willValidate,
            typeof el.validationMessage,
            typeof el.checkValidity,
            typeof el.setCustomValidity,
            typeof el.reportValidity,
          );
        }
        out.join(',');
        "#,
    );
    let mut expected = vec!["function", "TypeError", "function", "undefined"];
    for tag in [
        "input", "button", "select", "textarea", "fieldset", "output",
    ] {
        expected.extend([
            tag,
            "true",
            "true",
            "boolean",
            "string",
            "function",
            "function",
            "undefined",
        ]);
    }
    assert_eq!(result, expected.join(","));
}

#[test]
fn check_validity_events_and_custom_validity_coercion() {
    let mut env = Env::window("about:blank");
    let result = env.eval(
        r#"
        const root = document.createElement('html');
        const body = document.createElement('body');
        document.appendChild(root);
        root.appendChild(body);

        const form = document.createElement('form');
        form.noValidate = true;
        const a = document.createElement('input');
        a.id = 'a';
        a.required = true;
        const b = document.createElement('input');
        b.id = 'b';
        b.type = 'email';
        b.value = 'not-an-email';
        const c = document.createElement('input');
        c.id = 'c';
        c.required = true;
        c.disabled = true;
        form.appendChild(a);
        form.appendChild(b);
        form.appendChild(c);
        body.appendChild(form);

        const log = [];
        form.addEventListener('invalid', () => log.push('form-bubble'));
        a.oninvalid = (e) => {
          log.push(`a:${e.bubbles}:${e.cancelable}:${e.composed}:${e.isTrusted}`);
          e.preventDefault();
          // Fixing and detaching `b` during `a`'s listener must not cancel
          // `b`'s already-snapshotted `invalid` event.
          b.value = 'ok@example.com';
          b.remove();
        };
        b.addEventListener('invalid', () => log.push('b'));
        c.addEventListener('invalid', () => log.push('c'));

        const formOk = form.checkValidity();
        a.value = 'filled';
        const afterFix = form.checkValidity();
        const missingArg = (() => {
          try { a.setCustomValidity(); return 'ok'; } catch (e) { return e.name; }
        })();
        a.setCustomValidity(null);
        const nullMsg = a.validationMessage;
        const nullFlag = a.validity.customError;
        a.setCustomValidity('');
        const cleared = a.validity.valid && a.validationMessage === '';

        JSON.stringify({ formOk, afterFix, log, missingArg, nullMsg, nullFlag, cleared });
        "#,
    );
    assert_eq!(
        result,
        r#"{"formOk":false,"afterFix":true,"log":["a:false:true:false:true","b"],"missingArg":"TypeError","nullMsg":"null","nullFlag":true,"cleared":true}"#
    );
}
