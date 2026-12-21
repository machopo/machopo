//! Cross-realm, cross-worker, and cross-process transferable streams
//! (WHATWG Streams Standard §3.6, §4.6, §5.6, and §6.5, corresponding to
//! Chromium's `//third_party/blink/renderer/core/streams/transferable_streams.cc`).
//!
//! Each live endpoint binds a hidden `dom::MessagePort` (no JS wrapper) to a
//! 64-bit callback identifier stored in `StreamsCache::stream_ports`. Control
//! messages (`pull`, `chunk`, `close`, `error`) travel serialized with a
//! dedicated leading tag byte and an empty transfer list so script mutations to
//! `MessagePort.prototype`, `MessageEvent.prototype`, `Object.prototype`, or
//! `Promise.prototype` cannot interfere.

use dom::EventTargetImpl;
use elise::Persistent;
use rustc_hash::FxHashMap;

use super::common::{
    InterfaceId, clear_field, ensure_interface, get_bool, get_field, get_i32, get_opt_obj,
    make_closure, new_promise_pair, new_record, promise_rejected_with, promise_resolved_undefined,
    reject_record, relevant_context, resolve_stored, set_bool, set_field, set_i32, upon_promise,
};
use super::pipe::pipe_to_internal;
use super::readable::{
    alloc_readable_stream, default_controller_close, default_controller_enqueue,
    default_controller_error, init_transfer_readable_stream, is_readable_stream_locked,
    rs_controller,
};
use super::transform::{
    create_transform_stream_from_ends, transform_stream_readable, transform_stream_writable,
};
use super::writable::{
    alloc_writable_stream, init_transfer_writable_stream, is_writable_stream_locked,
    wctrl_error_if_needed, ws_controller,
};
use crate::serialize::{StreamControl, StreamControlKind};

const ROLE_READABLE: i32 = 1;
const ROLE_WRITABLE: i32 = 2;

// Internal fields on a cross-realm transform endpoint record (<= MAX_RECORD_FIELDS).
const XP_ID_LO: usize = 0;
const XP_ID_HI: usize = 1;
const XP_ROLE: usize = 2;
const XP_CONTROLLER: usize = 3;
const XP_BP_RESOLVER: usize = 4;
const XP_BP_PROMISE: usize = 5;
const XP_CLOSED: usize = 6;
const XP_FIELDS: usize = 7;

// Internal fields on a deferred write callback waiting for peer `pull`.
const WW_STATE: usize = 0;
const WW_CHUNK: usize = 1;
const WW_RESOLVER: usize = 2;
const WW_FIELDS: usize = 3;

struct StreamPortEntry {
    context: v8::Global<v8::Context>,
    port: Persistent<EventTargetImpl>,
    state: v8::Global<v8::Object>,
}

/// Isolate-scoped registry of open hidden `MessagePort` endpoints backing
/// transferred `ReadableStream` and `WritableStream` instances.
///
/// Entries hold a strong `Persistent` to their hidden DOM port and V8 global
/// handles to the stream's creation context and internal endpoint record while
/// the channel remains active (matching `MessagePort::HasPendingActivity`).
/// Every terminal transition (`close`, `error`, `messageerror`, `cancel`,
/// `abort`), peer drain (`drop_stream_port`), document unload, and isolate
/// teardown (`clear`) removes the entry immediately.
#[derive(Default)]
pub(super) struct StreamPorts {
    next_id: u64,
    entries: FxHashMap<u64, StreamPortEntry>,
}

impl StreamPorts {
    fn allocate_id(&mut self) -> Option<u64> {
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        Some(id)
    }

    fn insert(&mut self, id: u64, entry: StreamPortEntry) {
        self.entries.insert(id, entry);
    }

    fn port(&self, id: u64) -> Option<Persistent<EventTargetImpl>> {
        self.entries.get(&id).map(|entry| entry.port.clone())
    }

    fn target(&self, id: u64) -> Option<(v8::Global<v8::Context>, v8::Global<v8::Object>)> {
        self.entries
            .get(&id)
            .map(|entry| (entry.context.clone(), entry.state.clone()))
    }

    fn remove(&mut self, id: u64) -> Option<StreamPortEntry> {
        self.entries.remove(&id)
    }

