//! WHATWG HTML §9.5 `BroadcastChannel` DOM backing (Blink's
//! `modules/broadcastchannel/broadcast_channel.cc`).
//!
//! `BroadcastChannel` is backed by [`EventTargetImpl`] with a GC-traced
//! [`BroadcastChannelData`] payload whose plain state lives in a boxed
//! [`BroadcastChannelState`]. Outbound commands (`Register`, `PostMessage`,
//! `Unregister`) are pushed immediately via
//! [`Dom::set_broadcast_channel_submitter`] (falling back to an in-DOM queue
//! drained by [`Dom::take_broadcast_channel_commands`] in tests).
//!
//! Per HTML §9.5 and Blink's `BroadcastChannel::HasPendingActivity()`, an open
//! `BroadcastChannel` is strongly rooted on its [`ExecutionContext`] only while
//! it has at least one `message` or `messageerror` event listener. Instances
//! without listeners remain tracked weakly via [`BroadcastChannelRef`] so
//! fire-and-forget channels (`new BroadcastChannel(name).postMessage(v)`) can
//! be collected by GC; their `LocalExternal` `Drop` invokes the thread-safe
//! [`BroadcastChannelCloseHook`] to unregister them on the browser immediately.

use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use elise::{Gc, GcObject, HeapVector, LocalExternal, Member, Persistent, WeakMember};

use crate::{
    AgentCluster, BlobData, Cx, Dom, EventTargetImpl, ExecutionContext, ImageBitmapData, NodeRef,
    TargetRef, names, sites,
};

/// Per-renderer channel identifier counter (defaults to a `Dom`-local sequence
/// starting at `1`; the renderer installs one shared `Arc` across its main
/// thread and worker threads so sibling contexts never collide on the browser
/// control channel without process-global state).
pub(crate) struct BroadcastChannelIdSource(pub(crate) Arc<AtomicSequenceNumber<u64>>);

impl Default for BroadcastChannelIdSource {
    fn default() -> Self {
        Self(Arc::new(AtomicSequenceNumber::<u64>::starting_at(1)))
    }
}

/// Thread-safe, GC-free unregister hook invoked from
/// [`BroadcastChannelState::drop`] when a listener-less `BroadcastChannel` is
/// collected by GC before `close()` or context teardown.
pub type BroadcastChannelCloseHook = Arc<dyn Fn(u64) + Send + Sync>;

/// Host callback receiving validated `BroadcastChannel` commands synchronously
/// from DOM operations.
pub type BroadcastChannelSubmitter = Box<dyn Fn(BroadcastChannelCommand)>;

/// Engine-agnostic, cheaply cloneable structured-clone payload for
/// `BroadcastChannel` (`StructuredSerialize` with no transfer list).
///
/// Cloning is O(1) (`Arc` refcount bumps) so one serialization can fan out
/// safely across threads and multiple same-process targets without copying
/// payload bytes or consuming attachment slots.
#[derive(Clone)]
pub struct BroadcastMessageData {
    /// Serialized engine bytes (V8 `ValueSerializer` output).
    pub bytes: Arc<[u8]>,
    /// Cloned `Blob` / `File` side-table entries matching blob indices in `bytes`.
    pub blobs: Arc<[BlobData]>,
    /// Cloned origin-clean `ImageBitmap` entries matching bitmap indices in `bytes`.
    pub image_bitmaps: Arc<[ImageBitmapData]>,
    /// Optional engine-owned in-process attachments (`SharedArrayBuffer`
    /// backing stores and `WebAssembly.Module`s). Only populated in-process;
    /// never crosses process boundaries.
    pub engine_shared: Option<Arc<dyn Any + Send + Sync>>,
    /// Sender's [`AgentCluster`] when `engine_shared` is `Some`.
    pub agent_cluster: Option<Arc<AgentCluster>>,
    /// When `true`, deserialization must fail with `messageerror` unconditionally
    /// (e.g. a cross-process message carrying `SharedArrayBuffer` /
    /// `WebAssembly.Module` or exceeding cross-process wire caps).
    pub message_error: bool,
}

