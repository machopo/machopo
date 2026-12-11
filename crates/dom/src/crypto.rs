//! A realm's `crypto`, `crypto.subtle`, and `CryptoKey` (W3C Web Cryptography
//! API; Blink's `modules/crypto`): `Crypto` and `SubtleCrypto` are lazily
//! allocated singletons owned by their `ExecutionContext`. Normalized crypto
//! jobs are handed off immediately through `Dom::set_crypto_submitter` (falling
//! back to an in-DOM queue when no submitter is attached in unit tests), and
//! completed outcomes are queued back as `ElementTaskKind::Crypto`.

use std::sync::Arc;

use elise::{External, Gc, GcObject, JsEdge, Member, Persistent};

use crate::{Cx, Dom, ExecutionContext, sites};

/// Host callback receiving normalized off-thread Web Crypto jobs immediately
/// after synchronous validation and `BufferSource` snapshotting.
pub type CryptoSubmitter = Box<dyn Fn(webcrypto::CryptoJob)>;

/// Completed result (or Web Crypto error) of a background `webcrypto::CryptoJob`.
pub type CryptoOutcome = Result<webcrypto::CryptoResult, webcrypto::CryptoError>;

pub(crate) struct PendingCrypto {
    context: Persistent<ExecutionContext>,
    promise: u64,
    outcome: Option<CryptoOutcome>,
}