    pub(super) fn drop_entry(&mut self, id: u64) {
        self.entries.remove(&id);
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

fn store_id(scope: &mut v8::PinScope<'_, '_>, record: v8::Local<'_, v8::Object>, id: u64) {
    let [b0, b1, b2, b3, b4, b5, b6, b7] = id.to_le_bytes();
    set_i32(
        scope,
        record,
        XP_ID_LO,
        i32::from_le_bytes([b0, b1, b2, b3]),
    );
    set_i32(
        scope,
        record,
        XP_ID_HI,
        i32::from_le_bytes([b4, b5, b6, b7]),
    );
}

fn load_id(scope: &mut v8::PinScope<'_, '_>, record: v8::Local<'_, v8::Object>) -> u64 {
    let [b0, b1, b2, b3] = get_i32(scope, record, XP_ID_LO).to_le_bytes();
    let [b4, b5, b6, b7] = get_i32(scope, record, XP_ID_HI).to_le_bytes();
    u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
}

fn reset_backpressure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let (resolver, promise) = new_promise_pair(scope)?;
    set_field(state, XP_BP_RESOLVER, resolver.into());
    set_field(state, XP_BP_PROMISE, promise.into());
    Some(promise)
}

fn resolve_backpressure(scope: &mut v8::PinScope<'_, '_>, state: v8::Local<'_, v8::Object>) {
    if get_opt_obj(scope, state, XP_BP_RESOLVER).is_some() {
        let undef = v8::undefined(scope).into();
        resolve_stored(scope, state, XP_BP_RESOLVER, undef);
        clear_field(scope, state, XP_BP_RESOLVER);
    }
    clear_field(scope, state, XP_BP_PROMISE);
}

fn allocate_callback_id(scope: &mut v8::PinScope<'_, '_>) -> Option<u64> {
    let st = bindings::isolate_state_mut::<crate::state::State>(scope)?;
    st.caches.hosts.streams.stream_ports.allocate_id()
}

fn register_entry(
    scope: &mut v8::PinScope<'_, '_>,
    callback_id: u64,
    port: Persistent<EventTargetImpl>,
    state: v8::Local<'_, v8::Object>,
) -> bool {
    let context = v8::Global::new(scope, scope.get_current_context());
    let state = v8::Global::new(scope, state);
    let Some(st) = bindings::isolate_state_mut::<crate::state::State>(scope) else {
        return false;
    };
    st.caches.hosts.streams.stream_ports.insert(
        callback_id,
        StreamPortEntry {
            context,
            port,
            state,
        },
    );
    true
}

fn close_port(scope: &mut v8::PinScope<'_, '_>, port: &Persistent<EventTargetImpl>) {
    if let Some(st) = bindings::isolate_state_mut::<crate::state::State>(scope) {
        st.dom.mutate(|cx| cx.close_stream_port(port.get(cx.gc)));
    }
}

/// Closes the hidden port associated with `callback_id` and removes its entry
/// from `StreamsCache::stream_ports`. Safe to call more than once.
pub(crate) fn teardown_stream_port(scope: &mut v8::PinScope<'_, '_>, callback_id: u64) {
    let removed = bindings::isolate_state_mut::<crate::state::State>(scope)
        .and_then(|st| st.caches.hosts.streams.stream_ports.remove(callback_id));
    let Some(entry) = removed else {
        return;
    };
    close_port(scope, &entry.port);
    let state = v8::Local::new(scope, entry.state);
    set_bool(scope, state, XP_CLOSED, true);
}

fn post_to_entry_port(
    scope: &mut v8::PinScope<'_, '_>,
    callback_id: u64,
    payload: dom::SerializedMessage,
) {
    let Some(st) = bindings::isolate_state_mut::<crate::state::State>(scope) else {
        return;
    };
    let Some(port) = st.caches.hosts.streams.stream_ports.port(callback_id) else {
        return;
    };
    st.dom
        .mutate(|cx| cx.post_stream_port_message(port.get(cx.gc), payload));
}

fn pack_and_post<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback_id: u64,
    kind: StreamControlKind,
    value: Option<v8::Local<'_, v8::Value>>,
) -> Result<(), v8::Local<'s, v8::Value>> {
    // Serialize even if the peer endpoint has already been disentangled so
    // uncloneable reasons still reject with `DataCloneError`, matching HTML's
    // `MessagePort.prototype.postMessage` steps.
    let payload = crate::serialize::serialize_stream_control(scope, kind, value)?;
    post_to_entry_port(scope, callback_id, payload);
    Ok(())
}

