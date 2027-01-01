//! What Viz checks a renderer process's messages for its sinks by: the
//! sinks the browser let the process have, and what each may embed
//! ([`SinkGrant`]). The browser tells Viz before it tells the renderer,
//! by the way the renderer's messages come, so an honest renderer's
//! message never comes before what it needs; what doesn't keep to them is
//! the process's bad message, which the browser ends it for.
//!
//! Chromium's Viz has none of this: each sink is a pipe of its own, which
//! the browser hands Viz, and a surface is embedded by its unguessable
//! token alone.

use std::collections::{HashMap, HashSet};

use protocol::gpu_raster::{CanvasRead, GpuRasterMsg, TileBatch};
use protocol::retirement::RetiredSet;
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkMsg, EmbedToken, FrameSinkBadMessage, FrameSinkId,
    InvalidFrameSinkMsg, SinkGrant, VizHostMsg, VizMsg,
};

/// What one sink of a process may embed: the child surfaces it may now,
/// and those revoked that a frame drawn before it heard (its
/// `embed_epoch` older than the revocation's) may still, as such a frame
/// may have been on its way. Those Viz skips drawing, by its own
/// hierarchy; they go once the sink's frame says it heard.
#[derive(Default)]
struct ParentEmbedAuth {
    active: HashMap<FrameSinkId, EmbedToken>,
    revoked: RetiredSet<(FrameSinkId, EmbedToken)>,
    /// The latest revocation's number, as the browser gave it: a frame
    /// that says it was drawn after a later one can't be right.
    epoch: u64,
    /// Viz is in a GPU process started again, told the revocations were
    /// as of this ([`SinkGrant::Restored`]): what they were isn't known
    /// here, so a frame drawn before it that embeds what Viz wasn't let it
    /// may have been on its way as one was, and is dropped. 0 otherwise.
    restored: u64,
    overflowed: bool,
}

impl ParentEmbedAuth {
    /// Keeps `(child, token)` revoked as of `epoch`: past the limit of
    /// those kept, the sink's frames can't be let go on.
    fn revoke(&mut self, epoch: u64, child: FrameSinkId, token: EmbedToken) -> Result<(), ()> {
        self.epoch = self.epoch.max(epoch);
        if self
            .revoked
            .try_retire_at_with(epoch, (child, token), ())
            .is_err()
        {
            self.overflowed = true;
            return Err(());
        }
        Ok(())
    }
}

/// What a message that keeps to the grants comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SinkDecision {
    /// Viz takes it.
    Forward,
    /// It was on its way for a sink whose local root was going: dropped,
    /// not the renderer's bad message.
    DropRetired,
    /// A frame drawn before a GPU process started again was told the
    /// sink's revocations, which embeds what may have been revoked by one
    /// of them: dropped, not the renderer's bad message, and not drawn.
    DropBeforeRestored,
}

/// What the browser let one renderer process's sinks do.
#[derive(Default)]
struct SinkAuth {
    owned: HashSet<FrameSinkId>,
    /// Sinks whose local roots are gone, till the process acknowledges
    /// their lifecycle epoch: what it sent for them before it heard is
    /// dropped, neither taken nor its bad message.
    retired_owned: RetiredSet<FrameSinkId>,
    retired_owned_overflowed: bool,
    /// Sinks whose local roots went as the process was ending, which
    /// acknowledges nothing more: what it sends for them is dropped as
    /// long as it lives.
    retired_for_good: HashSet<FrameSinkId>,
    embeds: HashMap<FrameSinkId, ParentEmbedAuth>,
    /// Viz told the browser of a bad message of the process's: nothing
    /// more of it is taken, till it is gone.
    refused: bool,
    host_gone: bool,
    channel_gone: bool,
}

impl SinkAuth {
    /// Keeps `grant`; what the process can't be let go on after (its
    /// sinks' revocations, kept for its frames to acknowledge, past their
    /// limit) is its bad message.
    fn apply(&mut self, grant: SinkGrant) -> Result<(), FrameSinkBadMessage> {
        let past_limit = FrameSinkBadMessage::Invalid(InvalidFrameSinkMsg::EmbedsSurface);
        match grant {
            // A sink's number is never given again, so one owned is never
            // one retired.
            SinkGrant::Own(sink) => {
                self.owned.insert(sink);
            }
            SinkGrant::Retire { sink, epoch } => self.retire_owned(sink, epoch),
            SinkGrant::Embed {
                parent,
                child,
                token,
                epoch,
            } => self
                .grant_embed(parent, child, token, epoch)
                .map_err(|()| past_limit)?,
            SinkGrant::RevokeEmbed {
                parent,
                child,
                epoch,
            } => self
                .revoke_embed(parent, child, epoch)
                .map_err(|()| past_limit)?,
            SinkGrant::RevokeAllEmbeds { parent, epoch } => self.revoke_all_embeds(parent, epoch),
            SinkGrant::Restored { parent, epoch } => self.restore_embeds(parent, epoch),
            SinkGrant::HostGone => self.host_gone = true,
            SinkGrant::ChannelGone => self.channel_gone = true,
        }
        Ok(())
    }

