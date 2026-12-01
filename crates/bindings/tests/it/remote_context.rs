//! V8's remote context (`Context::new_remote`) and remote instance
//! (`FunctionTemplate::new_remote_instance`), which a window and a
//! `Location` of a frame in another process are made of (Blink's
//! `RemoteWindowProxy`): what the DOM's bindings rely on of them. A global
//! proxy is the same object as its window goes from a context to none and
//! back (HTML's `WindowProxy`, whose identity is its browsing context's),
//! and with no context every access goes to its template's access check
//! handlers, whatever the accessing context's security token.

#![allow(unsafe_code, reason = "V8's access check callback is an extern fn")]

use bindings::V8PerIsolateData;

/// Refuses every access, as a window of another origin's does.
unsafe extern "C" fn refuse(
    _: v8::Local<v8::Context>,
    _: v8::Local<v8::Object>,
    _: v8::Local<v8::Value>,
) -> bool {
    false
}

/// A refused read gives `intercepted:<name>`.
fn named_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Name>,
    _: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Ok(name) = v8::Local::<v8::String>::try_from(name) else {
        return v8::Intercepted::kNo;
    };
    let name = name.to_rust_string_lossy(scope);
    let told = v8::String::new(scope, &format!("intercepted:{name}")).unwrap();
    rv.set(told.into());
    v8::Intercepted::kYes
}

/// A template whose instances have the access check and the getter.
fn template<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::FunctionTemplate> {
    let function = v8::FunctionTemplate::new(
        scope,
        |_: &mut v8::PinScope, _: v8::FunctionCallbackArguments, _: v8::ReturnValue| {},
    );
    function
        .instance_template(scope)
        .set_access_check_callback_and_handler(
            refuse,
            v8::NamedPropertyHandlerConfiguration::new().getter(named_get),
            v8::IndexedPropertyHandlerConfiguration::new(),
            None,
        );
    function
}

/// `source`'s value in `context`, as a string; `threw <exception>` if it
/// threw.
fn eval(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    source: &str,
) -> String {
    let scope = &mut v8::ContextScope::new(scope, context);
    v8::tc_scope!(let tc, scope);
    let code = v8::String::new(tc, source).unwrap();
    let result = v8::Script::compile(tc, code, None).and_then(|script| script.run(tc));
    match result {
        Some(value) => value.to_rust_string_lossy(tc),
        None => {
            let thrown = tc.exception().map(|e| e.to_rust_string_lossy(tc));
            format!("threw {}", thrown.unwrap_or_default())
        }
    }
}

/// Sets `main`'s global's `name` to `value`.
fn hold(
    scope: &mut v8::PinScope<'_, '_>,
    main: v8::Local<'_, v8::Context>,
    name: &str,
    value: v8::Local<'_, v8::Value>,
) {
    let key = v8::String::new(scope, name).unwrap();
    main.global(scope).set(scope, key.into(), value).unwrap();
}

#[test]
fn a_global_proxy_is_the_same_object_from_a_context_to_none_and_back() {
    let mut data = V8PerIsolateData::new();
    v8::scope!(let scope, data.isolate());
    let main = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, main);
    let global_template = template(scope).instance_template(scope);
    let options = |global_object| v8::ContextOptions {
        global_template: Some(global_template),
        global_object,
        ..Default::default()
    };

    // A window of a context, held by another of another security token.
    let first = v8::Context::new(scope, options(None));
    assert_eq!(eval(scope, first, "globalThis.x = 1; 'own:' + x"), "own:1");
    let proxy = first.global(scope);
    hold(scope, main, "w", proxy.into());
    assert_eq!(eval(scope, main, "String(w.x)"), "intercepted:x");

    // To no context: the proxy given is the one returned, and V8 detaches
    // it itself.
    let remote = v8::Context::new_remote(scope, global_template, Some(proxy.into()))
        .expect("a remote context");
    assert!(remote.strict_equals(proxy.into()));
    hold(scope, main, "w2", remote.into());
    assert_eq!(eval(scope, main, "String(w === w2)"), "true");
    assert_eq!(eval(scope, main, "String(w.x)"), "intercepted:x");
    assert_eq!(eval(scope, main, "typeof w"), "object");

    // To a context again: a new realm, of the same proxy.
    let second = v8::Context::new(scope, options(Some(remote.into())));
    let second_global = second.global(scope);
    assert!(second_global.strict_equals(proxy.into()));
    assert_eq!(
        eval(
            scope,
            second,
            "globalThis.y = 5; 'own:' + y + ' x:' + typeof x"
        ),
        "own:5 x:undefined"
    );
    assert_eq!(eval(scope, main, "String(w.y)"), "intercepted:y");
    // Of the same security token, it is the realm's global that is read.
    let token = v8::String::new(scope, "same").unwrap();
    main.set_security_token(token.into());
    second.set_security_token(token.into());
    assert_eq!(eval(scope, main, "String(w.y)"), "5");

    // To no context once more: the handlers answer whatever the token.
    let again = v8::Context::new_remote(scope, global_template, Some(second_global.into()))
        .expect("a remote context");
    assert!(again.strict_equals(proxy.into()));
    assert_eq!(eval(scope, main, "String(w.y)"), "intercepted:y");
}

#[test]
fn a_window_that_starts_with_no_context_keeps_its_proxy_when_it_gets_one() {
    let mut data = V8PerIsolateData::new();
    v8::scope!(let scope, data.isolate());
    let main = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, main);
    let global_template = template(scope).instance_template(scope);
    let remote = v8::Context::new_remote(scope, global_template, None).expect("a remote context");
    hold(scope, main, "r", remote.into());
    assert_eq!(eval(scope, main, "String(r.z)"), "intercepted:z");
    let local = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template: Some(global_template),
            global_object: Some(remote.into()),
            ..Default::default()
        },
    );
    assert!(local.global(scope).strict_equals(remote.into()));
}

#[test]
fn a_remote_instance_answers_through_its_handlers() {
    let mut data = V8PerIsolateData::new();
    v8::scope!(let scope, data.isolate());
    let main = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, main);
    let location = template(scope)
        .new_remote_instance(scope)
        .expect("a remote instance");
    hold(scope, main, "l", location.into());
    assert_eq!(eval(scope, main, "String(l.href)"), "intercepted:href");
}
