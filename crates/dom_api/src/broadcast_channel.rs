//! WHATWG HTML §9.5 `BroadcastChannel` WebIDL bindings (Blink's
//! `modules/broadcastchannel/broadcast_channel.cc`).

use std::sync::Arc;

use dom::{
    BroadcastChannelCommand, BroadcastMessageData, DomString, EventFlags, EventTargetImpl,
    GlobalRef, MessageEventInit, names,
};
use elise::{Gc, Persistent};
use protocol::broadcast_channel::MAX_CHANNEL_NAME_BYTES;

use crate::ApiCx;
use crate::event_target::dispatch;
use crate::exception::ApiError;
use crate::typed::{OpFront, ScriptHost};

/// `new BroadcastChannel(name)` (WHATWG HTML §9.5).
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    name: &str,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = crate::request::current_context(op, cx, "BroadcastChannel")?;
    let active = cx.context_active_for_broadcast_channel(context);
    let within_limit = name.len() <= MAX_CHANNEL_NAME_BYTES;
    let register = active && within_limit;
    let (bc, channel_id) = cx.create_broadcast_channel(context, name.to_owned(), register);
    if let Some(channel_id) = channel_id {
        let (loader, opaque_scope) = cx.broadcast_channel_window_binding(context);
        cx.submit_broadcast_channel_command(BroadcastChannelCommand::Register {
            channel_id,
            loader,
            opaque_scope,
            name: name.to_owned(),
        });
    }
    Ok(bc)
}

/// `BroadcastChannel.prototype.name` (WHATWG HTML §9.5).
pub(crate) fn name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomString, ApiError> {
    Ok(cx.with_broadcast_channel_state(this, |state| DomString::from(state.name.as_str())))
}

/// `BroadcastChannel.prototype.postMessage(message)` (WHATWG HTML §9.5).
///
/// The front end (`Front::broadcast_message_arg`) checks HTML's `closed` flag
/// and throws `InvalidStateError` *before* running `StructuredSerialize(message)`
/// so `bc.close(); bc.postMessage(Symbol())` throws `InvalidStateError` rather
/// than `DataCloneError` without running JS inside `dom.mutate()`.
pub(crate) fn post_message<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    payload: &Arc<BroadcastMessageData>,
) -> Result<(), ApiError> {
    if cx.broadcast_channel_closed(this) {
        // Reached only if a JS getter invoked during `StructuredSerialize`
        // closed `this`, or via a front end without a pre-check: treat as a
        // silent drop because the channel is already unregistered.
        return Ok(());
    }
    let Some(context) = cx.broadcast_channel_context(this) else {
        return Ok(());
    };
    if !cx.context_active_for_broadcast_channel(context) {
        return Ok(());
    }
    let channel_id =
        cx.with_broadcast_channel_state(this, |state| state.registered.then_some(state.channel_id));
    if let Some(channel_id) = channel_id {
        cx.submit_broadcast_channel_command(BroadcastChannelCommand::PostMessage {
            channel_id,
            payload: Arc::clone(payload),
        });
    }
    Ok(())
}

/// `BroadcastChannel.prototype.close()` (WHATWG HTML §9.5).
pub(crate) fn close<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    cx.close_broadcast_channel(this);
    Ok(())
}

/// Executes one queued `ElementTaskKind::BroadcastChannel` task on `bc`.
pub(crate) fn run_task<H: ScriptHost>(host: &mut H, bc: &Persistent<EventTargetImpl>) {
    let popped = host.mutate(|cx| {
        let target = bc.get(cx.gc);
        if cx.broadcast_channel_closed(target) {
            return None;
        }
        let context = cx.broadcast_channel_context(target)?;
        if !cx.context_active_for_broadcast_channel(context) {
            return None;
        }
        let delivery = cx.pop_broadcast_channel_delivery(target)?;
        let global = cx
            .context_window(context)
            .map(GlobalRef::Window)
            .or_else(|| {
                cx.context_worker_global(context)
                    .map(GlobalRef::WorkerGlobal)
            })?;
        Some((cx.root_global(global), delivery))
    });
    let Some((global, delivery)) = popped else {
        return;
    };

    let value = host.deserialize_broadcast_message(&global, &delivery.payload);
    let error = value.is_none();

    let dispatched = host.mutate_storing(|cx, store| {
        let target = bc.get(cx.gc);
        if cx.broadcast_channel_closed(target) {
            return None;
        }
        let context = cx.broadcast_channel_context(target)?;
        if !cx.context_active_for_broadcast_channel(context) {
            return None;
        }
        let event = cx.create_message_event(
            if error {
                names::event::MESSAGEERROR
            } else {
                names::event::MESSAGE
            },
            EventFlags {
                trusted: true,
                ..EventFlags::default()
            },
            Some(context),
            MessageEventInit {
                remote_source: None,
                origin: DomString::from(delivery.origin.as_str()),
                last_event_id: DomString::new(""),
                source: None,
                ports: Vec::new(),
            },
        );
        if let Some(value) = value {
            let data = cx
                .message_event_data(event)
                .expect("a BroadcastChannel MessageEvent");
            store(cx.message_data_edge(data), value);
        }
        Some(Persistent::new(cx.gc, event))
    });
    let Some(event) = dispatched else {
        return;
    };
    dispatch(host, &dom::TargetRoot::EventTarget(bc.clone()), &event);
    host.perform_microtask_checkpoint();
}
