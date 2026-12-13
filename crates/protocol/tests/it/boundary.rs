//! What crosses the process boundary between the browser, the renderer and
//! Viz can be serialized, so the renderer could be a process of its own
//! later: checked when this compiles. A data pipe in a message is one of
//! them (it crosses with the message, by `ipc`'s codec alone). What a
//! message between the browser and Viz, which share a process, may still
//! carry that `#[serde(skip)]` drops is listed by `python3
//! scripts/sanity.py boundary`.

use serde::Serialize;
use serde::de::DeserializeOwned;

use protocol::blob::{BlobClientEvent, BlobHostRequest};
use protocol::bounded::{MAX_MESSAGE_WIRE_LEN, ROUTED_ENVELOPE_MAX_LEN};
use protocol::broadcast_channel::{BroadcastChannelEvent, BroadcastChannelHostRequest};
use protocol::indexed_db::{IdbClientEvent, IdbHostRequest};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    CompositorMsg, FrameReplicationState, RendererHostMsg, RendererMsg, ReplicatedOrigin, Routed,
};
use protocol::viz::{BeginFrameArgs, CompositorFrameSinkMsg, FrameSinkId, ToSink, VizMsg};
use protocol::webdriver::WebDriverCommand;
use protocol::websocket::{WebSocketClientEvent, WebSocketHostRequest};
use protocol::{
    DevToolsFrameToken, FrameToken, LocalFrameToken, MaxWireLen, PageToken, RemoteFrameToken,
};

/// A message that may go to another process.
fn crosses<T: Serialize + DeserializeOwned + Send + 'static>() {}

/// A cross-process wire message that also carries a compile-time `MaxWireLen`.
fn crosses_wire<T: Serialize + DeserializeOwned + MaxWireLen + Send + 'static>() {}

#[test]
fn the_messages_across_the_boundary_can_be_serialized() {
    // Identity types, replicated state, and prescan results.
    crosses_wire::<LocalFrameToken>();
    crosses_wire::<RemoteFrameToken>();
    crosses_wire::<FrameToken>();
    crosses_wire::<DevToolsFrameToken>();
    crosses_wire::<PageToken>();
    crosses_wire::<ReplicatedOrigin>();
    crosses_wire::<FrameReplicationState>();
    crosses_wire::<ScriptEngineKind>();
    // Browser -> renderer's main thread, and back (routed envelopes).
    crosses_wire::<Routed<RendererMsg>>();
    crosses_wire::<Routed<RendererHostMsg>>();
    // Browser and Viz -> renderer's compositor thread.
    crosses_wire::<Routed<CompositorMsg>>();
    // Sub-protocol root enums.
    crosses_wire::<IdbHostRequest>();
    crosses_wire::<IdbClientEvent>();
    crosses_wire::<BlobHostRequest>();
    crosses_wire::<BlobClientEvent>();
    crosses_wire::<WebSocketHostRequest>();
    crosses_wire::<WebSocketClientEvent>();
    crosses_wire::<BroadcastChannelHostRequest>();
    crosses_wire::<BroadcastChannelEvent>();
    crosses_wire::<WebDriverCommand>();
    // Compositor -> Browser IO thread -> Viz.
    crosses_wire::<ToSink>();
    crosses_wire::<CompositorFrameSinkMsg>();
    // In-process browser <-> Viz queue (holds `#[serde(skip)]` callbacks).
    crosses::<VizMsg>();
}

#[test]
fn routed_and_to_sink_envelopes_fit_within_reserved_budget() {
    let mut routed_wire = Vec::new();
    ipc::codec::encode(
        &Some(LocalFrameToken([0xff; 16])),
        &mut ipc::codec::NoRegions,
        &mut routed_wire,
    )
    .unwrap();
    assert_eq!(routed_wire.len(), ROUTED_ENVELOPE_MAX_LEN);

    let mut sink_wire = Vec::new();
    ipc::codec::encode(
        &FrameSinkId {
            client_id: u32::MAX,
            sink_id: u32::MAX,
        },
        &mut ipc::codec::NoRegions,
        &mut sink_wire,
    )
    .unwrap();
    assert_eq!(sink_wire.len(), FrameSinkId::MAX_WIRE_LEN);
    const {
        assert!(FrameSinkId::MAX_WIRE_LEN <= ROUTED_ENVELOPE_MAX_LEN);
        assert!(
            MAX_MESSAGE_WIRE_LEN + ROUTED_ENVELOPE_MAX_LEN
                == ipc::core::frame::MAX_PAYLOAD_LEN as usize
        );
        assert!(LocalFrameToken::IS_FULLY_BOUNDED);
        assert!(FrameSinkId::IS_FULLY_BOUNDED);
        assert!(BeginFrameArgs::IS_FULLY_BOUNDED);
        assert!(!Routed::<RendererMsg>::IS_FULLY_BOUNDED);
        assert!(!Routed::<RendererHostMsg>::IS_FULLY_BOUNDED);
    }
}
