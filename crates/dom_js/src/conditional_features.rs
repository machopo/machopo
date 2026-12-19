//! What a realm has by what its host decided of it, added after V8 made
//! its context and before any of its script runs (Blink's
//! `V8Initializer`'s per-context callbacks, and the
//! `InstallConditionalFeatures` at the end of `LocalWindowProxy::Initialize`
//! and of a worker's script controller's): the `SharedArrayBuffer`
//! constructor, with V8's `--enable-sharedarraybuffer-per-context`, only in
//! a realm with the cross-origin isolated capability; and whether it
//! compiles strings as script without asking its policies first.

use crate::state;

/// Whether `context`'s realm may have the `SharedArrayBuffer` constructor,
/// as V8 asks while `install` runs (Blink's
/// `SharedArrayBufferConstructorEnabledCallback`, `ToExecutionContext` of
/// the context and its `SharedArrayBufferTransferAllowed`): the
/// cross-origin isolated capability of the window or worker global its
/// global is. None for a context whose global isn't the DOM's.
pub(crate) fn shared_array_buffer_allowed(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> bool {
    let Some(mut scope) = state::scope(scope) else {
        return false;
    };
    let Some(global) = crate::window::global_of(&mut scope, context) else {
        return false;
    };
    let (state, _) = scope.state();
    state
        .dom
        .read(|cx| cx.context_cross_origin_isolated(cx.global_context(global.get(cx.gc))))
}

/// Whether `context`'s realm is a secure context (W3C Secure Contexts; Blink's
/// `ExecutionContext::IsSecureContext`), read using an existing isolate `scope`.
pub(crate) fn is_secure_context_in(
    scope: &mut state::Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> bool {
    let Some(global) = crate::window::global_of(scope, context) else {
        return false;
    };
    let (state, _) = scope.state();
    state
        .dom
        .read(|cx| cx.context_is_secure_context(cx.global_context(global.get(cx.gc))))
}

/// `context`'s realm, its capability set (a new realm's, or a window's
/// that a new document of its origin takes), has what that lets it have:
/// V8 asks `shared_array_buffer_allowed`, and adds the constructor to its
/// global if it may have one and has none (V8 adds and never takes away).
/// Also installs any `[SecureContext]` members on the `#[global]` interface
/// and its ancestor prototype chain when the context is secure.
/// `scope` holds no borrow of the isolate's state: the check reads it.
pub(crate) fn install(scope: &mut v8::PinScope<'_, '_>, context: v8::Local<'_, v8::Context>) {
    scope.install_conditional_features(context);
    if let Some(mut state_scope) = state::scope(scope) {
        apply_code_generation(&mut state_scope, context);
        if is_secure_context_in(&mut state_scope, context) {
            let kind = state_scope.state().0.kind;
            crate::templates::install_global_secure_members(&mut state_scope, context, kind);
        }
    }
}

/// `context`'s realm compiles strings as script without asking unless one
/// of its policies, a report-only one too, refuses them: then V8 asks
/// `string_compilation_allowed` each time (Blink's
/// `ScriptController::SetEvalForWorld`, as a policy comes). Most realms
/// have none: their `eval` costs nothing more.
pub(crate) fn apply_code_generation(
    scope: &mut state::Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) {
    let Some(global) = crate::window::global_of(scope, context) else {
        return;
    };
    let refuses = scope
        .state()
        .0
        .dom
        .read(|cx| cx.csp_refuses_string_compilation(cx.global_context(global.get(cx.gc))));
    context.set_allow_generation_from_strings(!refuses);
}

/// `document`'s policies began or ceased to refuse strings compiled as
/// script: its window's realm told (`apply_code_generation`). A window
/// with no wrapper yet has no realm to tell: its realm's install will.
pub(crate) fn code_generation_changed(
    scope: &mut state::Scope<'_, '_, '_>,
    document: &dom::NodeRoot,
) {
    let global = {
        let (state, mut no_gc) = scope.state_mut();
        state.dom.read(|cx| {
            let window = cx.window_of(document.get(cx.gc))?;
            no_gc.wrapper(cx.object_wrapper_edge(window.into()))
        })
    };
    let Some(context) = global.and_then(|global| global.get_creation_context(scope.scope())) else {
        return;
    };
    apply_code_generation(scope, context);
}

/// Whether `context`'s realm lets `source` be compiled as script, as V8
/// asks of a realm that compiles none unasked (`apply_code_generation`):
/// its policies' answer, each refusal told at the script that asked
/// (Blink's `ContentSecurityPolicyCodeGenerationCheck`). A context whose
/// global isn't the DOM's is never made to ask: let through.
pub(crate) fn string_compilation_allowed(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    source: v8::Local<'_, v8::String>,
) -> bool {
    compilation_allowed(scope, context, source, site::csp::EvalKind::Script)
}

/// Whether `context`'s realm lets WebAssembly be compiled, as V8 asks each
/// time (Blink's `WasmCodeGenerationCheckCallback`): its policies'
/// answer.
pub(crate) fn wasm_compilation_allowed(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    source: v8::Local<'_, v8::String>,
) -> bool {
    compilation_allowed(scope, context, source, site::csp::EvalKind::Wasm)
}

fn compilation_allowed(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    source: v8::Local<'_, v8::String>,
    kind: site::csp::EvalKind,
) -> bool {
    let Some(mut scope) = state::scope(scope) else {
        return true;
    };
    let Some(global) = crate::window::global_of(&mut scope, context) else {
        return true;
    };
    // Most realms have no policy (WebAssembly is asked of every one):
    // nothing read of the string or the stack for them.
    let asked = scope.state().0.dom.read(|cx| {
        !cx.context_content_security_policies(cx.global_context(global.get(cx.gc)))
            .is_empty()
    });
    if !asked {
        return true;
    }
    let source = source.to_rust_string_lossy(scope.scope());
    let place = state::script_place(&mut scope);
    let (state, _) = scope.state_mut();
    state.dom.mutate(|cx| {
        cx.csp_allows_string_compilation(cx.global_context(global.get(cx.gc)), kind, &source, place)
    })
}