fn pack_and_post_handling_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback_id: u64,
    kind: StreamControlKind,
    value: v8::Local<'_, v8::Value>,
) -> Result<(), v8::Local<'s, v8::Value>> {
    if let Err(err) = pack_and_post(scope, callback_id, kind, Some(value)) {
        if !crate::listeners::stopped(scope) {
            let _ = pack_and_post(scope, callback_id, StreamControlKind::Error, Some(err));
        }
        return Err(err);
    }
    Ok(())
}

fn make_data_clone_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let mut dom_scope = crate::state::scope(scope)?;
    let exc = crate::exception::new_dom_exception(&mut dom_scope, "DataCloneError", message)?;
    Some(exc.into())
}

fn create_local_stream_port(
    scope: &mut v8::PinScope<'_, '_>,
    callback_id: u64,
) -> Option<(Persistent<EventTargetImpl>, dom::PortEnd)> {
    let context = scope.get_current_context();
    let mut dom_scope = crate::state::scope(scope)?;
    let global = crate::window::global_of(&mut dom_scope, context)?;
    let (state, _) = dom_scope.state_mut();
    state.dom.mutate(|cx| {
        let exec = cx.global_context(global.get(cx.gc));
        let (local_port, remote_end) = cx.create_stream_port_pair(Some(exec), callback_id)?;
        Some((Persistent::new(cx.gc, local_port), remote_end))
    })
}

fn new_endpoint_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback_id: u64,
    role: i32,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = new_record(scope, XP_FIELDS)?;
    store_id(scope, state, callback_id);
    set_i32(scope, state, XP_ROLE, role);
    set_bool(scope, state, XP_CLOSED, false);
    Some(state)
}

/// WHATWG Streams §3.6.3 `SetUpCrossRealmTransformReadable` on a pre-allocated
/// branded `ReadableStream` object (must run outside V8's
/// `DisallowJavascriptExecutionScope`).
fn setup_cross_realm_transform_readable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    callback_id: u64,
    port: Persistent<EventTargetImpl>,
) -> Option<()> {
    let state = new_endpoint_state(scope, callback_id, ROLE_READABLE)?;
    init_transfer_readable_stream(scope, stream, state)?;
    let controller = rs_controller(scope, stream)?;
    set_field(state, XP_CONTROLLER, controller.into());
    if !register_entry(scope, callback_id, port, state) {
        return None;
    }
    Some(())
}

/// WHATWG Streams §3.6.4 `SetUpCrossRealmTransformWritable` on a pre-allocated
/// branded `WritableStream` object (must run outside V8's
/// `DisallowJavascriptExecutionScope`).
fn setup_cross_realm_transform_writable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    callback_id: u64,
    port: Persistent<EventTargetImpl>,
) -> Option<()> {
    let state = new_endpoint_state(scope, callback_id, ROLE_WRITABLE)?;
    // Hold back the first serialized chunk until the remote readable side
    // signals demand with `Pull`.
    reset_backpressure(scope, state)?;
    init_transfer_writable_stream(scope, stream, state)?;
    let controller = ws_controller(scope, stream)?;
    set_field(state, XP_CONTROLLER, controller.into());
    if !register_entry(scope, callback_id, port, state) {
        return None;
    }
    Some(())
}

// ============================================================================
// Underlying source / sink algorithm hooks
// ============================================================================

pub(super) fn transfer_readable_pull<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    if get_bool(scope, state, XP_CLOSED) {
        return promise_resolved_undefined(scope);
    }
    let callback_id = load_id(scope, state);
    let promise = reset_backpressure(scope, state)?;
    let _ = pack_and_post(scope, callback_id, StreamControlKind::Pull, None);
    Some(v8::Local::new(scope, promise))
}