    /// Moves `sink` out of `owned`, and what it could embed goes: its
    /// messages are dropped from now on, before what they embed is looked
    /// at, and a sink's number is never the process's again. With
    /// `epoch`, the sink is let go once the process acknowledges it; with
    /// none (the process is ending, and acknowledges nothing more), it is
    /// kept as long as the process is.
    fn retire_owned(&mut self, sink: FrameSinkId, epoch: Option<u64>) {
        if !self.owned.remove(&sink) {
            return;
        }
        self.embeds.remove(&sink);
        let Some(epoch) = epoch else {
            self.retired_for_good.insert(sink);
            return;
        };
        // An epoch the process can't acknowledge (none is 0) can't be let
        // go on after.
        if epoch == 0
            || self
                .retired_owned
                .try_retire_at_with(epoch, sink, ())
                .is_err()
        {
            self.retired_owned_overflowed = true;
        }
    }

    /// Lets go of the sinks retired at or before `epoch`, which the
    /// process acknowledged after shutting their compositors down.
    fn ack_retired_owned(&mut self, epoch: u64) {
        if self.retired_owned_overflowed {
            return;
        }
        let _ = self.retired_owned.ack_up_to(epoch);
    }

    fn grant_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
        token: EmbedToken,
        epoch: u64,
    ) -> Result<(), ()> {
        // Only a sink the process has embeds: one retired had what it
        // could embed let go, and its messages are dropped before what
        // they embed is looked at.
        if !self.owned.contains(&parent) {
            return Ok(());
        }
        let entry = self.embeds.entry(parent).or_default();
        if let Some(old) = entry.active.insert(child, token)
            && old != token
        {
            entry.revoke(epoch, child, old)?;
        }
        let _ = entry.revoked.remove(&(child, token));
        Ok(())
    }

    fn revoke_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
        epoch: u64,
    ) -> Result<(), ()> {
        let Some(entry) = self.embeds.get_mut(&parent) else {
            return Ok(());
        };
        let Some(old) = entry.active.remove(&child) else {
            return Ok(());
        };
        entry.revoke(epoch, child, old)
    }

    fn revoke_all_embeds(&mut self, parent: FrameSinkId, epoch: u64) {
        // Past the limit, the sink's next frame is refused, as one that
        // embeds what it can't: the browser goes on as it would have
        // without.
        if let Some(entry) = self.embeds.get_mut(&parent) {
            entry.epoch = entry.epoch.max(epoch);
            let drained: Vec<_> = entry.active.drain().map(|pair| (pair, ())).collect();
            if entry
                .revoked
                .try_retire_batch_at_with(epoch, drained)
                .is_err()
            {
                entry.overflowed = true;
            }
        }
    }

    /// `parent`'s revocations are as of `epoch`, told a GPU process
    /// started again, which doesn't know what they were.
    fn restore_embeds(&mut self, parent: FrameSinkId, epoch: u64) {
        // As for an embed: only a sink the process has.
        if !self.owned.contains(&parent) {
            return;
        }
        let entry = self.embeds.entry(parent).or_default();
        entry.epoch = entry.epoch.max(epoch);
        entry.restored = entry.restored.max(epoch);
    }

    /// Whether what the process sends for `sink` may be for one of its: it is,
    /// or was when that was sent.
    fn had(&self, sink: FrameSinkId) -> bool {
        !self.retired_owned_overflowed
            && (self.owned.contains(&sink)
                || self.retired_owned.contains(&sink)
                || self.retired_for_good.contains(&sink))
    }

    fn validate_message(
        &mut self,
        frame_sink_id: FrameSinkId,
        msg: &CompositorFrameSinkMsg,
    ) -> Result<SinkDecision, FrameSinkBadMessage> {
        let embeds_surface = FrameSinkBadMessage::Invalid(InvalidFrameSinkMsg::EmbedsSurface);
        if !self.had(frame_sink_id) {
            return Err(FrameSinkBadMessage::UnknownFrameSink);
        }
        if !self.owned.contains(&frame_sink_id) {
            return Ok(SinkDecision::DropRetired);
        }
        if let CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. } = msg {
            let embed_epoch = frame.metadata.embed_epoch;
            if let Some(entry) = self.embeds.get_mut(&frame_sink_id) {
                if entry.overflowed || embed_epoch > entry.epoch {
                    return Err(embeds_surface);
                }
                let _ = entry.revoked.ack_up_to(embed_epoch);
            } else if embed_epoch != 0 {
                return Err(embeds_surface);
            }
            let entry = self.embeds.get(&frame_sink_id);
            for surface in frame
                .embedded_surfaces()
                .chain(frame.hit_test_surfaces())
                .chain(frame.activation_dependency_surfaces())
            {
                let child = surface.frame_sink_id;
                let token = surface.local_surface_id.embed_token;
                let active_ok = entry.is_some_and(|e| e.active.get(&child) == Some(&token));
                let revoked_ok = entry.is_some_and(|e| e.revoked.contains(&(child, token)));
                if !active_ok && !revoked_ok {
                    // Drawn before the revocations a GPU process started
                    // again was told of: what it embeds may be what one of
                    // them revoked, which only the process gone knew.
                    if entry.is_some_and(|e| embed_epoch < e.restored) {
                        return Ok(SinkDecision::DropBeforeRestored);
                    }
                    return Err(embeds_surface);
                }
            }
        }
        Ok(SinkDecision::Forward)
    }
}

/// What Viz does with a message it was sent, checked
/// ([`SinkGrants::check`]).
#[derive(Debug)]
pub enum Checked {
    /// Takes it, as this.
    Take(VizMsg),
    /// Drops it: a grant, kept; a renderer's message on its way for a
    /// sink whose local root went, or of a process already refused.
    Drop,
    /// Drops it and tells the browser this: the process's bad message.
    Refuse(VizHostMsg),
}

