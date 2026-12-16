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
use protocol::input::{ClipboardToken, MAX_IME_TEXT_BYTES, bounded_ime_text};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    ClipboardPayload, CompositorMsg, FrameReplicationState, MAX_CLIPBOARD_INLINE_BYTES,
    MAX_CLIPBOARD_TOTAL_BYTES, RendererHostMsg, RendererMsg, Routed, TextInputState,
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
        assert!(ClipboardToken::IS_FULLY_BOUNDED);
        assert!(ClipboardPayload::IS_FULLY_BOUNDED);
        assert!(ClipboardPayload::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(TextInputState::IS_FULLY_BOUNDED);
        assert!(WebSocketHostRequest::IS_FULLY_BOUNDED);
        assert!(WebSocketClientEvent::IS_FULLY_BOUNDED);
        assert!(WebSocketHostRequest::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(WebSocketClientEvent::MAX_WIRE_LEN <= MAX_MESSAGE_WIRE_LEN);
        assert!(!Routed::<RendererMsg>::IS_FULLY_BOUNDED);
        assert!(!Routed::<RendererHostMsg>::IS_FULLY_BOUNDED);
    }
}

#[test]
fn clipboard_payload_splits_inline_and_large_and_caps_utf8() {
    let small = "a".repeat(MAX_CLIPBOARD_INLINE_BYTES);
    let inline = ClipboardPayload::from_utf8_capped(&small);
    assert!(matches!(inline, ClipboardPayload::Inline(_)));
    assert_eq!(inline.into_utf8().unwrap(), small);

    let big = "b".repeat(MAX_CLIPBOARD_INLINE_BYTES + 1);
    let large = ClipboardPayload::from_utf8_capped(&big);
    assert!(matches!(large, ClipboardPayload::Large(_)));
    assert_eq!(large.into_utf8().unwrap(), big);

    // Multi-byte UTF-8 boundary truncation never splits a scalar value.
    let over = format!("{}é", "c".repeat(MAX_CLIPBOARD_TOTAL_BYTES - 1));
    let capped = ClipboardPayload::from_utf8_capped(&over);
    assert_eq!(capped.len(), MAX_CLIPBOARD_TOTAL_BYTES - 1);
    assert_eq!(
        capped.into_utf8().unwrap().len(),
        MAX_CLIPBOARD_TOTAL_BYTES - 1
    );

    // Bounded IME text caps at UTF-8 char boundaries without splitting.
    let over_ime = format!("{}中", "x".repeat(MAX_IME_TEXT_BYTES - 1));
    let capped_ime = bounded_ime_text(&over_ime);
    assert_eq!(capped_ime.len(), MAX_IME_TEXT_BYTES - 1);

    // TextInputState::sanitized drops non-finite/negative caret rects and enforces ime_enabled <= editable.
    let dirty = TextInputState {
        editable: false,
        ime_enabled: true,
        caret_rect: Some(gfx::RectF::new(1.0, 2.0, 1.0, 16.0)),
    }
    .sanitized();
    assert!(!dirty.ime_enabled);
    assert_eq!(dirty.caret_rect, None);

    let nan_rect = TextInputState {
        editable: true,
        ime_enabled: true,
        caret_rect: Some(gfx::RectF::new(f32::NAN, 0.0, 1.0, 16.0)),
    }
    .sanitized();
    assert!(nan_rect.editable && nan_rect.ime_enabled);
    assert_eq!(nan_rect.caret_rect, None);
}