pub(super) fn transfer_readable_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    let reason = v8::Local::new(scope, reason);
    let callback_id = load_id(scope, state);
    let result = pack_and_post_handling_error(scope, callback_id, StreamControlKind::Error, reason);
    set_bool(scope, state, XP_CLOSED, true);
    resolve_backpressure(scope, state);
    teardown_stream_port(scope, callback_id);
    let promise = match result {
        Ok(()) => promise_resolved_undefined(scope)?,
        Err(err) => promise_rejected_with(scope, err)?,
    };
    Some(v8::Local::new(scope, promise))
}

fn do_writable_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Result<(), v8::Local<'s, v8::Value>> {
    if get_bool(scope, state, XP_CLOSED) {
        return Ok(());
    }
    let callback_id = load_id(scope, state);
    let _ = reset_backpressure(scope, state);
    if let Err(err) =
        pack_and_post_handling_error(scope, callback_id, StreamControlKind::Chunk, chunk)
    {
        set_bool(scope, state, XP_CLOSED, true);
        resolve_backpressure(scope, state);
        teardown_stream_port(scope, callback_id);
        return Err(err);
    }
    Ok(())
}

fn writable_write_after_backpressure_cb(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<v8::Value>,
) {
    let Ok(wait_rec) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(state) = get_opt_obj(scope, wait_rec, WW_STATE) else {
        return;
    };
    let Some(resolver) = get_opt_obj(scope, wait_rec, WW_RESOLVER) else {
        return;
    };
    let chunk = get_field(scope, wait_rec, WW_CHUNK);
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    let resolver = v8::Local::new(scope, resolver);
    let chunk = v8::Local::new(scope, chunk);
    match do_writable_write(scope, state, chunk) {
        Ok(()) => {
            let undef = v8::undefined(scope).into();
            super::common::resolve_record(scope, resolver, undef);
        }
        Err(err) => reject_record(scope, resolver, err),
    }
}

pub(super) fn transfer_writable_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    chunk: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    let chunk = v8::Local::new(scope, chunk);
    if let Some(bp_obj) = get_opt_obj(scope, state, XP_BP_PROMISE)
        && let Ok(bp_promise) = v8::Local::<v8::Promise>::try_from(bp_obj)
    {
        let (resolver, promise) = new_promise_pair(scope)?;
        let wait_rec = new_record(scope, WW_FIELDS)?;
        set_field(wait_rec, WW_STATE, state.into());
        set_field(wait_rec, WW_CHUNK, chunk);
        set_field(wait_rec, WW_RESOLVER, resolver.into());
        let on_ready = make_closure(scope, wait_rec.into(), writable_write_after_backpressure_cb)?;
        upon_promise(scope, bp_promise, on_ready, on_ready);
        return Some(v8::Local::new(scope, promise));
    }
    let promise = match do_writable_write(scope, state, chunk) {
        Ok(()) => promise_resolved_undefined(scope)?,
        Err(err) => promise_rejected_with(scope, err)?,
    };
    Some(v8::Local::new(scope, promise))
}

pub(super) fn transfer_writable_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    // Per WHATWG Streams §3.6.4, `close` sends immediately without waiting for
    // `backpressurePromise` (prior writes have already completed before the
    // controller advances to `close`, and FIFO ordering keeps `Close` after the
    // last `Chunk`).
    if !get_bool(scope, state, XP_CLOSED) {
        let callback_id = load_id(scope, state);
        let _ = pack_and_post(scope, callback_id, StreamControlKind::Close, None);
        set_bool(scope, state, XP_CLOSED, true);
        resolve_backpressure(scope, state);
        teardown_stream_port(scope, callback_id);
    }
    let promise = promise_resolved_undefined(scope)?;
    Some(v8::Local::new(scope, promise))
}

pub(super) fn transfer_writable_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'_, v8::Object>,
    reason: v8::Local<'_, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let ctx = relevant_context(scope, state);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let state = v8::Local::new(scope, state);
    let reason = v8::Local::new(scope, reason);
    let callback_id = load_id(scope, state);
    let result = pack_and_post_handling_error(scope, callback_id, StreamControlKind::Error, reason);
    set_bool(scope, state, XP_CLOSED, true);
    resolve_backpressure(scope, state);
    teardown_stream_port(scope, callback_id);
    let promise = match result {
        Ok(()) => promise_resolved_undefined(scope)?,
        Err(err) => promise_rejected_with(scope, err)?,
    };
    Some(v8::Local::new(scope, promise))
}

