//! Per-local-root in-process `BeginFrame` observer table and client handles
//! (lightweight in-process analogue of Blink's `BeginFrameProvider`).
//!
//! Each local root's [`ProxyImpl`](crate::proxy_impl::ProxyImpl) owns a
//! [`BeginFrameObservers`] table so dedicated workers (and their nested
//! dedicated workers) share that local root's VSync cadence directly from the
//! compositor thread without waking an idle main thread or allocating extra
//! cross-process `FrameSinkId`s.

use std::sync::Arc;
use std::time::Instant;

use base::AtomicSequenceNumber;
use crossbeam_channel::Sender;
use protocol::LocalFrameToken;
use protocol::viz::BeginFrameArgs;

use crate::proxy_main::CompositorTask;

/// Callback invoked on the compositor thread when a subscribed observer is
/// eligible for a `BeginFrame`. Must be non-blocking (typically posts a task
/// onto the observer's own scheduler).
pub type BeginFrameNotify = Box<dyn Fn(BeginFrameArgs, Instant) + Send + 'static>;

/// Opaque unique identifier for a registered `BeginFrame` observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ObserverId(u64);

impl ObserverId {
    #[cfg(test)]
    pub(crate) fn from_raw(id: u64) -> Self {
        Self(id)
    }
}

/// Compositor-thread mutation targeting a local root's [`BeginFrameObservers`].
pub(crate) enum ObserverOp {
    Register {
        id: ObserverId,
        notify: BeginFrameNotify,
        needs: bool,
    },
    SetNeeds {
        id: ObserverId,
        needs: bool,
    },
    Done {
        id: ObserverId,
        needs_next: bool,
    },
    Unregister {
        id: ObserverId,
    },
}

struct Entry {
    id: ObserverId,
    notify: BeginFrameNotify,
    needs: bool,
    in_flight: bool,
}

/// Impl-side registry tracking non-main-thread `BeginFrame` subscribers for a
/// single local root.
///
/// Kept in registration order (`Vec`) because a tab typically has only a
/// handful of active workers, giving deterministic fan-out order with zero
/// hashing overhead.
#[derive(Default)]
pub(crate) struct BeginFrameObservers {
    entries: Vec<Entry>,
}

impl BeginFrameObservers {
    /// Applies an [`ObserverOp`] posted by a [`BeginFrameSubscription`].
    pub(crate) fn apply(&mut self, op: ObserverOp) {
        match op {
            ObserverOp::Register { id, notify, needs } => self.register(id, notify, needs),
            ObserverOp::SetNeeds { id, needs } => self.set_needs(id, needs),
            ObserverOp::Done { id, needs_next } => self.done(id, needs_next),
            ObserverOp::Unregister { id } => {
                self.unregister(id);
            }
        }
    }

    pub(crate) fn register(&mut self, id: ObserverId, notify: BeginFrameNotify, needs: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.notify = notify;
            entry.needs = needs;
            entry.in_flight = false;
        } else {
            self.entries.push(Entry {
                id,
                notify,
                needs,
                in_flight: false,
            });
        }
    }

    pub(crate) fn set_needs(&mut self, id: ObserverId, needs: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.needs = needs;
        }
    }

    pub(crate) fn done(&mut self, id: ObserverId, needs_next: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.in_flight = false;
            entry.needs = needs_next;
        }
    }

    pub(crate) fn unregister(&mut self, id: ObserverId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    /// Fans out a `BeginFrame` to every subscriber that wants one and is not
    /// still running an earlier frame (per-observer backpressure).
    pub(crate) fn dispatch(&mut self, args: BeginFrameArgs, frame_time: Instant) {
        for entry in &mut self.entries {
            if entry.needs && !entry.in_flight {
                entry.in_flight = true;
                (entry.notify)(args, frame_time);
            }
        }
    }

    /// Whether any observer requires Viz to keep sending `BeginFrame`s.
    ///
    /// - Under real or 60 Hz software VSync (`!wait_for_all_pipeline_stages`),
    ///   staying active whenever `entry.needs` is true avoids toggling the OS
    ///   display link off and back on every frame during continuous animation;
    ///   `in_flight` still prevents piling frames onto a slow observer.
    /// - Under headless back-to-back virtual frames
    ///   (`wait_for_all_pipeline_stages`), pausing while all needing observers
    ///   are `in_flight` stops Viz from spinning through virtual frames before
    ///   the observer thread runs, without blocking `begin_frame_pending`
    ///   (avoiding deadlocks if a callback waits on the main thread).
    pub(crate) fn wants_begin_frame(&self, wait_for_all_pipeline_stages: bool) -> bool {
        if wait_for_all_pipeline_stages {
            self.entries
                .iter()
                .any(|entry| entry.needs && !entry.in_flight)
        } else {
            self.entries.iter().any(|entry| entry.needs)
        }
    }
}