/// The grants of every renderer process the browser let do anything
/// (Viz's `FrameSinkManagerImpl` keeps the sinks; this, whose they are).
#[derive(Default)]
pub struct SinkGrants {
    processes: HashMap<ChildProcessId, SinkAuth>,
}

impl SinkGrants {
    /// `msg` as Viz takes it: the browser's grants are kept, and a
    /// renderer process's message to a sink of its own goes on as the
    /// sink's, if it keeps to them.
    pub fn check(&mut self, msg: VizMsg) -> Checked {
        match msg {
            VizMsg::Grant(process, grant) => {
                let auth = self.processes.entry(process).or_default();
                let refused = auth.refused;
                let applied = auth.apply(grant);
                // Nothing more comes of it, from the browser or from the
                // process by the browser: what it was let do goes.
                if auth.host_gone && auth.channel_gone {
                    self.processes.remove(&process);
                    return Checked::Drop;
                }
                match applied {
                    Err(bad) if !refused => refuse(auth, process, bad),
                    _ => Checked::Drop,
                }
            }
            // Nothing was retired of a process granted nothing: nothing is
            // let go.
            VizMsg::RetiredAckFrom(process, epoch) => {
                if let Some(auth) = self.processes.get_mut(&process)
                    && !auth.refused
                {
                    auth.ack_retired_owned(epoch);
                }
                Checked::Drop
            }
            VizMsg::FrameSinkFrom(process, sink, msg) => {
                // A process the browser granted nothing: none of what it
                // sends is its own.
                let auth = self.processes.entry(process).or_default();
                if auth.refused {
                    return Checked::Drop;
                }
                match auth.validate_message(sink, &msg) {
                    Ok(SinkDecision::Forward) => Checked::Take(VizMsg::FrameSink(sink, msg)),
                    Ok(SinkDecision::DropRetired | SinkDecision::DropBeforeRestored) => {
                        Checked::Drop
                    }
                    Err(bad) => refuse(auth, process, bad),
                }
            }
            VizMsg::GpuRasterFrom(process, to_raster) => {
                let auth = self.processes.entry(process).or_default();
                if auth.refused {
                    return Checked::Drop;
                }
                match &to_raster.msg {
                    // For a sink that is gone too: the tiles after are drawn
                    // with the glyphs that it brings.
                    GpuRasterMsg::Draw(TileBatch { sink, .. })
                    | GpuRasterMsg::Read(CanvasRead { sink, .. })
                        if !auth.had(*sink) =>
                    {
                        refuse(auth, process, FrameSinkBadMessage::UnknownFrameSink)
                    }
                    _ => Checked::Take(VizMsg::GpuRasterFrom(process, to_raster)),
                }
            }
            msg => Checked::Take(msg),
        }
    }
}

