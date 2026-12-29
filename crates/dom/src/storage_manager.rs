//! A navigator's `storage` (Storage's `StorageManager`, Blink's
//! `modules/quota/storage_manager.h`), a window's or a worker's: the same
//! object each time, which the navigator keeps. What its site stores is the
//! browser's to tell: the `estimate()`s waiting for that are their execution
//! context's.

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{Cx, ExecutionContext, Navigator, sites};

#[derive(GcObject)]
pub struct StorageManager {
    context: Member<ExecutionContext>,
    wrapper: JsEdge,
}

/// An `estimate()` waiting for the browser's answer.
pub(crate) struct AskedEstimate {
    request: u64,
    /// The number of its pending promise.
    promise: u64,
}

impl<'gc> Cx<'_, 'gc> {
    /// `navigator`'s `storage`, the same each time.
    pub fn navigator_storage(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, StorageManager> {
        if let Some(storage) = navigator.storage.get(self.gc) {
            return storage;
        }
        let storage = self.gc.alloc_in(
            &sites::OTHER,
            StorageManagerInit {
                context: Some(self.navigator_context(navigator)),
                wrapper: (),
            },
        );
        navigator.storage.set(self.gc, Some(storage));
        storage
    }

    /// The execution context of the realm `storage` is of.
    pub fn storage_manager_context(
        &self,
        storage: Gc<'gc, StorageManager>,
    ) -> Gc<'gc, ExecutionContext> {
        storage
            .context
            .get(self.gc)
            .expect("a navigator's execution context")
    }

    /// `context` waits for the answer to its request `request`, for the
    /// pending promise numbered `promise`.
    pub fn storage_estimate_asked(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request: u64,
        promise: u64,
    ) {
        let asked = context.into_ref().storage_estimates.get();
        let mut waiting = asked.take();
        waiting.push(AskedEstimate { request, promise });
        asked.set(waiting);
    }

    /// Whether `context` waits for the answer to an `estimate()`'s request
    /// `request`.
    pub fn awaits_storage_estimate(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request: u64,
    ) -> bool {
        let asked = context.into_ref().storage_estimates.get();
        let waiting = asked.take();
        let found = waiting.iter().any(|asked| asked.request == request);
        asked.set(waiting);
        found
    }

    /// The promise `context`'s request `request` is for, which waits no more.
    pub fn take_storage_estimate(
        &self,
        context: Gc<'gc, ExecutionContext>,
        request: u64,
    ) -> Option<u64> {
        let asked = context.into_ref().storage_estimates.get();
        let mut waiting = asked.take();
        let promise = waiting
            .iter()
            .position(|asked| asked.request == request)
            .map(|index| waiting.remove(index).promise);
        asked.set(waiting);
        promise
    }

    pub(crate) fn storage_manager_wrapper_edge(
        &self,
        storage: Gc<'gc, StorageManager>,
    ) -> &'gc JsEdge {
        &storage.into_ref().wrapper
    }
}
