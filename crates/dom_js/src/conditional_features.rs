//! What a realm has by what its host decided of it, added after V8 made
//! its context and before any of its script runs (Blink's
//! `V8Initializer`'s per-context callbacks, and the
//! `InstallConditionalFeatures` at the end of `LocalWindowProxy::Initialize`
//! and of a worker's script controller's): the `SharedArrayBuffer`
//! constructor, with V8's `--enable-sharedarraybuffer-per-context`, only in
//! a realm with the cross-origin isolated capability.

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
    if let Some(mut state_scope) = state::scope(scope)
        && is_secure_context_in(&mut state_scope, context)
    {
        let kind = state_scope.state().0.kind;
        crate::templates::install_global_secure_members(&mut state_scope, context, kind);
    }
}