impl BroadcastMessageData {
    /// A payload that always triggers `messageerror` upon deserialization.
    pub fn message_error() -> Self {
        Self {
            bytes: Arc::from([] as [u8; 0]),
            blobs: Arc::from([] as [BlobData; 0]),
            image_bitmaps: Arc::from([] as [ImageBitmapData; 0]),
            engine_shared: None,
            agent_cluster: None,
            message_error: true,
        }
    }

    /// Whether this payload is restricted to its sender's agent cluster
    /// (carries `SharedArrayBuffer` or `WebAssembly.Module`).
    pub fn is_locked_to_agent_cluster(&self) -> bool {
        self.message_error || self.agent_cluster.is_some() || self.engine_shared.is_some()
    }
}

impl fmt::Debug for BroadcastMessageData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BroadcastMessageData")
            .field("bytes_len", &self.bytes.len())
            .field("blobs_len", &self.blobs.len())
            .field("image_bitmaps_len", &self.image_bitmaps.len())
            .field("has_engine_shared", &self.engine_shared.is_some())
            .field("has_agent_cluster", &self.agent_cluster.is_some())
            .field("message_error", &self.message_error)
            .finish()
    }
}

/// Engine- and IPC-agnostic outbound command emitted by the DOM
/// `BroadcastChannel` layer.
#[derive(Debug, Clone)]
pub enum BroadcastChannelCommand {
    Register {
        channel_id: u64,
        /// Owning document's committed loader id for window realms (resolved
        /// through ancestor frames for initial `about:blank`), or `None` for
        /// workers / loaderless test documents.
        loader: Option<u64>,
        /// Non-`None` only when an opaque window document has no dedicated
        /// committed loader of its own (borrowing an ancestor's tuple loader).
        opaque_scope: Option<u64>,
        name: String,
    },
    PostMessage {
        channel_id: u64,
        payload: Arc<BroadcastMessageData>,
    },
    Unregister {
        channel_id: u64,
    },
}

/// One queued inbound `BroadcastChannel` delivery awaiting its DOM task.
#[derive(Debug, Clone)]
pub struct BroadcastChannelDelivery {
    /// Authoritative ASCII serialization of the sender's origin (`"null"` for
    /// opaque origins).
    pub origin: String,
    pub payload: Arc<BroadcastMessageData>,
}

/// Non-GC mutable state owned exclusively by [`BroadcastChannelData`].
pub struct BroadcastChannelState {
    pub channel_id: u64,
    pub name: String,
    /// Whether this instance is currently registered with the browser broker.
    /// `false` for channels created in detached iframes / closed workers, or
    /// after context teardown (`abort_context_broadcast_channels`), even when
    /// `closed` remains `false`.
    pub registered: bool,
    /// Ensures at most one `Unregister` is emitted between explicit `close()`,
    /// context teardown, and GC `Drop`.
    pub unregistered: bool,
    pub close_hook: Option<BroadcastChannelCloseHook>,
    pub pending_deliveries: VecDeque<BroadcastChannelDelivery>,
}

impl Drop for BroadcastChannelState {
    fn drop(&mut self) {
        if self.registered && !self.unregistered {
            self.unregistered = true;
            if let Some(hook) = self.close_hook.as_ref() {
                hook(self.channel_id);
            }
        }
    }
}

/// GC-traced payload for `BroadcastChannel` (attached to
/// [`EventTargetImpl::broadcast_channel`]).
#[derive(GcObject)]
pub struct BroadcastChannelData {
    context: Member<ExecutionContext>,
    /// HTML §9.5 closed flag (set ONLY by `BroadcastChannel.prototype.close()`).
    closed: Cell<bool>,
    state: LocalExternal<Cell<Option<Box<BroadcastChannelState>>>>,
}

/// Weak handle stored in [`ExecutionContext::broadcast_channels`] and the
/// `Dom`-wide weak live list so listener-less instances remain collectible by
/// GC while still reachable for inbound deliveries and context teardown.
#[derive(GcObject)]
pub struct BroadcastChannelRef {
    channel_id: Cell<u64>,
    target: WeakMember<EventTargetImpl>,
}

