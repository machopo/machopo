//! The locale `Intl` has unless a script says one: what the browser says, not
//! the machine's.

use bindings::V8PerIsolateData;

/// The locale of each kind of `Intl`'s objects in a new isolate, and a number
/// as it writes it.
fn seen() -> String {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let source = "[Intl.DateTimeFormat, Intl.NumberFormat, Intl.Collator]
        .map(format => new format().resolvedOptions().locale).join() + ' ' + (1234.5).toLocaleString()";
    let source = v8::String::new(scope, source).unwrap();
    let script = v8::Script::compile(scope, source, None).unwrap();
    let value = script.run(scope).unwrap();
    value.to_rust_string_lossy(scope)
}

/// One test: the locale is the whole process's.
#[test]
fn the_default_locale_is_what_the_browser_says() {
    // Whatever language this machine is in.
    assert_eq!(seen(), "en-US,en-US,en-US 1,234.5");
    bindings::set_default_locale("de");
    assert_eq!(seen(), "de,de,de 1.234,5");
    bindings::set_default_locale("zh-TW");
    assert_eq!(seen(), "zh-TW,zh-TW,zh-TW 1,234.5");
    bindings::set_default_locale("en-US");
    assert_eq!(seen(), "en-US,en-US,en-US 1,234.5");
}
