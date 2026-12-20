use protocol::viz::{CompositorFrame, FrameSinkId, LocalSurfaceId};

/// `cc::LayerTreeFrameSink`: where the impl side sends finished frames.
///
/// The production implementation is
/// [`crate::mojo_embedder::ChannelLayerTreeFrameSink`]; tests can collect
/// frames directly. `Send`: a threaded host's impl side, frame sink
/// included, lives on the compositor thread.
pub trait LayerTreeFrameSink: Send {
    /// Hands `frame` to Viz. `false` if it couldn't be: the channel
    /// refused it (too big to send) or Viz has gone. No frame shows it
    /// then, and the `BeginFrame` it was for is still to be answered.
    fn submit_compositor_frame(
        &mut self,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> bool;

    /// Asks Viz for `BeginFrame`s, or stops asking. A sink that submits
    /// frames on its own (the browser's UI) never asks.
    fn set_needs_begin_frame(&mut self, _needs: bool) {}

    /// Answers a `BeginFrame` that produced no frame.
    fn did_not_produce_frame(&mut self) {}

    /// The sink in Viz this one sends to, where Viz's messages for it
    /// come by a way that names it (a renderer's channel to a GPU
    /// process): the compositor thread finds the local root they are for
    /// by it. `None` for one whose client the browser names by its local
    /// root, or that has no client.
    fn frame_sink_id(&self) -> Option<FrameSinkId> {
        None
    }
}

impl<F: FnMut(LocalSurfaceId, CompositorFrame) + Send> LayerTreeFrameSink for F {
    fn submit_compositor_frame(
        &mut self,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> bool {
        self(local_surface_id, frame);
        true
    }
}
