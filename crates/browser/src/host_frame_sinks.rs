//! What a tab told Viz of its frame sinks (its part of Chromium's
//! `HostFrameSinkManager`, whose `frame_sink_data_map_` keeps each sink's
//! registration and its hierarchy): sent as the tab tells it, and kept as
//! Viz keeps it, so a GPU process started in place of one gone is told it
//! all again (`HostFrameSinkManager::RegisterAfterConnectionLoss`).

use std::collections::{HashMap, HashSet};

use protocol::viz::{ChildProcessId, FrameSinkClient, FrameSinkId, VizMsg, VizSender};

/// A tab's sinks registered with Viz, and which of them embeds which.
/// What a tab sends while no GPU process reads it is kept all the same,
/// and goes to the next.
#[derive(Default)]
pub(crate) struct HostFrameSinks {
    /// Each sink, the process its client is in, and its client.
    sinks: HashMap<FrameSinkId, (ChildProcessId, FrameSinkClient)>,
    /// `(parent, child)`: `parent`'s frames embed `child`'s surfaces.
    hierarchy: HashSet<(FrameSinkId, FrameSinkId)>,
}

impl HostFrameSinks {
    /// Registers `sink`, whose client `client` is in `process`.
    pub(crate) fn register(
        &mut self,
        viz: &VizSender,
        sink: FrameSinkId,
        process: ChildProcessId,
        client: FrameSinkClient,
    ) {
        self.sinks.insert(sink, (process, client.clone()));
        sent(viz, VizMsg::RegisterFrameSinkId(sink, process, client));
    }

    /// Invalidates `sink`: Viz lets go of it, and of the hierarchy it is
    /// in, as parent and as child.
    pub(crate) fn invalidate(&mut self, viz: &VizSender, sink: FrameSinkId) {
        self.sinks.remove(&sink);
        self.hierarchy
            .retain(|&(parent, child)| parent != sink && child != sink);
        sent(viz, VizMsg::InvalidateFrameSinkId(sink));
    }

    /// `parent`'s frames embed `child`'s surfaces.
    pub(crate) fn register_hierarchy(
        &mut self,
        viz: &VizSender,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) {
        self.hierarchy.insert((parent, child));
        sent(viz, VizMsg::RegisterFrameSinkHierarchy { parent, child });
    }

    /// `parent`'s frames no longer embed `child`'s surfaces.
    pub(crate) fn unregister_hierarchy(
        &mut self,
        viz: &VizSender,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) {
        self.hierarchy.remove(&(parent, child));
        sent(viz, VizMsg::UnregisterFrameSinkHierarchy { parent, child });
    }

    /// Tells a GPU process started in place of one gone all of it again:
    /// every sink, then which embeds which.
    pub(crate) fn tell_again(&self, viz: &VizSender) {
        for (&sink, (process, client)) in &self.sinks {
            sent(
                viz,
                VizMsg::RegisterFrameSinkId(sink, *process, client.clone()),
            );
        }
        for &(parent, child) in &self.hierarchy {
            sent(viz, VizMsg::RegisterFrameSinkHierarchy { parent, child });
        }
    }
}

/// Sends `msg` to Viz. Not sent, Viz has gone: the browser is ending, and
/// hears so from Viz's host; or its GPU process has, and the one started
/// in its place is told what is kept here.
fn sent(viz: &VizSender, msg: VizMsg) {
    if let Err(error) = viz.send(msg) {
        tracing::debug!(?error, "a frame sink's registration for Viz gone");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(sink_id: u32) -> FrameSinkId {
        FrameSinkId {
            client_id: 1,
            sink_id,
        }
    }

    /// What Viz keeps of what it is sent, as it keeps it: the sinks, and
    /// which embeds which, gone with a sink invalidated.
    #[derive(Debug, Default, PartialEq)]
    struct Kept {
        sinks: HashMap<FrameSinkId, ChildProcessId>,
        hierarchy: HashSet<(FrameSinkId, FrameSinkId)>,
    }

    impl Kept {
        fn take(&mut self, viz: &crossbeam_channel::Receiver<VizMsg>) {
            for msg in viz.try_iter() {
                match msg {
                    VizMsg::RegisterFrameSinkId(sink, process, _) => {
                        self.sinks.insert(sink, process);
                    }
                    VizMsg::InvalidateFrameSinkId(sink) => {
                        self.sinks.remove(&sink);
                        self.hierarchy.retain(|&(p, c)| p != sink && c != sink);
                    }
                    VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                        self.hierarchy.insert((parent, child));
                    }
                    VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                        self.hierarchy.remove(&(parent, child));
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    /// Told again, a GPU process started in place of one gone keeps what
    /// the one gone kept: what was registered and not invalidated, the
    /// hierarchy without what a sink invalidated took with it; what was
    /// sent while none read it too.
    #[test]
    fn a_gpu_process_told_again_keeps_what_the_one_gone_kept() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let viz = VizSender::from(tx);
        let mut sinks = HostFrameSinks::default();
        let mut gone = Kept::default();
        let client = FrameSinkClient::new(|_| {});
        for id in 1..=4 {
            sinks.register(&viz, sink(id), ChildProcessId(id.into()), client.clone());
        }
        sinks.register_hierarchy(&viz, sink(1), sink(2));
        sinks.register_hierarchy(&viz, sink(1), sink(3));
        sinks.register_hierarchy(&viz, sink(3), sink(4));
        sinks.register_hierarchy(&viz, sink(2), sink(4));
        sinks.unregister_hierarchy(&viz, sink(1), sink(2));
        sinks.invalidate(&viz, sink(3));
        gone.take(&rx);
        // Sent as no GPU process reads it: lost, and kept here.
        sinks.register(&viz, sink(5), ChildProcessId(5), client.clone());
        sinks.register_hierarchy(&viz, sink(5), sink(1));
        gone.sinks.insert(sink(5), ChildProcessId(5));
        gone.hierarchy.insert((sink(5), sink(1)));
        rx.try_iter().for_each(drop);

        sinks.tell_again(&viz);
        let mut again = Kept::default();
        again.take(&rx);
        assert_eq!(again, gone);
        assert_eq!(
            again.hierarchy,
            HashSet::from([(sink(2), sink(4)), (sink(5), sink(1))])
        );
    }

    /// Told again, every sink comes before any hierarchy: Viz may see a
    /// child embedded before it registers it, but none here.
    #[test]
    fn sinks_are_told_again_before_the_hierarchy() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let viz = VizSender::from(tx);
        let mut sinks = HostFrameSinks::default();
        sinks.register_hierarchy(&viz, sink(1), sink(2));
        for id in [2, 1] {
            sinks.register(
                &viz,
                sink(id),
                ChildProcessId(1),
                FrameSinkClient::new(|_| {}),
            );
        }
        rx.try_iter().for_each(drop);
        sinks.tell_again(&viz);
        let told: Vec<_> = rx.try_iter().collect();
        assert_eq!(told.len(), 3);
        assert!(matches!(
            told.last(),
            Some(VizMsg::RegisterFrameSinkHierarchy { .. })
        ));
    }
}