/// `process`'s bad message, which the browser is told of once: nothing
/// more of it is taken.
fn refuse(auth: &mut SinkAuth, process: ChildProcessId, bad: FrameSinkBadMessage) -> Checked {
    tracing::warn!(?process, ?bad, "viz: a renderer process's message refused");
    auth.refused = true;
    Checked::Refuse(VizHostMsg::BadMessage(process, bad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::gpu_raster::{RasterRecorder, ToGpuRaster};
    use protocol::viz::{
        CompositorFrame, CompositorFrameMetadata, CompositorRenderPass, DrawQuad, HitTestFlags,
        HitTestRegion, HitTestRegionList, LocalSurfaceId, Material, RenderPassId, SharedQuadState,
        SurfaceId, SurfaceRange,
    };

    const PROCESS: ChildProcessId = ChildProcessId(4);
    const PARENT: FrameSinkId = FrameSinkId {
        client_id: 2,
        sink_id: 1,
    };
    const CHILD: FrameSinkId = FrameSinkId {
        client_id: 3,
        sink_id: 1,
    };
    const OTHER_CHILD: FrameSinkId = FrameSinkId {
        client_id: 4,
        sink_id: 1,
    };
    const A: EmbedToken = EmbedToken([0xAA; 16]);
    const B: EmbedToken = EmbedToken([0xBB; 16]);
    const FORGED: EmbedToken = EmbedToken([0xFF; 16]);
    const EMBEDS_SURFACE: FrameSinkBadMessage =
        FrameSinkBadMessage::Invalid(InvalidFrameSinkMsg::EmbedsSurface);

    /// Where a frame names a child's surface: a quad drawing it, a
    /// hit-test region, or a surface it waits for.
    #[derive(Clone, Copy)]
    enum Names {
        Quad,
        HitTest,
        Dependency,
    }

    /// A frame of `embed_epoch` that names `surface`, as `names` says.
    fn frame(
        surface: Option<(FrameSinkId, EmbedToken)>,
        names: Names,
        embed_epoch: u64,
    ) -> CompositorFrameSinkMsg {
        let area = gfx::RectF::new(0.0, 0.0, 100.0, 100.0);
        let surface = surface.map(|(sink, token)| SurfaceId {
            frame_sink_id: sink,
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: token,
            },
        });
        let material = match (surface, names) {
            (Some(surface), Names::Quad) => Material::Surface {
                surface_range: SurfaceRange::single(surface),
                default_background_color: gfx::Color::TRANSPARENT,
            },
            _ => Material::SolidColor {
                color: gfx::Color::WHITE,
            },
        };
        let regions = match (surface, names) {
            (Some(surface), Names::HitTest) => vec![HitTestRegion {
                surface_range: SurfaceRange::single(surface),
                flags: HitTestFlags::CHILD_SURFACE,
                rect: gfx::RectF::new(0.0, 0.0, 50.0, 50.0),
                transform: gfx::Transform::IDENTITY,
                sorting_context_id: 0,
            }],
            _ => Vec::new(),
        };
        let dependencies = match (surface, names) {
            (Some(surface), Names::Dependency) => vec![surface],
            _ => Vec::new(),
        };
        CompositorFrameSinkMsg::SubmitCompositorFrame {
            local_surface_id: LocalSurfaceId::default(),
            frame: CompositorFrame {
                metadata: CompositorFrameMetadata {
                    device_scale_factor: 1.0,
                    frame_token: 1,
                    root_background_color: gfx::Color::WHITE,
                    embed_epoch,
                    activation_dependencies: dependencies,
                    ..Default::default()
                },
                resource_list: Vec::new(),
                render_pass_list: vec![CompositorRenderPass {
                    filters: Vec::new(),
                    backdrop_filters: Vec::new(),
                    backdrop_filter_bounds: None,
                    backdrop_mask: None,
                    id: RenderPassId(1),
                    output_rect: area,
                    damage_rect: area,
                    shared_quad_state_list: vec![SharedQuadState::default()],
                    quad_list: vec![DrawQuad {
                        rect: area,
                        shared_quad_state: 0,
                        material,
                    }],
                }],
                hit_test: Some(Box::new(HitTestRegionList {
                    flags: HitTestFlags::MINE,
                    bounds: area,
                    regions,
                })),
            },
        }
    }

    /// What Viz does with what `process` sends `sink`: taken (as the
    /// sink's), dropped, or refused (what it tells the browser).
    #[derive(Debug, PartialEq)]
    enum Done {
        Taken,
        Dropped,
        Refused(ChildProcessId, FrameSinkBadMessage),
    }

    fn send(
        grants: &mut SinkGrants,
        process: ChildProcessId,
        sink: FrameSinkId,
        msg: CompositorFrameSinkMsg,
    ) -> Done {
        match grants.check(VizMsg::FrameSinkFrom(process, sink, msg)) {
            Checked::Take(VizMsg::FrameSink(taken, _)) if taken == sink => Done::Taken,
            Checked::Take(msg) => panic!("taken as another's: {msg:?}"),
            Checked::Drop => Done::Dropped,
            Checked::Refuse(VizHostMsg::BadMessage(process, bad)) => Done::Refused(process, bad),
            Checked::Refuse(msg) => panic!("told the browser {msg:?}"),
        }
    }

    /// The process's `AckFrameLifecycleEpoch` again, after what it sent.
    fn ack(grants: &mut SinkGrants, process: ChildProcessId, epoch: u64) -> Done {
        match grants.check(VizMsg::RetiredAckFrom(process, epoch)) {
            Checked::Drop => Done::Dropped,
            checked => panic!("an ack is kept, and nothing more: {checked:?}"),
        }
    }

    fn grant(grants: &mut SinkGrants, process: ChildProcessId, grant: SinkGrant) -> Done {
        match grants.check(VizMsg::Grant(process, grant)) {
            Checked::Take(msg) => panic!("a grant taken: {msg:?}"),
            Checked::Drop => Done::Dropped,
            Checked::Refuse(VizHostMsg::BadMessage(process, bad)) => Done::Refused(process, bad),
            Checked::Refuse(msg) => panic!("told the browser {msg:?}"),
        }
    }

    fn begin_frame() -> CompositorFrameSinkMsg {
        CompositorFrameSinkMsg::SetNeedsBeginFrame(true)
    }

    /// What isn't a renderer process's goes on as it is; a process's
    /// message for a sink the browser let it have goes on as the sink's,
    /// and for one it didn't is its bad message, which the browser hears
    /// of once: nothing more of the process is taken. Another process is
    /// another's.
    #[test]
    fn a_process_s_message_goes_on_for_a_sink_it_was_let_have() {
        let mut grants = SinkGrants::default();
        assert!(matches!(
            grants.check(VizMsg::FrameSink(PARENT, begin_frame())),
            Checked::Take(VizMsg::FrameSink(PARENT, _))
        ));
        assert_eq!(
            send(&mut grants, PROCESS, PARENT, begin_frame()),
            Done::Refused(PROCESS, FrameSinkBadMessage::UnknownFrameSink),
            "granted nothing"
        );
        assert_eq!(
            send(&mut grants, PROCESS, PARENT, begin_frame()),
            Done::Dropped,
            "told once"
        );

        let process = ChildProcessId(5);
        assert_eq!(
            grant(&mut grants, process, SinkGrant::Own(PARENT)),
            Done::Dropped
        );
        assert_eq!(
            send(&mut grants, process, PARENT, begin_frame()),
            Done::Taken
        );
        assert_eq!(
            send(&mut grants, ChildProcessId(6), PARENT, begin_frame()),
            Done::Refused(ChildProcessId(6), FrameSinkBadMessage::UnknownFrameSink),
            "another process's"
        );
        assert_eq!(
            send(&mut grants, process, CHILD, begin_frame()),
            Done::Refused(process, FrameSinkBadMessage::UnknownFrameSink)
        );
        assert_eq!(
            send(&mut grants, process, PARENT, begin_frame()),
            Done::Dropped
        );
        assert_eq!(
            grant(&mut grants, process, SinkGrant::Own(CHILD)),
            Done::Dropped
        );
        assert_eq!(
            send(&mut grants, process, CHILD, begin_frame()),
            Done::Dropped
        );
    }

    /// In a GPU process started again, a sink's revocations are as of the
    /// epoch the browser restores, and what they were isn't known: a frame
    /// drawn before it that embeds what Viz wasn't let it (what one of
    /// them may have revoked while the frame was on its way) is dropped,
    /// not refused; one drawn as of it or after is checked as any is, and
    /// may say it was drawn as late as it. A sink the process doesn't have
    /// is restored nothing.
    #[test]
    fn a_frame_drawn_before_restored_revocations_is_dropped() {
        for names in [Names::Quad, Names::HitTest, Names::Dependency] {
            let mut grants = SinkGrants::default();
            let restored = SinkGrant::Restored {
                parent: PARENT,
                epoch: 3,
            };
            assert_eq!(grant(&mut grants, PROCESS, restored), Done::Dropped);
            assert_eq!(
                send(&mut grants, PROCESS, PARENT, frame(None, names, 0)),
                Done::Refused(PROCESS, FrameSinkBadMessage::UnknownFrameSink),
                "restored before it was the process's: nothing"
            );
            // Had after: still restored nothing.
            let late = ChildProcessId(7);
            for given in [restored, SinkGrant::Own(PARENT)] {
                assert_eq!(grant(&mut grants, late, given), Done::Dropped);
            }
            assert_eq!(
                send(&mut grants, late, PARENT, frame(Some((CHILD, B)), names, 1)),
                Done::Refused(late, EMBEDS_SURFACE),
                "restored before it was the process's, had after: nothing"
            );

            let process = ChildProcessId(5);
            for given in [
                SinkGrant::Own(PARENT),
                SinkGrant::Restored {
                    parent: PARENT,
                    epoch: 3,
                },
                SinkGrant::Embed {
                    parent: PARENT,
                    child: CHILD,
                    token: A,
                    epoch: 3,
                },
            ] {
                assert_eq!(grant(&mut grants, process, given), Done::Dropped);
            }
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((CHILD, A)), names, 3)
                ),
                Done::Taken,
                "drawn as late as the restored epoch"
            );
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((CHILD, A)), names, 1)
                ),
                Done::Taken,
                "drawn before, embedding what it may"
            );
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((CHILD, B)), names, 2)
                ),
                Done::Dropped,
                "drawn before, maybe embedding what was revoked"
            );
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((OTHER_CHILD, A)), names, 0)
                ),
                Done::Dropped
            );
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((CHILD, A)), names, 4)
                ),
                Done::Refused(process, EMBEDS_SURFACE),
                "drawn after a revocation never made"
            );

            let process = ChildProcessId(6);
            for given in [
                SinkGrant::Own(PARENT),
                SinkGrant::Restored {
                    parent: PARENT,
                    epoch: 3,
                },
            ] {
                assert_eq!(grant(&mut grants, process, given), Done::Dropped);
            }
            assert_eq!(
                send(
                    &mut grants,
                    process,
                    PARENT,
                    frame(Some((CHILD, FORGED)), names, 3)
                ),
                Done::Refused(process, EMBEDS_SURFACE),
                "drawn as of the restored epoch, embedding what it wasn't let"
            );
        }
    }

    /// A sink's frame may embed, hit-test or wait for only a child's
    /// surface of the token the browser let it embed; one revoked (another
    /// token of the child's, or the child taken away) while its frames
    /// were on their way, till one says it was drawn after the
    /// revocation; and one that says it was drawn after a revocation the
    /// browser never made is refused.
    #[test]
    fn a_frame_embeds_what_its_sink_was_let_embed() {
        for names in [Names::Quad, Names::HitTest, Names::Dependency] {
            // Each case a process of its own: a refusal ends what is
            // taken of one.
            let mut grants = SinkGrants::default();
            let mut process = 10;
            let mut fresh = |grants: &mut SinkGrants, given: &[SinkGrant]| {
                process += 1;
                let process = ChildProcessId(process);
                assert_eq!(
                    grant(grants, process, SinkGrant::Own(PARENT)),
                    Done::Dropped
                );
                for given in given {
                    assert_eq!(grant(grants, process, *given), Done::Dropped);
                }
                process
            };
            let embed = |child, token, epoch| SinkGrant::Embed {
                parent: PARENT,
                child,
                token,
                epoch,
            };
            let refused = |process| Done::Refused(process, EMBEDS_SURFACE);

            let sent = |grants: &mut SinkGrants, p, surface, epoch| {
                send(grants, p, PARENT, frame(surface, names, epoch))
            };
            let p = fresh(&mut grants, &[]);
            assert_eq!(sent(&mut grants, p, None, 0), Done::Taken);
            assert_eq!(
                sent(&mut grants, p, Some((CHILD, A)), 0),
                refused(p),
                "never let"
            );

            let p = fresh(&mut grants, &[embed(CHILD, A, 0)]);
            assert_eq!(sent(&mut grants, p, Some((CHILD, A)), 0), Done::Taken);
            assert_eq!(
                sent(&mut grants, p, Some((CHILD, FORGED)), 0),
                refused(p),
                "token"
            );
            let p = fresh(&mut grants, &[embed(CHILD, A, 0)]);
            assert_eq!(
                sent(&mut grants, p, Some((OTHER_CHILD, A)), 0),
                refused(p),
                "child"
            );

            // Another token: the old one's frames go on, even with none
            // of the child's between, till one says it was drawn after.
            let p = fresh(&mut grants, &[embed(CHILD, A, 0), embed(CHILD, B, 1)]);
            assert_eq!(sent(&mut grants, p, Some((CHILD, A)), 0), Done::Taken);
            assert_eq!(sent(&mut grants, p, None, 0), Done::Taken);
            assert_eq!(sent(&mut grants, p, Some((CHILD, A)), 0), Done::Taken);
            assert_eq!(sent(&mut grants, p, Some((CHILD, B)), 1), Done::Taken);
            assert_eq!(
                sent(&mut grants, p, Some((CHILD, A)), 1),
                refused(p),
                "heard"
            );

            // Taken away: the same.
            let revoke = SinkGrant::RevokeEmbed {
                parent: PARENT,
                child: CHILD,
                epoch: 2,
            };
            let p = fresh(
                &mut grants,
                &[embed(CHILD, A, 0), embed(CHILD, B, 1), revoke],
            );
            assert_eq!(sent(&mut grants, p, Some((CHILD, A)), 0), Done::Taken);
            assert_eq!(sent(&mut grants, p, Some((CHILD, B)), 1), Done::Taken);
            assert_eq!(sent(&mut grants, p, Some((CHILD, B)), 1), Done::Taken);
            assert_eq!(sent(&mut grants, p, None, 2), Done::Taken);
            assert_eq!(
                sent(&mut grants, p, Some((CHILD, B)), 2),
                refused(p),
                "heard"
            );
            let p = fresh(
                &mut grants,
                &[embed(CHILD, A, 0), embed(CHILD, B, 1), revoke],
            );
            assert_eq!(sent(&mut grants, p, None, 3), refused(p), "never made");

            // All taken away.
            let revoke_all = SinkGrant::RevokeAllEmbeds {
                parent: PARENT,
                epoch: 1,
            };
            let p = fresh(
                &mut grants,
                &[embed(CHILD, A, 0), embed(OTHER_CHILD, B, 0), revoke_all],
            );
            assert_eq!(sent(&mut grants, p, Some((OTHER_CHILD, B)), 0), Done::Taken);
            assert_eq!(
                sent(&mut grants, p, Some((CHILD, A)), 1),
                refused(p),
                "heard"
            );

            // Let embed it again: the revocation goes.
            let p = fresh(
                &mut grants,
                &[embed(CHILD, A, 0), revoke_all, embed(CHILD, A, 1)],
            );
            assert_eq!(sent(&mut grants, p, Some((CHILD, A)), 1), Done::Taken);
            // A frame of no sink with embeds, that says it heard of one.
            let p = fresh(&mut grants, &[]);
            assert_eq!(sent(&mut grants, p, None, 1), refused(p), "no revocation");
        }
    }

    /// A sink whose local root went: what was on its way for it is
    /// dropped, the others' go on; once the process says it heard, a
    /// message for it is the process's bad message. One retired as its
    /// process ends is dropped for as long as the process lives.
    #[test]
    fn a_retired_sink_s_messages_are_dropped_till_its_process_hears() {
        let mut grants = SinkGrants::default();
        let sink_b = FrameSinkId {
            client_id: 2,
            sink_id: 2,
        };
        for given in [SinkGrant::Own(PARENT), SinkGrant::Own(sink_b)] {
            assert_eq!(grant(&mut grants, PROCESS, given), Done::Dropped);
        }
        let retire = |sink, epoch| SinkGrant::Retire { sink, epoch };
        assert_eq!(
            grant(&mut grants, PROCESS, retire(PARENT, Some(1))),
            Done::Dropped
        );
        assert_eq!(
            send(&mut grants, PROCESS, PARENT, begin_frame()),
            Done::Dropped
        );
        assert_eq!(
            send(&mut grants, PROCESS, sink_b, begin_frame()),
            Done::Taken
        );
        assert_eq!(ack(&mut grants, PROCESS, 1), Done::Dropped);
        assert_eq!(
            grant(&mut grants, PROCESS, retire(sink_b, None)),
            Done::Dropped
        );
        assert_eq!(ack(&mut grants, PROCESS, 2), Done::Dropped);
        assert_eq!(
            send(&mut grants, PROCESS, sink_b, begin_frame()),
            Done::Dropped,
            "as long as the process lives"
        );
        assert_eq!(
            send(&mut grants, PROCESS, PARENT, begin_frame()),
            Done::Refused(PROCESS, FrameSinkBadMessage::UnknownFrameSink),
            "heard"
        );

        // Retired at 0: no epoch the process acknowledges; anything of
        // it is refused.
        let process = ChildProcessId(9);
        assert_eq!(
            grant(&mut grants, process, SinkGrant::Own(PARENT)),
            Done::Dropped
        );
        assert_eq!(
            grant(&mut grants, process, retire(PARENT, Some(0))),
            Done::Dropped
        );
        assert_eq!(
            send(&mut grants, process, PARENT, begin_frame()),
            Done::Refused(process, FrameSinkBadMessage::UnknownFrameSink)
        );
    }

    /// What a process was let do goes once both the browser let go of it
    /// and its channel is over, whichever comes first; till then, it is
    /// kept.
    /// What a sink may embed is kept only while the process has the sink:
    /// a sink's number is never given again, so what a retired one could
    /// embed would be kept for nothing, one more each time a process's
    /// page is swapped.
    #[test]
    fn what_a_sink_may_embed_goes_with_the_sink() {
        let mut grants = SinkGrants::default();
        let embeds = |grants: &SinkGrants| {
            grants
                .processes
                .get(&PROCESS)
                .map_or(0, |auth| auth.embeds.len())
        };
        let embed = |parent| SinkGrant::Embed {
            parent,
            child: CHILD,
            token: A,
            epoch: 0,
        };
        for given in [SinkGrant::Own(PARENT), embed(PARENT)] {
            assert_eq!(grant(&mut grants, PROCESS, given), Done::Dropped);
        }
        assert_eq!(embeds(&grants), 1);
        for epoch in [Some(1), None] {
            let mut grants = SinkGrants::default();
            for given in [
                SinkGrant::Own(PARENT),
                embed(PARENT),
                SinkGrant::Retire {
                    sink: PARENT,
                    epoch,
                },
            ] {
                assert_eq!(grant(&mut grants, PROCESS, given), Done::Dropped);
            }
            assert_eq!(embeds(&grants), 0, "retired at {epoch:?}");
            assert_eq!(grant(&mut grants, PROCESS, embed(PARENT)), Done::Dropped);
            assert_eq!(embeds(&grants), 0, "let embed once retired at {epoch:?}");
        }
    }

    #[test]
    fn what_a_process_was_let_do_goes_once_nothing_more_of_it_comes() {
        for ends in [
            [SinkGrant::HostGone, SinkGrant::ChannelGone],
            [SinkGrant::ChannelGone, SinkGrant::HostGone],
        ] {
            let mut grants = SinkGrants::default();
            assert_eq!(
                grant(&mut grants, PROCESS, SinkGrant::Own(PARENT)),
                Done::Dropped
            );
            assert_eq!(grant(&mut grants, PROCESS, ends[0]), Done::Dropped);
            assert_eq!(
                send(&mut grants, PROCESS, PARENT, begin_frame()),
                Done::Taken
            );
            assert_eq!(grants.processes.len(), 1);
            assert_eq!(grant(&mut grants, PROCESS, ends[1]), Done::Dropped);
            assert!(grants.processes.is_empty());
        }
        // A refused one's too.
        let mut grants = SinkGrants::default();
        let _ = send(&mut grants, PROCESS, PARENT, begin_frame());
        for end in [SinkGrant::HostGone, SinkGrant::ChannelGone] {
            assert_eq!(grant(&mut grants, PROCESS, end), Done::Dropped);
        }
        assert!(grants.processes.is_empty());
    }

    /// Past the limit of revocations kept for a sink's frames to hear of,
    /// the process can't be let go on: a grant that would keep one more is
    /// its bad message, told at once; taking all away, at the sink's next
    /// frame.
    #[test]
    fn past_the_revocations_kept_the_process_is_refused() {
        let mut grants = SinkGrants::default();
        assert_eq!(
            grant(&mut grants, PROCESS, SinkGrant::Own(PARENT)),
            Done::Dropped
        );
        let limit = u64::try_from(protocol::retirement::MAX_RETIRED_ENTRIES).unwrap();
        let token = |i: u64| {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&i.to_le_bytes());
            EmbedToken(bytes)
        };
        let embed = |i| SinkGrant::Embed {
            parent: PARENT,
            child: CHILD,
            token: token(i),
            epoch: i,
        };
        for i in 0..=limit {
            assert_eq!(grant(&mut grants, PROCESS, embed(i)), Done::Dropped, "{i}");
        }
        assert_eq!(
            grant(&mut grants, PROCESS, embed(limit + 1)),
            Done::Refused(PROCESS, EMBEDS_SURFACE)
        );
        assert_eq!(
            grant(&mut grants, PROCESS, embed(limit + 2)),
            Done::Dropped,
            "told once"
        );

        let process = ChildProcessId(5);
        assert_eq!(
            grant(&mut grants, process, SinkGrant::Own(PARENT)),
            Done::Dropped
        );
        for i in 0..limit {
            let child = FrameSinkId {
                client_id: 3,
                sink_id: u32::try_from(i).unwrap(),
            };
            let given = SinkGrant::Embed {
                parent: PARENT,
                child,
                token: A,
                epoch: 0,
            };
            assert_eq!(grant(&mut grants, process, given), Done::Dropped);
        }
        for epoch in [1, 2] {
            let all = SinkGrant::RevokeAllEmbeds {
                parent: PARENT,
                epoch,
            };
            assert_eq!(grant(&mut grants, process, all), Done::Dropped);
            if epoch == 1 {
                let child = FrameSinkId {
                    client_id: 3,
                    sink_id: 0,
                };
                let again = SinkGrant::Embed {
                    parent: PARENT,
                    child,
                    token: B,
                    epoch: 1,
                };
                assert_eq!(grant(&mut grants, process, again), Done::Dropped);
            }
        }
        assert_eq!(
            send(&mut grants, process, PARENT, frame(None, Names::Quad, 2)),
            Done::Refused(process, EMBEDS_SURFACE)
        );
    }

    /// A token let embed again is no longer kept as revoked: its place
    /// among the revocations kept is another's, so a process that fills
    /// them and lets one back isn't past the limit at its next.
    #[test]
    fn a_token_let_again_gives_up_its_place_among_the_revoked() {
        let mut grants = SinkGrants::default();
        assert_eq!(
            grant(&mut grants, PROCESS, SinkGrant::Own(PARENT)),
            Done::Dropped
        );
        let limit = u32::try_from(protocol::retirement::MAX_RETIRED_ENTRIES).unwrap();
        let child = |sink_id| FrameSinkId {
            client_id: 3,
            sink_id,
        };
        let embed = |sink_id, epoch| SinkGrant::Embed {
            parent: PARENT,
            child: child(sink_id),
            token: A,
            epoch,
        };
        for i in 0..limit {
            assert_eq!(grant(&mut grants, PROCESS, embed(i, 0)), Done::Dropped);
        }
        let all = SinkGrant::RevokeAllEmbeds {
            parent: PARENT,
            epoch: 1,
        };
        assert_eq!(grant(&mut grants, PROCESS, all), Done::Dropped);
        // The first back, then another let and taken away.
        let revoke = SinkGrant::RevokeEmbed {
            parent: PARENT,
            child: child(limit),
            epoch: 2,
        };
        for given in [embed(0, 1), embed(limit, 1), revoke] {
            assert_eq!(grant(&mut grants, PROCESS, given), Done::Dropped);
        }
        assert_eq!(
            send(
                &mut grants,
                PROCESS,
                PARENT,
                frame(Some((child(0), A)), Names::Quad, 2)
            ),
            Done::Taken
        );
    }

    /// Tiles for the GPU to draw go on as the process's if they are for a sink
    /// that it was let have, or had: later ones build on them. So does what it reads of
    /// its canvases. For any other
    /// they are its bad message, and nothing more of it is taken. That it lets
    /// go of what it keeps names no sink.
    #[test]
    fn a_process_s_tiles_are_drawn_for_a_sink_it_had() {
        let tiles = |sink| {
            GpuRasterMsg::Draw(protocol::gpu_raster::TileBatch {
                sink,
                tiles: Default::default(),
                images: Default::default(),
                words: 0,
                commands: Default::default(),
            })
        };
        let send = |grants: &mut SinkGrants, process, msg| {
            // Whichever of its recorders it is.
            let recorder = RasterRecorder::Canvases;
            let msg = VizMsg::GpuRasterFrom(process, ToGpuRaster { recorder, msg });
            match grants.check(msg) {
                Checked::Take(VizMsg::GpuRasterFrom(of, msg)) if of == process => {
                    assert_eq!(msg.recorder, recorder);
                    Done::Taken
                }
                Checked::Take(msg) => panic!("taken as another's: {msg:?}"),
                Checked::Drop => Done::Dropped,
                Checked::Refuse(VizHostMsg::BadMessage(process, bad)) => {
                    Done::Refused(process, bad)
                }
                Checked::Refuse(msg) => panic!("told the browser {msg:?}"),
            }
        };
        let mut grants = SinkGrants::default();
        for sink in [PARENT, CHILD, OTHER_CHILD] {
            grant(&mut grants, PROCESS, SinkGrant::Own(sink));
        }
        let retire = |sink, epoch| SinkGrant::Retire { sink, epoch };
        grant(&mut grants, PROCESS, retire(CHILD, Some(1)));
        grant(&mut grants, PROCESS, retire(OTHER_CHILD, None));
        let reads = |sink| {
            let picture = protocol::viz::Mailbox(1);
            GpuRasterMsg::Read(CanvasRead {
                sink,
                picture,
                from: 0,
            })
        };
        for sink in [PARENT, CHILD, OTHER_CHILD] {
            assert_eq!(send(&mut grants, PROCESS, tiles(sink)), Done::Taken);
            assert_eq!(send(&mut grants, PROCESS, reads(sink)), Done::Taken);
        }
        for msg in [GpuRasterMsg::Begin, GpuRasterMsg::LetGo] {
            assert_eq!(send(&mut grants, PROCESS, msg), Done::Taken);
        }
        // It said that it heard: nothing more is on its way for it.
        ack(&mut grants, PROCESS, 1);
        assert_eq!(
            send(&mut grants, PROCESS, tiles(CHILD)),
            Done::Refused(PROCESS, FrameSinkBadMessage::UnknownFrameSink)
        );
        for msg in [tiles(PARENT), reads(PARENT), GpuRasterMsg::LetGo] {
            assert_eq!(send(&mut grants, PROCESS, msg), Done::Dropped);
        }

        // Another's, and one past what is kept of those that are gone.
        for (process, msg) in [(5, tiles(PARENT)), (7, reads(PARENT))] {
            let process = ChildProcessId(process);
            assert_eq!(
                send(&mut grants, process, msg),
                Done::Refused(process, FrameSinkBadMessage::UnknownFrameSink)
            );
        }
        let process = ChildProcessId(6);
        for sink in [PARENT, CHILD] {
            grant(&mut grants, process, SinkGrant::Own(sink));
        }
        grant(&mut grants, process, retire(CHILD, Some(0)));
        assert_eq!(
            send(&mut grants, process, tiles(PARENT)),
            Done::Refused(process, FrameSinkBadMessage::UnknownFrameSink)
        );
    }
}