#[derive(GcObject)]
pub struct Crypto {
    context: Member<ExecutionContext>,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct SubtleCrypto {
    context: Member<ExecutionContext>,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct CryptoKey {
    data: External<Arc<webcrypto::KeyData>>,
    algorithm_cache: JsEdge,
    usages_cache: JsEdge,
    wrapper: JsEdge,
}

impl<'gc> Cx<'_, 'gc> {
    /// `context`'s `crypto`, the same object each time.
    pub fn context_crypto(&self, context: Gc<'gc, ExecutionContext>) -> Gc<'gc, Crypto> {
        if let Some(crypto) = context.crypto.get(self.gc) {
            return crypto;
        }
        let crypto = self.gc.alloc_in(
            &sites::OTHER,
            CryptoInit {
                context: Some(context),
                wrapper: (),
            },
        );
        context.crypto.set(self.gc, Some(crypto));
        crypto
    }

    /// `crypto`'s `[SameObject]` `SubtleCrypto` instance for its owning context.
    pub fn crypto_subtle(&self, crypto: Gc<'gc, Crypto>) -> Option<Gc<'gc, SubtleCrypto>> {
        let context = crypto.context.get(self.gc)?;
        Some(self.context_subtle_crypto(context))
    }

    /// `context`'s `crypto.subtle`, lazily created and reused on subsequent reads.
    pub fn context_subtle_crypto(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, SubtleCrypto> {
        if let Some(subtle) = context.subtle_crypto.get(self.gc) {
            return subtle;
        }
        let subtle = self.gc.alloc_in(
            &sites::OTHER,
            SubtleCryptoInit {
                context: Some(context),
                wrapper: (),
            },
        );
        context.subtle_crypto.set(self.gc, Some(subtle));
        subtle
    }

    /// The `ExecutionContext` that owns `subtle`.
    pub fn subtle_crypto_context(
        &self,
        subtle: Gc<'gc, SubtleCrypto>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        subtle.context.get(self.gc)
    }

    /// Allocates a new `CryptoKey` wrapping immutable `data`, with empty lazy
    /// JS cache edges for `.algorithm` and `.usages`.
    pub fn create_crypto_key(&self, data: Arc<webcrypto::KeyData>) -> Gc<'gc, CryptoKey> {
        self.gc.alloc_in(
            &sites::OTHER,
            CryptoKeyInit {
                data: External::new(data),
                algorithm_cache: (),
                usages_cache: (),
                wrapper: (),
            },
        )
    }

    /// Clones the immutable backing [`webcrypto::KeyData`] handle of `key`.
    pub fn crypto_key_data(&self, key: Gc<'gc, CryptoKey>) -> Arc<webcrypto::KeyData> {
        Arc::clone(&key.into_ref().data)
    }

    /// Cached JS object edge for `CryptoKey.prototype.algorithm`.
    pub fn crypto_key_algorithm_edge(&self, key: Gc<'gc, CryptoKey>) -> &'gc JsEdge {
        &key.into_ref().algorithm_cache
    }

    /// Cached frozen JS array edge for `CryptoKey.prototype.usages`.
    pub fn crypto_key_usages_edge(&self, key: Gc<'gc, CryptoKey>) -> &'gc JsEdge {
        &key.into_ref().usages_cache
    }

    /// Records a pending Web Crypto operation for `context`, immediately hands
    /// it to the installed submitter (or queues it locally when none is set),
    /// and returns the promise identifier allocated for its settlement.
    pub fn request_crypto(
        &self,
        context: Gc<'gc, ExecutionContext>,
        op: webcrypto::CryptoOp,
    ) -> u64 {
        let promise = self.new_promise_number();
        let id = self.changes.crypto_jobs_made.get().wrapping_add(1);
        self.changes.crypto_jobs_made.set(id);
        self.changes.crypto_pending.borrow_mut().insert(
            id,
            PendingCrypto {
                context: Persistent::new(self.gc, context),
                promise,
                outcome: None,
            },
        );
        let job = webcrypto::CryptoJob { id, op };
        if let Some(submitter) = &self.changes.crypto_submitter {
            submitter(job);
        } else {
            let mut jobs = self.changes.crypto_jobs.take();
            jobs.push(job);
            self.changes.crypto_jobs.set(jobs);
        }
        promise
    }

    /// Stores the off-thread `outcome` for job `id` and queues
    /// `ElementTaskKind::Crypto(id)` on the originating execution context.
    pub fn crypto_ready(&self, id: u64, outcome: CryptoOutcome) {
        let context = {
            let mut pending = self.changes.crypto_pending.borrow_mut();
            let Some(entry) = pending.get_mut(&id) else {
                return;
            };
            entry.outcome = Some(outcome);
            entry.context.get(self.gc)
        };
        self.push_context_task(context, crate::window::CRYPTO, id);
    }

    /// Removes and returns the promise identifier and finished `CryptoOutcome`
    /// for job `id` when its `ElementTaskKind::Crypto` task executes.
    pub fn take_crypto_result(&self, id: u64) -> Option<(u64, CryptoOutcome)> {
        let entry = self.changes.crypto_pending.borrow_mut().remove(&id)?;
        Some((entry.promise, entry.outcome?))
    }

    pub(crate) fn crypto_wrapper_edge(&self, crypto: Gc<'gc, Crypto>) -> &'gc JsEdge {
        &crypto.into_ref().wrapper
    }

    pub(crate) fn subtle_crypto_wrapper_edge(&self, subtle: Gc<'gc, SubtleCrypto>) -> &'gc JsEdge {
        &subtle.into_ref().wrapper
    }

    pub(crate) fn crypto_key_wrapper_edge(&self, key: Gc<'gc, CryptoKey>) -> &'gc JsEdge {
        &key.into_ref().wrapper
    }
}

impl Dom {
    /// Installs the host callback used by [`Cx::request_crypto`] to submit
    /// normalized Web Crypto jobs directly to the renderer's `CryptoWorker`.
    /// Without one, jobs stay queued for [`Self::take_crypto_jobs`] (tests).
    pub fn set_crypto_submitter(&mut self, submitter: CryptoSubmitter) {
        self.changes.crypto_submitter = Some(submitter);
    }

    /// Drains queued Web Crypto jobs accumulated when no submitter is installed.
    pub fn take_crypto_jobs(&self) -> Vec<webcrypto::CryptoJob> {
        self.changes.crypto_jobs.take()
    }
}
