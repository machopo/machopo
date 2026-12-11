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
    let mut expected = vec!["function", "TypeError", "function", "function"];
    for tag in [
        "input", "button", "select", "textarea", "fieldset", "output",
    ] {
        expected.extend([
            tag, "true", "true", "boolean", "string", "function", "function", "function",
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

#[test]
fn pattern_matching_v_flag_anchoring_and_isolation() {
    let mut env = Env::window("https://example.test/form");
    let result = env.eval(
        r#"
        const check = (attrs, value) => {
          const input = document.createElement('input');
          for (const [k, v] of Object.entries(attrs)) {
            input.setAttribute(k, v);
          }
          input.value = value;
          return {
            mismatch: input.validity.patternMismatch,
            valid: input.validity.valid,
            msg: input.validationMessage,
          };
        };

        // Full-match anchoring.
        const exact = check({ pattern: '[0-9]{3}' }, '123');
        const prefix = check({ pattern: '[0-9]{3}' }, '123x');
        const suffix = check({ pattern: '[0-9]{3}' }, 'x123');
        const emptyVal = check({ pattern: '[0-9]{3}' }, '');
        const emptyPatNonEmpty = check({ pattern: '' }, 'abc');
        const emptyPatEmpty = check({ pattern: '' }, '');

        // Unbalanced parentheses must fail raw compilation instead of escaping `^(?:...)$`.
        const escape = check({ pattern: 'a)(b' }, 'a');

        // Unicode-sets (`v` flag) syntax and stricter class-character escaping.
        const vUnescapedParen = check({ pattern: '[(]' }, '(');
        const vDiffMatch = check({ pattern: '[\\w--[0-9]]+' }, 'abc');
        const vDiffMismatch = check({ pattern: '[\\w--[0-9]]+' }, 'a1');
        const vEmojiMatch = check({ pattern: '\\p{RGI_Emoji}' }, '👨\u200d👩\u200d👧\u200d👦');
        const vEmojiMismatch = check({ pattern: '\\p{RGI_Emoji}' }, 'a');

        // `email` with `multiple` matches each comma-separated item, including empty tokens.
        const multiOk = check({ type: 'email', multiple: '', pattern: '[a-z]@[a-z]' }, 'a@b, c@d');
        const multiTrailingComma = check({ type: 'email', multiple: '', pattern: '[a-z]@[a-z]' }, 'a@b, ');
        const multiBadSecond = check({ type: 'email', multiple: '', pattern: '[a-z]@[a-z]' }, 'a@b, 1@2');

        // Barred (`disabled`) input still surfaces `validity.patternMismatch`.
        const disabled = document.createElement('input');
        disabled.pattern = '[0-9]+';
        disabled.value = 'abc';
        disabled.disabled = true;
        const disabledState = {
          willValidate: disabled.willValidate,
          mismatch: disabled.validity.patternMismatch,
          valid: disabled.validity.valid,
          msg: disabled.validationMessage,
          checked: disabled.checkValidity(),
        };

        // Detached document without a browsing context still evaluates `pattern`.
        const detachedDoc = document.implementation.createHTMLDocument('detached');
        const detached = detachedDoc.createElement('input');
        detached.pattern = 'xyz';
        detached.value = 'nope';
        const detachedMismatch = detached.validity.patternMismatch;

        // Author tampering with `RegExp.prototype.exec` does not break validation,
        // and capturing groups in `pattern` do not clobber the page realm's `RegExp.$1`.
        /(outer)/.exec('outer');
        const origExec = RegExp.prototype.exec;
        RegExp.prototype.exec = () => { throw new Error('tampered'); };
        const isolated = check({ pattern: '(inner)' }, 'inner');
        RegExp.prototype.exec = origExec;
        const dollar1 = RegExp.$1;

        // `form.checkValidity()` evaluates patterned controls before firing `invalid`.
        const form = document.createElement('form');
        const fi = document.createElement('input');
        fi.pattern = 'ok';
        fi.value = 'bad';
        let fired = 0;
        fi.addEventListener('invalid', () => { fired += 1; });
        form.appendChild(fi);
        const formOk = form.checkValidity();

        JSON.stringify({
          exact,
          prefix,
          suffix,
          emptyVal,
          emptyPatNonEmpty,
          emptyPatEmpty,
          escape,
          vUnescapedParen,
          vDiffMatch,
          vDiffMismatch,
          vEmojiMatch,
          vEmojiMismatch,
          multiOk,
          multiTrailingComma,
          multiBadSecond,
          disabledState,
          detachedMismatch,
          isolated,
          dollar1,
          formOk,
          fired,
        });
        "#,
    );
    assert_eq!(
        result,
        concat!(
            r#"{"exact":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""prefix":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""suffix":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""emptyVal":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""emptyPatNonEmpty":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""emptyPatEmpty":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""escape":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""vUnescapedParen":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""vDiffMatch":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""vDiffMismatch":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""vEmojiMatch":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""vEmojiMismatch":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""multiOk":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""multiTrailingComma":{"mismatch":true,"valid":false,"msg":"Please enter an email address."},"#,
            r#""multiBadSecond":{"mismatch":true,"valid":false,"msg":"Please match the requested format."},"#,
            r#""disabledState":{"willValidate":false,"mismatch":true,"valid":false,"msg":"","checked":true},"#,
            r#""detachedMismatch":true,"#,
            r#""isolated":{"mismatch":false,"valid":true,"msg":""},"#,
            r#""dollar1":"outer","formOk":false,"fired":1}"#,
        )
    );
}

#[test]
fn pattern_compile_cache_survives_gc_and_logs_invalid_once() {
    let mut env = Env::window("https://example.test/form");
    let compiles = |env: &mut Env| env.dom().read(|cx| cx.pattern_compiles_for_testing());

    env.eval(
        r#"
        globalThis.input = document.createElement('input');
        input.pattern = '[a-z]{3}';
        input.validity.patternMismatch;
        "#,
    );
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(0));

    let first = env.eval(
        r#"
        input.value = 'abc';
        [
          input.validity.patternMismatch,
          input.validity.valid,
          input.validationMessage,
          input.checkValidity(),
        ].join(',');
        "#,
    );
    assert_eq!(first, "false,true,,true");
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(1));

    env.full_gc();
    let reused = env.eval(
        r#"
        const bad = [];
        for (let i = 0; i < 10; i++) {
          input.value = 'ab1';
          if (!input.validity.patternMismatch) bad.push('expected-mismatch');
          input.value = 'xyz';
          if (input.validity.patternMismatch) bad.push('expected-match');
        }
        // Re-assigning the identical attribute value keeps the compiled regexp.
        input.setAttribute('pattern', '[a-z]{3}');
        if (input.validity.patternMismatch) bad.push('expected-same-pattern-match');
        bad.length;
        "#,
    );
    assert_eq!(reused, "0");
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(1));

    let changed = env.eval(
        r#"
        input.pattern = '[0-9]{3}';
        [input.validity.patternMismatch, (input.value = '987', input.validity.patternMismatch)].join(',');
        "#,
    );
    assert_eq!(changed, "true,false");
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(2));
    assert!(env.dom().take_console_notes().is_empty());

    let invalid = env.eval(
        r#"
        input.pattern = '[';
        const a = input.validity.patternMismatch;
        input.value = 'other';
        const b = input.validity.patternMismatch;
        input.value = 'third';
        const c = input.validity.valid;
        [a, b, c].join(',');
        "#,
    );
    assert_eq!(invalid, "false,false,true");
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(3));
    let notes = env.dom().take_console_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].source, dom::ConsoleSource::JavaScript);
    assert_eq!(notes[0].level, dom::ConsoleLevel::Error);
    assert!(
        notes[0]
            .text
            .starts_with("Pattern attribute value [ is not a valid regular expression: "),
        "unexpected console note: {}",
        notes[0].text
    );

    // Changing to another invalid pattern (wrapper escape) compiles and logs once more.
    assert_eq!(
        env.eval("input.pattern = 'a)(b'; String(input.validity.patternMismatch);"),
        "false"
    );
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(4));
    let notes = env.dom().take_console_notes();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .text
            .starts_with("Pattern attribute value a)(b is not a valid regular expression: "),
        "unexpected console note: {}",
        notes[0].text
    );

    // Removing `pattern` leaves a previously mismatching control valid.
    assert_eq!(
        env.eval(
            "input.pattern = 'only'; input.value = 'no'; const before = input.validity.patternMismatch; input.removeAttribute('pattern'); `${before},${input.validity.patternMismatch}`;",
        ),
        "true,false"
    );
}