impl<'gc> Cx<'_, 'gc> {
    /// Creates a new `BroadcastChannel` in `context`'s realm with channel name
    /// `name`.
    ///
    /// When `register` is `true`, allocates a per-renderer `channel_id`,
    /// records the weak lookup entry, and returns `(target, Some(channel_id))`
    /// so the caller can emit [`BroadcastChannelCommand::Register`]. When
    /// `register` is `false` (detached iframe, closed worker, or oversized name),
    /// creates an inert, open instance (`closed == false`, `registered == false`).
    pub fn create_broadcast_channel(
        &self,
        context: Gc<'gc, ExecutionContext>,
        name: String,
        register: bool,
    ) -> (Gc<'gc, EventTargetImpl>, Option<u64>) {
        let channel_id = if register {
            self.changes.broadcast_channel_ids.0.get_next()
        } else {
            0
        };
        let close_hook = register
            .then(|| self.changes.broadcast_channel_close_hook.clone())
            .flatten();
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            BroadcastChannelDataInit {
                context: Some(context),
                closed: Cell::new(false),
                state: LocalExternal::new(Cell::new(Some(Box::new(BroadcastChannelState {
                    channel_id,
                    name,
                    registered: register,
                    unregistered: !register,
                    close_hook,
                    pending_deliveries: VecDeque::new(),
                })))),
            },
        );
        target.broadcast_channel.set(self.gc, Some(data));
        if register {
            self.record_live_broadcast_channel(context, target, channel_id);
        }
        (target, register.then_some(channel_id))
    }

    /// Whether `target` is a `BroadcastChannel`.
    pub fn is_broadcast_channel(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.broadcast_channel.get(self.gc).is_some()
    }

    /// Returns the execution context owning `target`, if `target` is a
    /// `BroadcastChannel`.
    pub fn broadcast_channel_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target.broadcast_channel.get(self.gc)?.context.get(self.gc)
    }

    /// Returns HTML §9.5's `closed` flag on `bc`.
    pub fn broadcast_channel_closed(&self, bc: Gc<'gc, EventTargetImpl>) -> bool {
        bc.broadcast_channel
            .get(self.gc)
            .expect("a BroadcastChannel")
            .closed
            .get()
    }

    /// Whether `context` is active for `BroadcastChannel` (a fully active
    /// `Document` for `Window`, or a non-closing `WorkerGlobalScope`).
    pub fn context_active_for_broadcast_channel(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        if let Some(window) = self.context_window(context) {
            let document = self.window_document(window);
            return self.window_of(document).is_some() && !self.is_discarded(document);
        }
        if let Some(global) = self.context_worker_global(context) {
            return !self.worker_global_closing(global);
        }
        false
    }

    /// Resolves `(loader, opaque_scope)` for a window context registering a
    /// `BroadcastChannel`.
    ///
    /// - If the document has its own committed `loader`, returns
    ///   `(Some(loader), None)` because the browser already holds its
    ///   authoritative `StorageKey` (including a unique `Origin::Opaque` for
    ///   `data:` or committed sandboxed documents).
    /// - If the document is opaque and borrows an ancestor's loader (e.g. a
    ///   sandboxed initial `about:blank` iframe), returns
    ///   `(inherited_loader, Some(non_zero_origin_document_id))` so the browser
    ///   mints a unique opaque `StorageKey` isolated from the parent.
    pub fn broadcast_channel_window_binding(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> (Option<u64>, Option<u64>) {
        let Some(window) = self.context_window(context) else {
            return (None, None);
        };
        let document = self.window_document(window);
        if self.is_discarded(document) {
            return (None, None);
        }
        if let Some(own_loader) = self
            .document_data(document)
            .and_then(|data| data.loader.get())
        {
            return (Some(own_loader), None);
        }
        let inherited = self.document_loader(document).map(|entry| entry.loader);
        let is_opaque = self
            .document_origin(document)
            .is_some_and(|origin| !origin.is_tuple());
        let opaque_scope = if is_opaque {
            let raw = u64::from(self.node_id(self.origin_document(document)).get());
            Some(raw.max(1))
        } else {
            None
        };
        (inherited, opaque_scope)
    }

    /// Borrows `bc`'s boxed [`BroadcastChannelState`] by temporarily moving it
    /// out of its `Cell`. Callers must never re-enter `bc` or run script in `f`.
    pub fn with_broadcast_channel_state<R>(
        &self,
        bc: Gc<'gc, EventTargetImpl>,
        f: impl FnOnce(&mut BroadcastChannelState) -> R,
    ) -> R {
        let data = bc
            .broadcast_channel
            .get(self.gc)
            .expect("a BroadcastChannel");
        let cell = &data.into_ref().state;
        let mut state = cell
            .take()
            .expect("BroadcastChannel state must not be re-entered");
        let out = f(&mut state);
        cell.set(Some(state));
        out
    }

    /// Hands `command` directly to the installed submitter, or appends it to
    /// the local fallback queue when running without a host submitter.
    pub fn submit_broadcast_channel_command(&self, command: BroadcastChannelCommand) {
        if let Some(submitter) = &self.changes.broadcast_channel_submitter {
            submitter(command);
        } else {
            let mut queued = self.changes.broadcast_channel_commands.take();
            queued.push(command);
            self.changes.broadcast_channel_commands.set(queued);
        }
    }

    /// Implements `BroadcastChannel.prototype.close()` (idempotent): sets
    /// `closed = true`, discards any queued deliveries, releases strong
    /// rooting and live lookup entries, and emits `Unregister` once.
    pub fn close_broadcast_channel(&self, bc: Gc<'gc, EventTargetImpl>) {
        let data = bc
            .broadcast_channel
            .get(self.gc)
            .expect("a BroadcastChannel");
        if data.closed.get() {
            return;
        }
        data.closed.set(true);
        let unregister_id = self.with_broadcast_channel_state(bc, |state| {
            state.pending_deliveries.clear();
            let id = if state.registered && !state.unregistered {
                Some(state.channel_id)
            } else {
                None
            };
            state.registered = false;
            state.unregistered = true;
            id
        });
        self.update_broadcast_channel_kept(bc);
        if let Some(channel_id) = unregister_id {
            self.remove_live_broadcast_channel(bc, channel_id);
            self.submit_broadcast_channel_command(BroadcastChannelCommand::Unregister {
                channel_id,
            });
        }
    }

    /// Enqueues an inbound delivery for `channel_id` onto its owning execution
    /// context as `ElementTaskKind::BroadcastChannel`. Returns `false` if the
    /// channel was closed, collected, or belongs to an inactive context.
    pub fn queue_broadcast_channel_delivery(
        &self,
        channel_id: u64,
        origin: String,
        payload: Arc<BroadcastMessageData>,
    ) -> bool {
        let Some(target) = self.find_live_broadcast_channel(channel_id) else {
            return false;
        };
        if self.broadcast_channel_closed(target) {
            return false;
        }
        let Some(context) = self.broadcast_channel_context(target) else {
            return false;
        };
        if !self.context_active_for_broadcast_channel(context) {
            return false;
        }
        let queued = self.with_broadcast_channel_state(target, |state| {
            if !state.registered {
                return false;
            }
            state
                .pending_deliveries
                .push_back(BroadcastChannelDelivery { origin, payload });
            true
        });
        if !queued {
            return false;
        }
        self.push_target_task(
            context,
            target,
            crate::window::BROADCAST_CHANNEL,
            channel_id,
        );
        true
    }

    /// Pops the next queued inbound delivery waiting on `bc`.
    pub fn pop_broadcast_channel_delivery(
        &self,
        bc: Gc<'gc, EventTargetImpl>,
    ) -> Option<BroadcastChannelDelivery> {
        self.with_broadcast_channel_state(bc, |state| state.pending_deliveries.pop_front())
    }

    /// Updates HTML §9.5 conditional strong rooting when a `message` or
    /// `messageerror` listener is added to or removed from a `BroadcastChannel`.
    pub(crate) fn broadcast_channel_listeners_changed(
        &self,
        target: TargetRef<'gc>,
        event_type: crate::NameId,
    ) {
        if let TargetRef::EventTarget(bc) = target
            && (event_type == names::event::MESSAGE || event_type == names::event::MESSAGEERROR)
            && self.is_broadcast_channel(bc)
        {
            self.update_broadcast_channel_kept(bc);
        }
    }

    /// Whether `bc` must currently be strongly rooted by its relevant global
    /// (HTML §9.5): `!closed`, still registered/active, and has at least one
    /// `message` or `messageerror` listener.
    pub fn broadcast_channel_must_be_kept(&self, bc: Gc<'gc, EventTargetImpl>) -> bool {
        let data = bc
            .broadcast_channel
            .get(self.gc)
            .expect("a BroadcastChannel");
        if data.closed.get() {
            return false;
        }
        let registered = self.with_broadcast_channel_state(bc, |state| state.registered);
        if !registered {
            return false;
        }
        self.listeners(TargetRef::EventTarget(bc))
            .is_some_and(|listeners| {
                (0..listeners.len())
                    .filter_map(|index| listeners.get(self.gc, index))
                    .any(|listener| {
                        let ty = self.listener_type(listener);
                        ty == names::event::MESSAGE || ty == names::event::MESSAGEERROR
                    })
            })
    }

    fn update_broadcast_channel_kept(&self, bc: Gc<'gc, EventTargetImpl>) {
        let Some(context) = self.broadcast_channel_context(bc) else {
            return;
        };
        let keep = self.broadcast_channel_must_be_kept(bc);
        let Some(kept) = (match context.kept_broadcast_channels.get(self.gc) {
            Some(list) => Some(list),
            None if keep => {
                let list = HeapVector::new(self.gc, 2);
                context.kept_broadcast_channels.set(self.gc, Some(list));
                Some(list)
            }
            None => None,
        }) else {
            return;
        };
        let index = (0..kept.len()).find(|&index| {
            kept.get(self.gc, index)
                .is_some_and(|other| Gc::ptr_eq(other, bc))
        });
        match (keep, index) {
            (true, None) => kept.push(self.gc, bc),
            (false, Some(index)) => {
                kept.remove(self.gc, index);
            }
            _ => {}
        }
    }

    fn record_live_broadcast_channel(
        &self,
        context: Gc<'gc, ExecutionContext>,
        bc: Gc<'gc, EventTargetImpl>,
        channel_id: u64,
    ) {
        let entry = self.gc.alloc_in(
            &sites::OTHER,
            BroadcastChannelRefInit {
                channel_id: Cell::new(channel_id),
                target: Some(bc),
            },
        );
        let ctx_list = match context.broadcast_channels.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                context.broadcast_channels.set(self.gc, Some(list));
                list
            }
        };
        crate::intersection::prune(self, ctx_list, |item: Gc<'gc, BroadcastChannelRef>| {
            item.target.get(self.gc).is_some()
        });
        ctx_list.push(self.gc, entry);

        let dom_list = self.ensure_dom_broadcast_channels_live();
        crate::intersection::prune(self, dom_list, |item: Gc<'gc, BroadcastChannelRef>| {
            item.target.get(self.gc).is_some()
        });
        dom_list.push(self.gc, entry);
    }

    fn ensure_dom_broadcast_channels_live(&self) -> Gc<'gc, HeapVector<BroadcastChannelRef>> {
        if let Some(persistent) = self.changes.broadcast_channels_live.borrow().as_ref() {
            return persistent.get(self.gc);
        }
        let list = HeapVector::new(self.gc, 4);
        *self.changes.broadcast_channels_live.borrow_mut() = Some(Persistent::new(self.gc, list));
        list
    }

    fn find_live_broadcast_channel(&self, channel_id: u64) -> Option<Gc<'gc, EventTargetImpl>> {
        let dom_list = self
            .changes
            .broadcast_channels_live
            .borrow()
            .as_ref()
            .map(|p| p.get(self.gc))?;
        let mut found = None;
        let mut i = 0;
        while let Some(entry) = dom_list.get(self.gc, i) {
            match entry.target.get(self.gc) {
                None => {
                    dom_list.remove(self.gc, i);
                }
                Some(target) => {
                    if entry.channel_id.get() == channel_id {
                        found = Some(target);
                        break;
                    }
                    i = i.saturating_add(1);
                }
            }
        }
        found
    }

    fn remove_live_broadcast_channel(&self, bc: Gc<'gc, EventTargetImpl>, channel_id: u64) {
        if let Some(dom_list) = self
            .changes
            .broadcast_channels_live
            .borrow()
            .as_ref()
            .map(|p| p.get(self.gc))
        {
            let mut i = 0;
            while let Some(entry) = dom_list.get(self.gc, i) {
                let dead = entry.target.get(self.gc).is_none();
                if dead || entry.channel_id.get() == channel_id {
                    dom_list.remove(self.gc, i);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
        if let Some(context) = self.broadcast_channel_context(bc)
            && let Some(ctx_list) = context.broadcast_channels.get(self.gc)
        {
            let mut i = 0;
            while let Some(entry) = ctx_list.get(self.gc, i) {
                let dead = entry.target.get(self.gc).is_none();
                if dead || entry.channel_id.get() == channel_id {
                    ctx_list.remove(self.gc, i);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
    }

    /// Unregisters and unroots every `BroadcastChannel` owned by `document`
    /// (called on document discard and top-level navigation). Intentionally
    /// leaves HTML's `closed` flag untouched so `postMessage()` on a detached
    /// iframe's channel is silently ignored rather than throwing
    /// `InvalidStateError`.
    pub(crate) fn abort_document_broadcast_channels(&self, document: NodeRef<'gc>) {
        let Some(window) = self.window_of(document) else {
            return;
        };
        let context = self.window_context(window);
        self.abort_context_broadcast_channels(context);
    }

    /// Unregisters and unroots every `BroadcastChannel` owned by `context`
    /// (called on document discard, top-level navigation, `WorkerGlobalScope.close()`,
    /// and worker termination). Leaves the `closed` flag untouched.
    pub fn abort_context_broadcast_channels(&self, context: Gc<'gc, ExecutionContext>) {
        let mut to_unregister = Vec::new();
        if let Some(list) = context.broadcast_channels.get(self.gc) {
            while let Some(entry) = list.get(self.gc, 0) {
                list.remove(self.gc, 0);
                let id = entry.channel_id.get();
                if let Some(bc) = entry.target.get(self.gc) {
                    let should_send = self.with_broadcast_channel_state(bc, |state| {
                        state.pending_deliveries.clear();
                        let send = state.registered && !state.unregistered;
                        state.registered = false;
                        state.unregistered = true;
                        send
                    });
                    if should_send {
                        to_unregister.push(id);
                    }
                }
            }
        }
        if let Some(kept) = context.kept_broadcast_channels.get(self.gc) {
            while !kept.is_empty() {
                kept.remove(self.gc, 0);
            }
        }
        if !to_unregister.is_empty()
            && let Some(dom_list) = self
                .changes
                .broadcast_channels_live
                .borrow()
                .as_ref()
                .map(|p| p.get(self.gc))
        {
            let mut i = 0;
            while let Some(entry) = dom_list.get(self.gc, i) {
                let dead = entry.target.get(self.gc).is_none();
                if dead || to_unregister.contains(&entry.channel_id.get()) {
                    dom_list.remove(self.gc, i);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
        for channel_id in to_unregister {
            self.submit_broadcast_channel_command(BroadcastChannelCommand::Unregister {
                channel_id,
            });
        }
    }
}

impl Dom {
    /// Shares a per-renderer channel identifier counter across the main thread
    /// and every worker thread sharing one browser control channel.
    pub fn set_broadcast_channel_id_counter(&mut self, ids: Arc<AtomicSequenceNumber<u64>>) {
        self.changes.broadcast_channel_ids = BroadcastChannelIdSource(ids);
    }

    /// Installs the host callback used by [`Cx::submit_broadcast_channel_command`].
    pub fn set_broadcast_channel_submitter(&mut self, submitter: BroadcastChannelSubmitter) {
        self.changes.broadcast_channel_submitter = Some(submitter);
    }

    /// Installs the GC-free thread-safe unregister hook invoked if a
    /// listener-less `BroadcastChannel` is collected by GC before `close()`.
    pub fn set_broadcast_channel_close_hook(&mut self, hook: BroadcastChannelCloseHook) {
        self.changes.broadcast_channel_close_hook = Some(hook);
    }

    /// Drains queued `BroadcastChannel` commands accumulated when no submitter
    /// is installed (tests).
    pub fn take_broadcast_channel_commands(&self) -> Vec<BroadcastChannelCommand> {
        self.changes.broadcast_channel_commands.take()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn conditional_strong_rooting_follows_message_listeners_and_gc_drop_unregisters() {
        let mut dom = Dom::new();
        let dropped: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let dropped_hook = dropped.clone();
        dom.set_broadcast_channel_close_hook(Arc::new(move |id| {
            dropped_hook.lock().unwrap().push(id);
        }));

        let (_win_root, kept_id, unkept_id, removed_id) = dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let win_root = Persistent::new(cx.gc, win);
            let exec = cx.window_context(win);

            let (bc_kept, kept_id) = cx.create_broadcast_channel(exec, "room".to_owned(), true);
            let (bc_unkept, unkept_id) = cx.create_broadcast_channel(exec, "room".to_owned(), true);
            let (bc_removed, removed_id) =
                cx.create_broadcast_channel(exec, "room".to_owned(), true);
            assert!(!cx.broadcast_channel_must_be_kept(bc_kept));
            assert!(!cx.broadcast_channel_must_be_kept(bc_unkept));
            assert!(!cx.broadcast_channel_must_be_kept(bc_removed));

            // Adding a non-message listener does not root the channel.
            let click_l = cx.add_listener(
                TargetRef::EventTarget(bc_kept),
                names::event::CLICK,
                crate::ListenerFlags::default(),
            );
            assert!(!cx.broadcast_channel_must_be_kept(bc_kept));
            cx.remove_listener(TargetRef::EventTarget(bc_kept), click_l);

            // Adding then removing the sole `message` listener must unroot
            // `bc_removed` so GC collects it and fires `close_hook`.
            let transient_l = cx.add_listener(
                TargetRef::EventTarget(bc_removed),
                names::event::MESSAGE,
                crate::ListenerFlags::default(),
            );
            assert!(cx.broadcast_channel_must_be_kept(bc_removed));
            cx.remove_listener(TargetRef::EventTarget(bc_removed), transient_l);
            assert!(!cx.broadcast_channel_must_be_kept(bc_removed));

            // Adding `message` roots `bc_kept`; `bc_unkept` stays unrooted.
            let msg_l = cx.add_listener(
                TargetRef::EventTarget(bc_kept),
                names::event::MESSAGE,
                crate::ListenerFlags::default(),
            );
            assert!(cx.broadcast_channel_must_be_kept(bc_kept));
            assert!(!cx.broadcast_channel_must_be_kept(bc_unkept));

            // Removing `message` and adding `messageerror` still keeps it rooted.
            let err_l = cx.add_listener(
                TargetRef::EventTarget(bc_kept),
                names::event::MESSAGEERROR,
                crate::ListenerFlags::default(),
            );
            cx.remove_listener(TargetRef::EventTarget(bc_kept), msg_l);
            assert!(cx.broadcast_channel_must_be_kept(bc_kept));

            // Keep `err_l` attached on `bc_kept` so `bc_kept` survives GC while
            // `bc_unkept` and `bc_removed` are collected.
            let _ = err_l;
            (
                win_root,
                kept_id.unwrap(),
                unkept_id.unwrap(),
                removed_id.unwrap(),
            )
        });

        dom.collect();

        // Both `bc_unkept` (never had listeners) and `bc_removed` (sole
        // `message` listener removed) had no stack roots: GC collected both
        // and their `Drop` hooks unregistered them, while `bc_kept` survived.
        let mut collected = dropped.lock().unwrap().clone();
        collected.sort_unstable();
        let mut expected = vec![unkept_id, removed_id];
        expected.sort_unstable();
        assert_eq!(collected, expected);

        dom.mutate(|cx| {
            assert!(cx.find_live_broadcast_channel(kept_id).is_some());
            assert!(cx.find_live_broadcast_channel(unkept_id).is_none());
            assert!(cx.find_live_broadcast_channel(removed_id).is_none());
            // Explicit `close()` unregisters via command and prevents `Drop`
            // from double-unregistering after GC.
            let bc_kept = cx.find_live_broadcast_channel(kept_id).unwrap();
            cx.close_broadcast_channel(bc_kept);
            assert!(cx.broadcast_channel_closed(bc_kept));
            assert!(!cx.broadcast_channel_must_be_kept(bc_kept));
        });

        let cmds = dom.take_broadcast_channel_commands();
        assert!(matches!(
            cmds.as_slice(),
            [BroadcastChannelCommand::Unregister { channel_id }] if *channel_id == kept_id
        ));

        dom.collect();
        // `bc_kept` was already unregistered by `close()`: Drop must be no-op.
        let mut collected_after = dropped.lock().unwrap().clone();
        collected_after.sort_unstable();
        assert_eq!(collected_after, expected);
    }
}
