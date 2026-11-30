//! What crosses the process boundary between the browser, the renderer and
//! Viz can be serialized, so the renderer could be a process of its own
//! later: checked when this compiles. A data pipe in a message is one of
//! them (it crosses with the message, by `ipc`'s codec alone). What a
//! message between the browser and Viz, which share a process, may still
//! carry that `#[serde(skip)]` drops is listed by `python3
//! scripts/sanity.py boundary`.

use serde::Serialize;
use serde::de::DeserializeOwned;

use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    CompositorMsg, FrameReplicationState, RendererHostMsg, RendererMsg, ReplicatedOrigin, Routed,
};
use protocol::viz::{CompositorFrameSinkMsg, ToSink, VizMsg};
use protocol::{DevToolsFrameToken, FrameToken, LocalFrameToken, PageToken, RemoteFrameToken};

/// A message that may go to another process.
fn crosses<T: Serialize + DeserializeOwned + Send + 'static>() {}

#[test]
fn the_messages_across_the_boundary_can_be_serialized() {
    // Identity types, replicated state, and prescan results.
    crosses::<LocalFrameToken>();
    crosses::<RemoteFrameToken>();
    crosses::<FrameToken>();
    crosses::<DevToolsFrameToken>();
    crosses::<PageToken>();
    crosses::<ReplicatedOrigin>();
    crosses::<FrameReplicationState>();
    crosses::<ScriptEngineKind>();
    // Browser -> renderer's main thread, and back (routed envelopes).
    crosses::<Routed<RendererMsg>>();
    crosses::<Routed<RendererHostMsg>>();
    // Browser and Viz -> renderer's compositor thread.
    crosses::<Routed<CompositorMsg>>();
    // Compositor -> Browser IO thread -> Viz.
    crosses::<ToSink>();
    crosses::<CompositorFrameSinkMsg>();
    crosses::<VizMsg>();
}