#[test]
fn validity_and_range_selectors_flush_pattern_lazily() {
    let mut env = Env::window("https://example.test/selectors");
    let compiles = |env: &mut Env| env.dom().read(|cx| cx.pattern_compiles_for_testing());

    let before_query = env.eval(
        r#"
        globalThis.form = document.createElement('form');
        globalThis.fs = document.createElement('fieldset');
        globalThis.input = document.createElement('input');
        input.pattern = '[0-9]{3}';
        input.value = 'abc';
        fs.appendChild(input);
        form.appendChild(fs);
        [
          input.matches('input'),
          input.matches('[pattern]'),
          input.matches(':in-range'),
          form.querySelector('input') === input,
        ].join(',');
        "#,
    );
    assert_eq!(before_query, "true,true,false,true");
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(0));

    let after_query = env.eval(
        r#"
        const s1 = input.matches(':invalid');
        const s2 = input.webkitMatchesSelector(':not(:valid)');
        const s3 = input.closest('fieldset:invalid') === fs;
        const s4 = input.closest('form:invalid') === form;
        input.pattern = '[a-z]{3}';
        const s5 = form.querySelector('input:valid') === input;
        const s6 = form.querySelectorAll(':valid').length;
        const num = document.createElement('input');
        num.type = 'number';
        num.min = '1';
        num.max = '5';
        num.value = '9';
        const r1 = num.matches(':out-of-range');
        num.value = '3';
        const r2 = num.matches(':in-range');
        const rng = document.createElement('input');
        rng.type = 'range';
        const r3 = rng.matches(':in-range');
        JSON.stringify({ s1, s2, s3, s4, s5, s6, r1, r2, r3 });
        "#,
    );
    assert_eq!(
        after_query,
        r#"{"s1":true,"s2":true,"s3":true,"s4":true,"s5":true,"s6":2,"r1":true,"r2":true,"r3":true}"#
    );
    assert_eq!(compiles(&mut env), cfg!(debug_assertions).then_some(2));
}

