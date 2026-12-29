//! `StorageManager` (https://storage.spec.whatwg.org/, Blink's
//! `modules/quota`): a navigator's `storage`, a window's or a worker's.
//!
//! What a site stores and may is the browser's to tell. Nothing it stores is
//! kept from being cleared more than the rest: `persist()` is refused, as
//! Chrome refuses a site its user doesn't come to.

use dom::{ExecutionContext, Navigator, StorageManager};
use elise::{Gc, Persistent};
use protocol::StorageEstimate;

use crate::typed::{
    DictValue, Front, FrontTypes, OpFront, PendingBool, RetType, ScriptHost, no_prepared,
};
use crate::{ApiCx, ApiError, TypeDesc};

/// What Blink's messages of an opaque origin's errors say.
macro_rules! opaque_origin {
    ($method:literal) => {
        concat!(
            "Failed to execute '",
            $method,
            "' on 'StorageManager': The operation is not supported in this context."
        )
    };
}

/// Blink's, of a browser that couldn't tell.
const NOT_TOLD: &str = "Internal error when calculating storage usage.";

/// `Promise<StorageEstimate>`, the browser's answer to come.
pub struct PromiseOfStorageEstimate;

impl RetType for PromiseOfStorageEstimate {
    const DESC: TypeDesc = TypeDesc::Promise("StorageEstimate");
    type Ret<'gc> = u64;
    no_prepared!();
    type Pending<F: FrontTypes> = u64;

    fn give<'gc, O: OpFront>(_: &mut O, _: &ApiCx<'_, 'gc>, promise: u64) -> u64 {
        promise
    }

    fn finish<F: Front>(front: &mut F, promise: u64) {
        front.finish_pending_promise(promise, false);
    }
}

/// `navigator.storage`, the same each time.
pub(crate) fn navigator_storage<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Navigator>,
) -> Result<Gc<'gc, StorageManager>, ApiError> {
    Ok(cx.navigator_storage(this))
}

/// The execution context `this` is of, if it stores anything: an opaque
/// origin doesn't, and `message` says so.
fn context_that_stores<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, StorageManager>,
    message: &'static str,
) -> Result<Gc<'gc, ExecutionContext>, ApiError> {
    let context = cx.storage_manager_context(this);
    match cx.context_origin(context) {
        Some(url::Origin::Tuple(..)) => Ok(context),
        _ => Err(ApiError::type_error(message)),
    }
}

/// `estimate()`: a promise of what the browser says.
pub(crate) fn estimate<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, StorageManager>,
) -> Result<u64, ApiError> {
    let context = context_that_stores(cx, this, opaque_origin!("estimate"))?;
    let request = op
        .ask_storage_estimate(cx.context_loader_id(context))
        .ok_or_else(|| ApiError::type_error(NOT_TOLD))?;
    let promise = cx.new_promise_number();
    cx.storage_estimate_asked(context, request, promise);
    Ok(promise)
}

/// `persist()`: no.
pub(crate) fn persist<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, StorageManager>,
) -> Result<PendingBool, ApiError> {
    context_that_stores(cx, this, opaque_origin!("persist"))?;
    Ok(PendingBool::Resolved(false))
}

/// `persisted()`: no, as `persist()` is refused.
pub(crate) fn persisted<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, StorageManager>,
) -> Result<PendingBool, ApiError> {
    context_that_stores(cx, this, opaque_origin!("persisted"))?;
    Ok(PendingBool::Resolved(false))
}

/// The browser's answer to `context`'s request `request` (none: it couldn't
/// tell): its `estimate()`'s promise settled.
pub fn handle_storage_estimate<H: ScriptHost>(
    host: &mut H,
    context: &Persistent<ExecutionContext>,
    request: u64,
    estimate: Option<StorageEstimate>,
) {
    let promise = host.mutate(|cx| cx.take_storage_estimate(context.get(cx.gc), request));
    let Some(promise) = promise else {
        return;
    };
    match estimate {
        Some(estimate) => host.resolve_promise_with_dictionary(promise, members(estimate)),
        None => host.settle_promises(&[promise], Some(ApiError::type_error(NOT_TOLD))),
    }
}

/// WebIDL's `StorageEstimate`, with Chrome's `usageDetails`: only of what the
/// site uses.
fn members(
    StorageEstimate { indexed_db, quota }: StorageEstimate,
) -> Vec<(&'static str, DictValue)> {
    let mut details = Vec::new();
    if indexed_db > 0 {
        details.push(("indexedDB", bytes(indexed_db)));
    }
    vec![
        ("quota", bytes(quota)),
        ("usage", bytes(indexed_db)),
        ("usageDetails", DictValue::Object(details)),
    ]
}

#[expect(
    clippy::cast_precision_loss,
    reason = "WebIDL's `unsigned long long`, a Number to script: nearest is what it gives"
)]
fn bytes(count: u64) -> DictValue {
    DictValue::Number(count as f64)
}
