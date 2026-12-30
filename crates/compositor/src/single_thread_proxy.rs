//! `cc::SingleThreadProxy`: the impl side on the main thread itself.

use crate::gpu_raster::GpuRaster;
use crate::layer_tree_host_impl::LayerTreeHostImpl;
use crate::{LayerTreeFrameSink, LayerTreeHost, LayerTreeSettings};

/// `cc::SingleThreadProxy`: owns the impl side and runs it synchronously,
/// on the thread the `LayerTreeHost` is on.
///
/// Unlike Chromium's, it has no scheduler. Chromium's waits for a
/// `BeginFrame` and calls its user back to update and draw; this one leaves
/// when to draw to its user (`composite`), who also talks to Viz itself
/// (`set_needs_begin_frame`, `did_not_produce_frame`).
pub struct SingleThreadProxy {
    host_impl: LayerTreeHostImpl,
    /// What the frame sink last told Viz (`set_needs_begin_frame`).
    needs_begin_frame: bool,
}

impl LayerTreeHost<SingleThreadProxy> {
    /// `LayerTreeHost::CreateSingleThreaded`.
    pub fn new_single_threaded(
        settings: LayerTreeSettings,
        frame_sink: Box<dyn LayerTreeFrameSink>,
    ) -> Self {
        Self::with_proxy(SingleThreadProxy {
            host_impl: LayerTreeHostImpl::new(settings, frame_sink),
            needs_begin_frame: false,
        })
    }

    /// Asks Viz for `BeginFrame`s, or stops asking (`SetNeedsBeginFrame`).
    /// Sent only when it changes.
    pub fn set_needs_begin_frame(&mut self, needs: bool) {
        let proxy = &mut self.proxy;
        if needs != proxy.needs_begin_frame {
            proxy.needs_begin_frame = needs;
            proxy.host_impl.frame_sink().set_needs_begin_frame(needs);
        }
    }

    /// `DidLoseLayerTreeFrameSink`: the GPU was lost and Viz has a new one,
    /// or Viz is in a GPU process started again. The next `composite`
    /// rasters again the tiles that were on the old one. Its user hears of
    /// the loss itself, on its own thread, and composites (Chromium's
    /// `SingleThreadProxy` schedules it), and says again whether it wants
    /// `BeginFrame`s: a sink in a GPU process started again was never
    /// asked for them.
    pub fn did_lose_layer_tree_frame_sink(&mut self) {
        self.proxy.host_impl.did_lose_layer_tree_frame_sink();
        self.proxy.needs_begin_frame = false;
    }

    /// Answers a `BeginFrame` that drew nothing (`DidNotProduceFrame`).
    pub fn did_not_produce_frame(&mut self) {
        self.proxy.host_impl.frame_sink().did_not_produce_frame();
    }

    #[cfg(test)]
    pub(crate) fn host_impl(&self) -> &LayerTreeHostImpl {
        &self.proxy.host_impl
    }

    #[cfg(test)]
    pub(crate) fn host_impl_mut(&mut self) -> &mut LayerTreeHostImpl {
        &mut self.proxy.host_impl
    }

    #[cfg(test)]
    pub(crate) fn set_tile_memory_limit(&mut self, bytes: u64) {
        self.proxy.host_impl.set_tile_memory_limit(bytes);
    }

    /// Commit + prepare tiles + draw + submit, right now
    /// (`SingleThreadProxy::CompositeImmediately`). Returns the submitted
    /// frame token, or `None` if there was nothing to draw.
    pub fn composite(&mut self) -> Option<u64> {
        let _span = trace_event::trace_event!("LayerTreeHost::composite");
        if let Some(state) = self.take_commit_state() {
            self.proxy.host_impl.commit(state);
        }
        let offset = self.root_scroll_offset;
        let host_impl = &mut self.proxy.host_impl;
        host_impl.reset_scroll_offset(offset);
        // The browser's own compositor: it draws its tiles itself.
        host_impl.prepare_tiles(&mut GpuRaster::default());
        host_impl.activate();
        host_impl.draw_and_submit()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};

    use protocol::viz::{CompositorFrame, LocalSurfaceId};

    use crate::{LayerTreeFrameSink, LayerTreeHost, LayerTreeSettings};

    /// Says what the host asks Viz for.
    struct NeedsSink(Sender<bool>);

    impl LayerTreeFrameSink for NeedsSink {
        fn submit_compositor_frame(&mut self, _: LocalSurfaceId, _: CompositorFrame) -> bool {
            true
        }

        fn set_needs_begin_frame(&mut self, needs: bool) {
            let _ = self.0.send(needs);
        }
    }

    /// Whether it wants `BeginFrame`s is said only when it changes; but a
    /// host that wanted them when its sink was lost says so again (the new
    /// Viz, a GPU process started again, was never asked), and one that
    /// didn't says nothing (Viz starts by asking none).
    #[test]
    fn a_host_that_wanted_begin_frames_as_its_sink_was_lost_says_so_again() {
        let (told, needs) = channel();
        let mut host = LayerTreeHost::new_single_threaded(
            LayerTreeSettings::default(),
            Box::new(NeedsSink(told)),
        );
        host.set_needs_begin_frame(true);
        host.set_needs_begin_frame(true);
        assert_eq!(needs.try_iter().collect::<Vec<_>>(), [true]);

        host.did_lose_layer_tree_frame_sink();
        host.set_needs_begin_frame(true);
        assert_eq!(needs.try_iter().collect::<Vec<_>>(), [true]);

        host.set_needs_begin_frame(false);
        host.did_lose_layer_tree_frame_sink();
        host.set_needs_begin_frame(false);
        assert_eq!(needs.try_iter().collect::<Vec<_>>(), [false]);
    }
}