#[test]
fn report_validity_and_user_validity_end_to_end() {
    let mut env = Env::window("https://example.test/validate");
    let result = env.eval(
        r#"
        const root = document.createElement('html');
        const body = document.createElement('body');
        document.appendChild(root);
        root.appendChild(body);

        const form = document.createElement('form');
        const fs = document.createElement('fieldset');
        const input = document.createElement('input');
        input.name = 'code';
        input.required = true;
        input.pattern = '[A-Z]{3}';
        const submitBtn = document.createElement('button');
        submitBtn.type = 'submit';
        const bypassBtn = document.createElement('button');
        bypassBtn.type = 'submit';
        bypassBtn.formNoValidate = true;
        fs.appendChild(input);
        form.appendChild(fs);
        form.appendChild(submitBtn);
        form.appendChild(bypassBtn);
        body.appendChild(form);

        let submits = 0;
        let invalids = 0;
        let inSubmit = false;
        let reentrantRan = false;
        form.addEventListener('submit', (e) => {
          e.preventDefault();
          submits += 1;
        });
        input.addEventListener('invalid', () => {
          invalids += 1;
          if (inSubmit && !reentrantRan) {
            reentrantRan = true;
            form.requestSubmit();
          }
        });

        const before = input.matches(':user-invalid');
        const reportRes = form.reportValidity();
        const afterReport = input.matches(':user-invalid');
        inSubmit = true;
        form.requestSubmit();
        inSubmit = false;
        const afterBlockedSubmit = [
          submits,
          invalids,
          input.matches(':user-invalid'),
          form.matches(':user-invalid'),
          fs.matches(':user-invalid'),
        ];
        // Changing to a non-matching pattern value lazily flushes when queried via `:user-invalid`.
        input.value = 'abc';
        const patternUserInvalid = input.matches(':user-invalid');
        input.value = 'ABC';
        const patternUserValid = input.matches(':user-valid');
        form.reset();
        const afterReset = input.matches(':user-valid') || input.matches(':user-invalid');
        form.requestSubmit(bypassBtn);
        const afterBypass = [submits, input.matches(':user-invalid')];
        input.value = 'XYZ';
        submitBtn.click();
        const afterValid = [submits, input.matches(':user-valid')];
        JSON.stringify({
          before,
          reportRes,
          afterReport,
          afterBlockedSubmit,
          patternUserInvalid,
          patternUserValid,
          afterReset,
          afterBypass,
          afterValid,
        });
        "#,
    );
    assert_eq!(
        result,
        r#"{"before":false,"reportRes":false,"afterReport":false,"afterBlockedSubmit":[0,2,true,false,false],"patternUserInvalid":true,"patternUserValid":true,"afterReset":false,"afterBypass":[1,false],"afterValid":[2,true]}"#
    );
    assert_eq!(
        env.dom().read(|cx| cx.pattern_compiles_for_testing()),
        cfg!(debug_assertions).then_some(1)
    );
}