// ============================================================================
// Incoming control delivery (`ScriptHost::deliver_stream_port_message`)
// ============================================================================

pub(crate) fn deliver_stream_port_message(
    scope: &mut v8::PinScope<'_, '_>,
    callback_id: u64,
    payload: Option<dom::SerializedMessage>,
) {
    let target = bindings::isolate_state_mut::<crate::state::State>(scope)
        .and_then(|st| st.caches.hosts.streams.stream_ports.target(callback_id));
    let Some((context, state)) = target else {
        return;
    };
    let context = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);
    let state = v8::Local::new(scope, state);
    let Some(controller) = get_opt_obj(scope, state, XP_CONTROLLER) else {
        teardown_stream_port(scope, callback_id);
        return;
    };
    let role = get_i32(scope, state, XP_ROLE);
    let decoded = payload.and_then(|msg| crate::serialize::deserialize_stream_control(scope, msg));
    match (role, decoded) {
        (ROLE_READABLE, Some(StreamControl::Chunk(value))) => {
            let _ = default_controller_enqueue(scope, controller, value);
            resolve_backpressure(scope, state);
        }
        (ROLE_READABLE, Some(StreamControl::Close)) => {
            default_controller_close(scope, controller);
            set_bool(scope, state, XP_CLOSED, true);
            resolve_backpressure(scope, state);
            teardown_stream_port(scope, callback_id);
        }
        (ROLE_READABLE, Some(StreamControl::Error(reason))) => {
            default_controller_error(scope, controller, reason);
            set_bool(scope, state, XP_CLOSED, true);
            resolve_backpressure(scope, state);
            teardown_stream_port(scope, callback_id);
        }
        (ROLE_WRITABLE, Some(StreamControl::Pull)) => {
            resolve_backpressure(scope, state);
        }
        (ROLE_WRITABLE, Some(StreamControl::Error(reason))) => {
            wctrl_error_if_needed(scope, controller, reason);
            set_bool(scope, state, XP_CLOSED, true);
            teardown_stream_port(scope, callback_id);
            resolve_backpressure(scope, state);
        }
        _ => {
            // Deserialization failure (`messageerror`) or a control kind
            // mismatched with this endpoint's direction.
            if let Some(err) =
                make_data_clone_error(scope, "The message could not be deserialized.")
            {
                let _ = pack_and_post(scope, callback_id, StreamControlKind::Error, Some(err));
                if role == ROLE_READABLE {
                    default_controller_error(scope, controller, err);
                } else {
                    wctrl_error_if_needed(scope, controller, err);
                }
            }
            set_bool(scope, state, XP_CLOSED, true);
            teardown_stream_port(scope, callback_id);
            resolve_backpressure(scope, state);
        }
    }
}

// ============================================================================
// Transfer inspection, commit, and receive hooks (used by `serialize.rs`)
// ============================================================================

pub(crate) fn is_readable_locked(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    is_readable_stream_locked(scope, stream)
}

pub(crate) fn is_writable_locked(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
) -> bool {
    is_writable_stream_locked(scope, stream)
}

/// Returns the internal `(readable, writable)` objects of a branded
/// `TransformStream` without invoking user-visible prototype getters.
pub(crate) fn transform_ends<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transform: v8::Local<'_, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let readable =
        v8::Local::<v8::Object>::try_from(transform_stream_readable(scope, transform)?).ok()?;
    let writable =
        v8::Local::<v8::Object>::try_from(transform_stream_writable(scope, transform)?).ok()?;
    Some((readable, writable))
}

pub(crate) fn transfer_readable(
    scope: &mut v8::PinScope<'_, '_>,
    readable: v8::Local<'_, v8::Object>,
) -> Option<dom::PortEnd> {
    let callback_id = allocate_callback_id(scope)?;
    let (local_port, remote_end) = create_local_stream_port(scope, callback_id)?;
    let Some(writable) = alloc_writable_stream(scope).filter(|&writable| {
        setup_cross_realm_transform_writable(scope, writable, callback_id, local_port.clone())
            .is_some()
    }) else {
        close_port(scope, &local_port);
        return None;
    };
    let Some(promise) = pipe_to_internal(scope, readable, writable) else {
        teardown_stream_port(scope, callback_id);
        return None;
    };
    promise.mark_as_handled();
    Some(remote_end)
}