/// Cheap, cloneable factory handed from [`CompositorHandle`](crate::CompositorHandle)
/// to worker registries so workers can subscribe to their owning local root's
/// `BeginFrame` stream without routing through the renderer main thread.
#[derive(Clone)]
pub struct BeginFrameRegistrar {
    tx: Sender<CompositorTask>,
    next_id: Arc<AtomicSequenceNumber<u64>>,
}

impl BeginFrameRegistrar {
    pub(crate) fn new(tx: Sender<CompositorTask>, next_id: Arc<AtomicSequenceNumber<u64>>) -> Self {
        Self { tx, next_id }
    }

    /// Creates a lazy subscription bound to `local_root`. Nothing is posted to
    /// the compositor thread until [`BeginFrameSubscription::set_needs`] is
    /// first called with `true`, so workers that never animate pay zero
    /// compositor overhead.
    pub fn subscribe(
        &self,
        local_root: LocalFrameToken,
        notify: BeginFrameNotify,
    ) -> BeginFrameSubscription {
        BeginFrameSubscription {
            tx: self.tx.clone(),
            local_root,
            id: ObserverId(self.next_id.get_next()),
            notify: Some(notify),
            registered: false,
            last_needs: false,
        }
    }
}

/// Single-owner subscription handle held on a worker thread. Unregisters
/// automatically on [`Drop`] if it was ever registered.
pub struct BeginFrameSubscription {
    tx: Sender<CompositorTask>,
    local_root: LocalFrameToken,
    id: ObserverId,
    notify: Option<BeginFrameNotify>,
    registered: bool,
    last_needs: bool,
}

impl BeginFrameSubscription {
    /// Updates whether this subscriber wants upcoming `BeginFrame` ticks.
    /// Deduplicates unchanged values so callers can call it at the end of
    /// every task cheaply.
    pub fn set_needs(&mut self, needs: bool) {
        if !self.registered {
            if !needs {
                return;
            }
            let Some(notify) = self.notify.take() else {
                return;
            };
            self.registered = true;
            self.last_needs = true;
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.tx.send(CompositorTask::Observer(
                self.local_root,
                ObserverOp::Register {
                    id: self.id,
                    notify,
                    needs: true,
                },
            ));
            return;
        }
        if needs == self.last_needs {
            return;
        }
        self.last_needs = needs;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.tx.send(CompositorTask::Observer(
            self.local_root,
            ObserverOp::SetNeeds { id: self.id, needs },
        ));
    }

    /// Acknowledges a delivered `BeginFrame` and atomically reports whether
    /// another frame is needed (`needs_next`), clearing `in_flight` on the
    /// compositor thread.
    pub fn finish_frame(&mut self, needs_next: bool) {
        if !self.registered {
            return;
        }
        self.last_needs = needs_next;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.tx.send(CompositorTask::Observer(
            self.local_root,
            ObserverOp::Done {
                id: self.id,
                needs_next,
            },
        ));
    }
}

impl Drop for BeginFrameSubscription {
    fn drop(&mut self) {
        if self.registered {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.tx.send(CompositorTask::Observer(
                self.local_root,
                ObserverOp::Unregister { id: self.id },
            ));
        }
    }
}
