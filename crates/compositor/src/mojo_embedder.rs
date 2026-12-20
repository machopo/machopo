//! Frame sink backed by a channel to the Viz thread
//! (`cc/mojo_embedder/async_layer_tree_frame_sink`).

use protocol::control_channel::SendError;
use protocol::viz::{
    CompositorFrame, CompositorFrameSinkMsg, CompositorFrameSinkSender, FrameSinkId, LocalSurfaceId,
};

use crate::LayerTreeFrameSink;

/// Sends to Viz through `sink`, which the browser bound to this
/// compositor's `FrameSinkId`.
pub struct ChannelLayerTreeFrameSink {
    sink: CompositorFrameSinkSender,
}

impl ChannelLayerTreeFrameSink {
    pub fn new(sink: CompositorFrameSinkSender) -> Self {
        Self { sink }
    }
}

impl LayerTreeFrameSink for ChannelLayerTreeFrameSink {
    fn submit_compositor_frame(
        &mut self,
        local_surface_id: LocalSurfaceId,
        frame: CompositorFrame,
    ) -> bool {
        let msg = CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id,
            frame,
        };
        // Refused (too big to send), the channel has said so; either way
        // the frame isn't drawn, and the `BeginFrame` is answered without
        // one.
        let sent = self.sink.send(msg);
        if sent == Err(SendError::Gone) {
            tracing::debug!("viz is gone; dropping frame");
        }
        sent.is_ok()
    }

    fn set_needs_begin_frame(&mut self, needs: bool) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .sink
            .send(CompositorFrameSinkMsg::SetNeedsBeginFrame(needs));
    }

    fn did_not_produce_frame(&mut self) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.sink.send(CompositorFrameSinkMsg::DidNotProduceFrame);
    }

    fn frame_sink_id(&self) -> Option<FrameSinkId> {
        self.sink.frame_sink_id()
    }
}

#[cfg(test)]
mod tests {
    use protocol::viz::CompositorFrameMetadata;

    use super::*;

    fn frame() -> CompositorFrame {
        CompositorFrame {
            metadata: CompositorFrameMetadata::default(),
            resource_list: Vec::new(),
            render_pass_list: Vec::new(),
            hit_test: None,
        }
    }

    #[test]
    fn a_frame_viz_doesnt_get_is_told_as_not_submitted() {
        let (viz, received) = crossbeam_channel::unbounded();
        let factory = CompositorFrameSinkSender::local_factory(viz);
        let sink = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        let mut bound = ChannelLayerTreeFrameSink::new(factory.for_sink(sink));
        assert!(bound.submit_compositor_frame(LocalSurfaceId::default(), frame()));
        assert!(received.try_recv().is_ok(), "the frame got to Viz");

        let mut unbound = ChannelLayerTreeFrameSink::new(factory);
        assert!(
            !unbound.submit_compositor_frame(LocalSurfaceId::default(), frame()),
            "a sink with no way to Viz submits nothing"
        );
        drop(received);
        assert!(
            !bound.submit_compositor_frame(LocalSurfaceId::default(), frame()),
            "nor does one whose Viz has gone"
        );
    }
}