pub(crate) fn transfer_writable(
    scope: &mut v8::PinScope<'_, '_>,
    writable: v8::Local<'_, v8::Object>,
) -> Option<dom::PortEnd> {
    let callback_id = allocate_callback_id(scope)?;
    let (local_port, remote_end) = create_local_stream_port(scope, callback_id)?;
    let Some(readable) = alloc_readable_stream(scope).filter(|&readable| {
        setup_cross_realm_transform_readable(scope, readable, callback_id, local_port.clone())
            .is_some()
    }) else {
        close_port(scope, &local_port);
        return None;
    };
    let Some(promise) = pipe_to_internal(scope, readable, writable) else {
        teardown_stream_port(scope, callback_id);
        return None;
    };
    promise.mark_as_handled();
    Some(remote_end)
}

pub(crate) fn transfer_transform(
    scope: &mut v8::PinScope<'_, '_>,
    transform: v8::Local<'_, v8::Object>,
) -> Option<(dom::PortEnd, dom::PortEnd)> {
    let (readable, writable) = transform_ends(scope, transform)?;
    let readable_end = transfer_readable(scope, readable)?;
    let writable_end = transfer_writable(scope, writable)?;
    Some((readable_end, writable_end))
}

/// Materializes stream constructors and prototypes in the current realm before
/// entering `v8::ValueDeserializer::read_value` (which forbids JS execution).
pub(crate) fn prewarm_transfer_interfaces(scope: &mut v8::PinScope<'_, '_>) {
    for id in [
        InterfaceId::ReadableStream,
        InterfaceId::ReadableStreamDefaultController,
        InterfaceId::WritableStream,
        InterfaceId::WritableStreamDefaultController,
        InterfaceId::TransformStream,
    ] {
        let _ = ensure_interface(scope, id);
    }
}

pub(crate) fn alloc_deserialized_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    alloc_readable_stream(scope)
}

pub(crate) fn alloc_deserialized_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    alloc_writable_stream(scope)
}

pub(crate) fn alloc_deserialized_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
)> {
    let readable = alloc_readable_stream(scope)?;
    let writable = alloc_writable_stream(scope)?;
    let transform = create_transform_stream_from_ends(scope, readable, writable)?;
    Some((readable, writable, transform))
}

pub(crate) fn finish_deserialize_readable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    port: Persistent<EventTargetImpl>,
) -> Option<u64> {
    let Some(callback_id) = allocate_callback_id(scope) else {
        close_port(scope, &port);
        return None;
    };
    let attached = bindings::isolate_state_mut::<crate::state::State>(scope).is_some_and(|st| {
        st.dom
            .mutate(|cx| cx.attach_stream_port(port.get(cx.gc), callback_id))
    });
    if !attached {
        close_port(scope, &port);
        return None;
    }
    if setup_cross_realm_transform_readable(scope, stream, callback_id, port.clone()).is_none() {
        close_port(scope, &port);
        return None;
    }
    Some(callback_id)
}

pub(crate) fn finish_deserialize_writable(
    scope: &mut v8::PinScope<'_, '_>,
    stream: v8::Local<'_, v8::Object>,
    port: Persistent<EventTargetImpl>,
) -> Option<u64> {
    let Some(callback_id) = allocate_callback_id(scope) else {
        close_port(scope, &port);
        return None;
    };
    let attached = bindings::isolate_state_mut::<crate::state::State>(scope).is_some_and(|st| {
        st.dom
            .mutate(|cx| cx.attach_stream_port(port.get(cx.gc), callback_id))
    });
    if !attached {
        close_port(scope, &port);
        return None;
    }
    if setup_cross_realm_transform_writable(scope, stream, callback_id, port.clone()).is_none() {
        close_port(scope, &port);
        return None;
    }
    Some(callback_id)
}
