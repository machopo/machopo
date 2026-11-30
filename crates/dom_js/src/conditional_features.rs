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

/// `context`'s realm, its capability set (a new realm's, or a window's
/// that a new document of its origin takes), has what that lets it have:
/// V8 asks `shared_array_buffer_allowed`, and adds the constructor to its
/// global if it may have one and has none (V8 adds and never takes away).
/// `scope` holds no borrow of the isolate's state: the check reads it.
pub(crate) fn install(scope: &mut v8::PinScope<'_, '_>, context: v8::Local<'_, v8::Context>) {
    scope.install_conditional_features(context);
}
