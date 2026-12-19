//! What V8 asks as script compiles a string or WebAssembly
//! (`set_code_generation_checks`): a realm that compiles strings unasked
//! asks nothing; one that doesn't asks its check of each string, and of
//! nothing that isn't one (no code: handed back); WebAssembly is asked in
//! every realm.

use std::cell::RefCell;

use bindings::{ScriptState, V8PerIsolateData};

thread_local! {
    /// What the checks were asked, in order.
    static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Lets every string be but `'refused'`.
fn strings(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::Local<'_, v8::Context>,
    source: v8::Local<'_, v8::String>,
) -> bool {
    let source = source.to_rust_string_lossy(scope);
    let allowed = source != "'refused'";
    ASKED.with_borrow_mut(|asked| asked.push(format!("string {source}")));
    allowed
}

/// Lets no module be.
fn wasm(
    scope: &mut v8::PinScope<'_, '_>,
    _: v8::Local<'_, v8::Context>,
    source: v8::Local<'_, v8::String>,
) -> bool {
    let source = source.to_rust_string_lossy(scope);
    ASKED.with_borrow_mut(|asked| asked.push(format!("wasm {source:?}")));
    false
}

#[test]
fn a_realm_asks_of_strings_only_while_it_compiles_none_unasked() {
    ASKED.take();
    let mut data = V8PerIsolateData::new();
    let state = ScriptState::new(&mut data);
    bindings::set_code_generation_checks(data.isolate(), strings, wasm);
    let run = |data: &mut V8PerIsolateData, source: &str| {
        state.evaluate_classic_script(data, source).unwrap()
    };
    assert_eq!(run(&mut data, "eval('1 + 1')"), "2");
    assert!(ASKED.take().is_empty());

    {
        let isolate = data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, state.context());
        context.set_allow_generation_from_strings(false);
    }
    assert_eq!(run(&mut data, "eval('2 + 2')"), "4");
    assert_eq!(run(&mut data, "eval(5)"), "5");
    assert_eq!(
        run(
            &mut data,
            "try { eval(\"'refused'\"); 'ran' } catch (e) { String(e) }"
        ),
        "EvalError: Code generation from strings disallowed for this context"
    );
    assert_eq!(
        run(
            &mut data,
            "try { new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])); \
             'compiled' } catch (e) { e.name }"
        ),
        "CompileError"
    );
    assert_eq!(
        ASKED.take(),
        ["string 2 + 2", "string 'refused'", "wasm \"\""]
    );
}
