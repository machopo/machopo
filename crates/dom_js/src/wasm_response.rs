//! A `Response` compiled to a `WebAssembly.Module` as it comes
//! (`WebAssembly.compileStreaming()` and `instantiateStreaming()`; Blink's
//! `V8WasmResponseExtensions`): V8 has the two functions and makes the
//! module and its promise, and asks here for the bytes.

use dom_api::ApiError;
use elise::Persistent;

use crate::state;

/// V8 has begun to compile what comes to `streaming`, for script that gave
/// `source`, or a promise of it (V8's `WasmStreamingCallback`, Blink's
/// `StreamFromResponseCallback`): the bytes come from its body, or the
/// promise script has is rejected.
pub(crate) fn compile_streaming(
    scope: &mut v8::PinScope<'_, '_>,
    source: v8::Local<'_, v8::Value>,
    mut streaming: v8::WasmStreaming<false>,
) {
    let Some(mut dom_scope) = state::scope(scope) else {
        return;
    };
    let taken = match response_of(&mut dom_scope, source) {
        Some(response) => dom_api::wasm_source(
            &mut crate::listeners::Host {
                scope: &mut dom_scope,
            },
            response,
        ),
        None => Err(ApiError::type_error(
            "Failed to execute 'compile' on 'WebAssembly': An argument must be provided, which \
             must be a Response or Promise<Response> object",
        )),
    };
    match taken {
        Ok(source) => {
            if !source.url.is_empty() {
                streaming.set_url(&source.url);
            }
            crate::streams::stream_to_wasm(scope, source.body, streaming);
        }
        Err(error) => {
            let reason = crate::front::rejection(&mut dom_scope, &error);
            streaming.abort(reason);
        }
    }
}

/// The `Response` that `value` is.
fn response_of(
    scope: &mut state::Scope<'_, '_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<Persistent<dom::Response>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let response = no_gc.unwrap::<dom::Response>(cx.gc, object)?;
        Some(Persistent::new(cx.gc, response))
    })
}
