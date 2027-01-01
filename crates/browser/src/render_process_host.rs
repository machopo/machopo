use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use base::AtomicSequenceNumber;
use base::memory::{self, Part};
use bytes::Bytes;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, LoopHandle, Received};
use ipc::platform::Channel;
use net::{AtRedirects, BlobPartition, LoadHandle, NetworkContext, UrlLoaderClient};
use protocol::content_security_policy::{WireCspViolation, WireCspViolations};
use protocol::control_channel::{self, ChannelLink, SendError, send_over, to_browser, to_renderer};
use protocol::frame_sink_channel::{FromBrowser, TILE_REGION_LEN, TILE_REGIONS};
use protocol::input::InputEvent;
use protocol::memory_instrumentation::MemoryDumpAnswer;
use protocol::message_name::Named;
use protocol::network::{
    CompletionStatus, LoadResult, NetError, NetErrorCode, RedirectInfo, RequestDestination,
    ResourceRequest, ResponseHead, TrustedParams,
};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    CompositorMsg, FrameLoadType, FrameReplicationState, HistoryEntryParams, NavigationLoad,
    RendererHostMsg, RendererMsg, Routed, VisualProperties,
};
use protocol::request::{RequestIds, RequestOwner, RequestRoute, Responder};
use protocol::viz::{
    ChildProcessId, CompositorFrameSinkClientMsg, CompositorFrameSinkSender, EmbedToken,
    FrameSinkClient, FrameSinkId, SinkGrant, ToSink, VizMsg, VizSender,
};
use protocol::{
    DedicatedWorkerToken, DevToolsFrameToken, LocalFrameToken, PageToken, RemoteFrameToken,
    SharedWorkerToken, WorkerToken,
};
use renderer::{
    ChildInit, CompositorSender, RendererEndpoints, RendererFlags, RendererSender,
    ScriptEngineFactory,
};
use site::csp::{Policy, Violation};

use crate::StoragePartition;
use crate::bad_message::BadMessageReason;
use crate::child_process_launcher::{self, ChildProcess};
use crate::font_data_service::{FontDataService, FontRequest, SERVES_SYSTEM_FONTS};
use crate::hang_monitor::Responsiveness;
use crate::memory_instrumentation::{ClientProcess, ProcessType};
use crate::navigation_controller::SavedHistoryState;
use crate::origin_bound::{OriginBound, RedirectChain};
use crate::renderer_budget::RendererBudget;
use crate::site_info::SiteInfo;

/// How a renderer is run (Chromium's `--single-process`, or not).
#[derive(Clone)]
pub enum RendererLauncher {
    /// As threads of this process, with the script engines given: its
    /// messages are moved, not serialized.
    InProcess(ScriptEngineFactory),
    /// As a process of its own. `start` makes the command that starts one:
    /// the embedder's executable, told to be a renderer (it takes its end
    /// with `ipc::platform::inherited` and runs `renderer::run_child_process`,
    /// with the engines it picks itself). `wasm_engine` tells the browser
    /// whether the child process includes a wasm script engine.
    Process {
        start: Arc<dyn Fn() -> ChildProcess + Send + Sync>,
        wasm_engine: bool,
    },
    /// With nothing at the other end, for tests and fuzzing: what the
    /// browser sends the renderer waits in queues nobody reads, and the
    /// renderer's messages are whatever the caller hands in
    /// (`WebContents::deliver_from_renderer`), each handled before the
    /// call returns, by the same object that handles a real renderer's.
    Detached,
}

impl std::fmt::Debug for RendererLauncher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InProcess(_) => "RendererLauncher::InProcess",
            Self::Process { .. } => "RendererLauncher::Process",
            Self::Detached => "RendererLauncher::Detached",
        })
    }
}

impl RendererLauncher {
    /// Whether the renderers it starts have a wasm engine: when false,
    /// documents declaring `<meta name="script" content="wasm">` still run
    /// with `ScriptEngineKind::JavaScript`.
    pub fn has_wasm_engine(&self) -> bool {
        match self {
            Self::InProcess(script_engine) => script_engine.wasm_engine.is_some(),
            Self::Process { wasm_engine, .. } => *wasm_engine,
            Self::Detached => false,
        }
    }
}

/// What the IO thread forwards of a renderer's messages
/// (`RenderProcessHost::forwarding`).
#[derive(Clone, Copy)]
#[repr(u8)]
enum Forwarding {
    /// Forward everything.
    All = 0,
    /// Forward only `RendererHostMsg::RendererGone`: the host was killed or
    /// crashed by one tab, so other tabs sharing it still hear that it died
    /// while no further payload or bad messages from it are delivered.
    Gone = 1,
    /// Forward nothing: the host has no remaining users (unloading or
    /// abandoned).
    Nothing = 2,
}

impl Forwarding {
    fn passes(forwarding: u8, msg: &Result<Routed<RendererHostMsg>, BadMessageReason>) -> bool {
        match forwarding {
            f if f == Self::All as u8 => true,
            f if f == Self::Gone as u8 => matches!(
                msg,
                Ok(Routed {
                    msg: RendererHostMsg::RendererGone,
                    ..
                })
            ),
            _ => false,
        }
    }
}

/// The epochs of a renderer process's sinks' revocations ran out (after
/// `u64::MAX` of them): the process can't be let go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EpochsExhausted;

/// What one sink of a renderer process may embed, as the browser told Viz:
/// to number its revocations, which the sink's frames say they were drawn
/// after (`CompositorFrameMetadata::embed_epoch`).
#[derive(Default)]
struct GrantedEmbeds {
    active: HashMap<FrameSinkId, EmbedToken>,
    /// The latest revocation's number: 0 before any.
    epoch: u64,
}

impl GrantedEmbeds {
    /// The next revocation's number.
    fn next_epoch(&mut self) -> Result<u64, EpochsExhausted> {
        self.epoch = self.epoch.checked_add(1).ok_or(EpochsExhausted)?;
        Ok(self.epoch)
    }
}

/// What the browser let a renderer process's sinks do (`Process` mode),
/// which Viz checks the process's messages for its sinks by
/// ([`SinkGrant`]): each change is told Viz as it is made, before the
/// renderer is told what it allows. With Viz threads of the browser's, by
/// the way the renderer's messages take to Viz, so Viz has it first; with
/// Viz in a GPU process, the renderer's messages go by a channel of their
/// own, so the changes are numbered and the renderer is told how many
/// there are before what they allow, and waits for the GPU process to have
/// as many (`protocol::frame_sink_channel`). Kept here, on the UI thread,
/// are what the changes are made from: the sink each local root draws
/// into, to retire it with the local root, and what each sink may embed,
/// to number the revocations; and what a GPU process started in place of
/// one gone is told again: the sinks retired that the process hasn't said
/// it heard of.
struct GrantedSinks {
    viz: VizSender,
    process: ChildProcessId,
    /// The renderer's channel, when its messages to Viz go by a channel of
    /// their own: what the numbers are told by.
    numbered_for: Option<ChannelLink>,
    /// How many of the changes that allow the renderer something Viz has
    /// been told ([`SinkGrant::is_numbered`]), as the GPU process counts
    /// them.
    told: u64,
    local_root_sinks: HashMap<LocalFrameToken, FrameSinkId>,
    embeds: HashMap<FrameSinkId, GrantedEmbeds>,
    /// The sinks retired, in order, with the epoch the process is to
    /// acknowledge (`AckFrameLifecycleEpoch`): what it sent them before it
    /// heard may still be on its way to a GPU process started again. None,
    /// as long as the process lives.
    retiring: Vec<(FrameSinkId, Option<u64>)>,
}

impl GrantedSinks {
    fn new(viz: VizSender, process: ChildProcessId, numbered_for: Option<ChannelLink>) -> Self {
        Self {
            viz,
            process,
            numbered_for,
            told: 0,
            local_root_sinks: HashMap::new(),
            embeds: HashMap::new(),
            retiring: Vec::new(),
        }
    }

    fn tell(&mut self, grant: SinkGrant) {
        self.tell_viz(grant);
        if !grant.is_numbered() {
            return;
        }
        // Gone: the renderer is ending, and the browser hears it by its
        // channel.
        if let Some(renderer) = &self.numbered_for
            && let Err(error) = send_over(
                renderer,
                to_renderer::VIZ,
                &FromBrowser::GrantsUpTo(self.told),
            )
        {
            tracing::debug!(?error, "the grants' number after the renderer's channel");
        }
    }

    /// Tells Viz `grant`, counted if it is numbered. Not sent, Viz has
    /// gone: the browser is ending, and hears it from Viz's host; or its
    /// GPU process has, and the one started in its place is told again.
    fn tell_viz(&mut self, grant: SinkGrant) {
        if let Err(error) = self.viz.send(VizMsg::Grant(self.process, grant)) {
            tracing::debug!(?error, ?grant, "a grant for Viz after it went");
        }
        if grant.is_numbered() {
            // One a grant: never near the end of a `u64`.
            self.told = self.told.saturating_add(1);
        }
    }

    /// The process heard of the sinks retired as of `epoch`: what it sent
    /// them before has gone to Viz.
    fn ack_retired(&mut self, epoch: u64) {
        self.retiring
            .retain(|&(_, retired)| retired.is_none_or(|retired| retired > epoch));
    }

    /// A GPU process is started in place of one gone: it is told what the
    /// process may do as it is now, counted from 0, and the renderer, if
    /// its messages go by a channel of their own, gets another, with how
    /// many there are (`FromBrowser::Channel`). First the GPU process
    /// hears of the renderer's channel, which it counts the grants of;
    /// then the grants, the sinks before what they may embed: each sink it
    /// has, each it retired that the process hasn't acknowledged (it is
    /// let have it, then retired, as what it sent before may still come),
    /// each revocation's epoch, and what each may embed as of it. The
    /// renderer, which may still say what was revoked before, isn't
    /// refused it (`SinkGrant::Restored`).
    ///
    /// Viz threads of the browser's in place of a GPU process that can't
    /// run any more are told the grants the same way, unnumbered, and
    /// such a renderer is told its messages go by its channel to the
    /// browser from now on (`FromBrowser::ViaBrowser`), with the regions
    /// for its tiles there that one starting so gets: what it sends after
    /// comes to Viz after the grants, by the same queue.
    ///
    /// Whether the renderer hears of it by a message of its own, and loses
    /// its sinks' context itself.
    fn tell_again(&mut self) -> bool {
        // A GPU process that can't run any more: none runs from now on.
        let via_browser = if self.viz.is_process() {
            None
        } else {
            self.numbered_for.take()
        };
        let channel = self
            .numbered_for
            .as_ref()
            .map(|renderer| self.viz.connect_renderer(self.process, renderer));
        self.told = 0;
        let sinks: Vec<FrameSinkId> = self.local_root_sinks.values().copied().collect();
        for sink in sinks {
            self.tell_viz(SinkGrant::Own(sink));
        }
        for (sink, epoch) in self.retiring.clone() {
            self.tell_viz(SinkGrant::Own(sink));
            self.tell_viz(SinkGrant::Retire { sink, epoch });
        }
        let mut embeds = Vec::new();
        for (&parent, entry) in &self.embeds {
            let epoch = entry.epoch;
            if epoch > 0 {
                embeds.push(SinkGrant::Restored { parent, epoch });
            }
            embeds.extend(
                entry
                    .active
                    .iter()
                    .map(|(&child, &token)| SinkGrant::Embed {
                        parent,
                        child,
                        token,
                        epoch,
                    }),
            );
        }
        for grant in embeds {
            self.tell_viz(grant);
        }
        let told_by_channel = channel.is_some();
        match channel {
            Some(Some(end)) => {
                if let Err(error) = end.give(self.told) {
                    tracing::debug!(?error, "a channel to the GPU process after the renderer's");
                }
            }
            // The GPU process has gone again, and the one started in its
            // place gives the renderer one; or none is, and machopo ends.
            Some(None) => {
                tracing::debug!(process = ?self.process, "no channel to the GPU process started again");
            }
            None => {}
        }
        let Some(renderer) = via_browser else {
            return told_by_channel;
        };
        for _ in 0..TILE_REGIONS {
            renderer.grant_to_peer(TILE_REGION_LEN);
        }
        // Gone: the renderer is ending, and the browser hears it by its
        // channel.
        if let Err(error) = send_over(&renderer, to_renderer::VIZ, &FromBrowser::ViaBrowser) {
            tracing::debug!(?error, "Viz by the browser after the renderer's channel");
        }
        true
    }

    fn add_local_root_sink(&mut self, local_root: LocalFrameToken, sink: FrameSinkId) {
        self.local_root_sinks.insert(local_root, sink);
        self.tell(SinkGrant::Own(sink));
    }

    /// Retires the sink `local_root` drew into: what the process sent for
    /// it before it heard is dropped, till it acknowledges `epoch` (with
    /// none, as long as the process lives). A sink's number is never given
    /// again, so what it could embed goes with it.
    fn retire_local_root_sink(&mut self, local_root: LocalFrameToken, epoch: Option<u64>) {
        if let Some(sink) = self.local_root_sinks.remove(&local_root) {
            self.embeds.remove(&sink);
            self.retiring.push((sink, epoch));
            self.tell(SinkGrant::Retire { sink, epoch });
        }
    }

    fn grant_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
        token: EmbedToken,
    ) -> Result<u64, EpochsExhausted> {
        let entry = self.embeds.entry(parent).or_default();
        // Another token's surfaces of `child` are revoked.
        let epoch = match entry.active.get(&child) {
            Some(old) if *old != token => entry.next_epoch()?,
            _ => entry.epoch,
        };
        entry.active.insert(child, token);
        self.tell(SinkGrant::Embed {
            parent,
            child,
            token,
            epoch,
        });
        Ok(epoch)
    }

    fn revoke_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Result<Option<u64>, EpochsExhausted> {
        let Some(entry) = self.embeds.get_mut(&parent) else {
            return Ok(None);
        };
        if entry.active.remove(&child).is_none() {
            return Ok(None);
        }
        let epoch = entry.next_epoch()?;
        self.tell(SinkGrant::RevokeEmbed {
            parent,
            child,
            epoch,
        });
        Ok(Some(epoch))
    }

    fn revoke_all_embeds(&mut self, parent: FrameSinkId) -> Result<(), EpochsExhausted> {
        let Some(entry) = self.embeds.get_mut(&parent) else {
            return Ok(());
        };
        if entry.active.is_empty() {
            return Ok(());
        }
        entry.active.clear();
        let epoch = entry.next_epoch()?;
        self.tell(SinkGrant::RevokeAllEmbeds { parent, epoch });
        Ok(())
    }
}

impl Drop for GrantedSinks {
    /// The browser let go of the process (its host is gone): Viz lets go
    /// of what it was let do once its channel is over too, as what it sent
    /// before may still be on its way.
    fn drop(&mut self) {
        self.tell(SinkGrant::HostGone);
    }
}

/// A renderer process's message to its sink, as the browser's IO thread
/// reads it: checked can be right (`CompositorFrameSinkMsg::check`, as
/// Chromium's mojo traits check a frame as it is read), then on to Viz,
/// which checks it is for a sink of the process's own and embeds only
/// what the browser let it ([`SinkGrant`]).
fn check_frame_sink(to_sink: &ToSink) -> Result<(), BadMessageReason> {
    to_sink.msg.check(true).map_err(BadMessageReason::FrameSink)
}

/// The browser's IO thread for its child processes (`BrowserThread::IO`):
/// one for the process, which waits on every renderer's channel and the
/// GPU process's, started with the first child process and never stopped.
/// `None` when the system gives no way to wait, or no thread.
pub(crate) fn io_thread() -> Option<&'static LoopHandle<Channel>> {
    static IO: OnceLock<Option<LoopHandle<Channel>>> = OnceLock::new();
    IO.get_or_init(|| {
        let (io, handle) = IoLoop::new()?;
        std::thread::Builder::new()
            .name("Chrome_IOThread".into())
            .spawn(move || {
                let _part = memory::part(Part::Ipc);
                io.run()
            })
            .ok()?;
        Some(handle)
    })
    .as_ref()
}

/// The IO thread's side of a renderer process's channel: what it sends
/// the browser goes to the object that checks it, and what it sends Viz
/// (with Viz threads of the browser's process) is checked can be right and
/// goes on to Viz as the process's. With Viz in a GPU process, it sends
/// Viz nothing here (till none runs any more, and Viz is threads of the
/// browser's in its place).
struct ChannelHost {
    /// None once the channel is over.
    host: Option<IoThreadHost>,
    process: ChildProcessId,
    viz: VizSender,
    /// Its messages to Viz went by a channel of their own as it started
    /// (with Viz in a GPU process), whose end tells Viz it is over: this
    /// one carries none, while a GPU process runs.
    to_viz_direct: bool,
    /// What it says it uses memory for is this process's. None once the
    /// channel is over: it will say no more.
    memory: Option<ClientProcess>,
}

impl Handler<Channel> for ChannelHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        // Every renderer's messages wait behind this one: what it costs
        // (its decoding, and whatever of it is copied) is what the
        // browser's IO thread is busy for.
        let _span = trace_event::trace_event!("ChannelHost::OnMessage");
        match message.destination() {
            to_browser::HOST => {
                let routed = message.decode::<Routed<RendererHostMsg>>()?;
                if let Some(host) = &mut self.host {
                    host.on_message(routed);
                }
            }
            // With Viz in a GPU process, what a renderer sends Viz goes by
            // its own channel there: on this one it is sent where nothing
            // takes it, as a destination there is none of.
            to_browser::FRAME_SINK | to_browser::ACK_RETIRED if self.viz.is_process() => {
                return Err(BadMessage::Rejected);
            }
            to_browser::FRAME_SINK => {
                let to_sink = message.decode::<ToSink>()?;
                let _span = trace_event::trace_event!("Receive", message = %Named(&to_sink.msg));
                // Checked here, as it is read, as Chromium's mojo traits
                // check a frame: what can't be right is the renderer's bad
                // message, and Viz never has it. Whose sink it is, and what
                // it may embed, Viz checks.
                match check_frame_sink(&to_sink) {
                    Ok(()) => relay_to_viz(&self.viz, self.process, to_sink),
                    Err(reason) => {
                        tracing::warn!(?reason, "a renderer's message to Viz was refused");
                        if let Some(host) = &self.host {
                            (host.forward)(Err(reason));
                        }
                    }
                }
            }
            to_browser::ACK_RETIRED => {
                let epoch = message.decode::<u64>()?;
                // Viz gone: the browser is ending, and hears it from Viz's
                // host.
                if let Err(error) = self.viz.send(VizMsg::RetiredAckFrom(self.process, epoch)) {
                    tracing::debug!(?error, "a renderer's ack for Viz after it went");
                }
            }
            to_browser::MEMORY => {
                let answer = message.decode::<MemoryDumpAnswer>()?;
                let memory = self.memory.as_ref().ok_or(BadMessage::Rejected)?;
                memory.answered(answer)?;
            }
            _ => return Err(BadMessage::Rejected),
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        tracing::debug!(?gone, "a renderer's channel is over");
        self.memory = None;
        if let Some(host) = self.host.take() {
            // After the last of its messages for Viz, on the same way: this
            // one, unless they go to a GPU process.
            if (!self.to_viz_direct || !self.viz.is_process())
                && let Err(error) = self
                    .viz
                    .send(VizMsg::Grant(self.process, SinkGrant::ChannelGone))
            {
                tracing::debug!(?error, "a renderer's channel over after Viz went");
            }
            match gone {
                // Over for what the renderer sent: a bad message as any
                // other, which the tab ends the renderer for (it may well
                // be running still).
                Gone::BadMessage(_) => (host.forward)(Err(BadMessageReason::Channel)),
                // Over for what the browser sent it and it didn't read:
                // not responding, which may be another's doing (a tab
                // that broadcasts to it), not a bad message. The host
                // ends it as it hears it gone, which comes after this.
                Gone::QueueFull => {
                    tracing::warn!(
                        renderer = host.renderer_id,
                        "a renderer isn't responding: more than a queue's limit waits for it; \
                         it is ended"
                    );
                    host.queue_full.store(true, Ordering::Release);
                }
                Gone::PeerClosed | Gone::Closed => {}
            }
            host.on_channel_closed();
        }
    }
}

/// A renderer's message to its sink, checked, on to Viz from the browser's
/// IO thread: with Viz threads of the browser's process, the message is
/// moved into Viz's queue. (With Viz in a GPU process, the renderer sends
/// it there by a channel of its own.)
fn relay_to_viz(viz: &VizSender, process: ChildProcessId, to_sink: ToSink) {
    let _span = trace_event::trace_event!("RelayToViz");
    let ToSink { frame_sink_id, msg } = to_sink;
    // Viz gone: the browser is ending, and hears it from Viz's host.
    if let Err(error) = viz.send(VizMsg::FrameSinkFrom(process, frame_sink_id, msg)) {
        tracing::debug!(
            ?error,
            ?frame_sink_id,
            "a renderer's message for Viz after it went"
        );
    }
}

/// Parameters for creating a local root inside a [`RenderProcessHost`]
/// (`RendererMsg::CreateLocalRoot`).
pub struct LocalRootInit {
    pub local_root: LocalFrameToken,
    pub devtools_frame_token: DevToolsFrameToken,
    pub page: PageToken,
    pub is_main_frame: bool,
    pub parent: Option<RemoteFrameToken>,
    pub replication: FrameReplicationState,
    /// The frame's proxy in that renderer, which the local root takes the
    /// place of as it commits.
    pub replaces: Option<RemoteFrameToken>,
    /// The frame that opened its browsing context, as that renderer knows
    /// it (a main frame's; none for one nothing there opened).
    pub opener: Option<protocol::FrameToken>,
    /// The sandboxed frame permitted to navigate this auxiliary top-level
    /// browsing context, as that renderer knows it.
    pub permitted_sandboxed_navigator: Option<protocol::FrameToken>,
    /// Whether script opened its page (a main frame's).
    pub opened_by_script: bool,
    pub frame_sink_id: FrameSinkId,
    pub visual_properties: VisualProperties,
    pub hidden: bool,
    pub focused: bool,
    pub is_focused_frame: bool,
}

/// Says why a `what` to a renderer wasn't sent: the renderer has gone, or
/// the channel refused this one (and said so, with its type) while the
/// renderer goes on.
fn log_unsent(sent: Result<(), SendError>, what: &'static str) {
    match sent {
        Ok(()) => {}
        Err(SendError::Gone) => tracing::warn!("renderer is gone; dropping {what}"),
        Err(SendError::Refused) => {
            tracing::warn!("the channel refused a {what} to the renderer; dropped");
        }
    }
}

/// Shared counter of live DevTools sessions attached to a single
/// [`RenderProcessHost`], mirrored between the host and its [`RendererHandle`]s.
///
/// Tracks the live count plus a monotonic `detach_epoch` / `last_detached_at`
/// recorded whenever the count drops to zero so `Responsiveness` can invalidate
/// an unresumed `ScriptPaused { paused: true }` as soon as the last DevTools
/// session detaches.
#[derive(Default)]
struct DevToolsSessionCounter {
    count: AtomicUsize,
    detach_epoch: AtomicU64,
    last_detached_at: Mutex<Option<Instant>>,
}

impl DevToolsSessionCounter {
    fn has_session(&self) -> bool {
        self.count.load(Ordering::Acquire) > 0
    }

    fn detach_epoch(&self) -> u64 {
        self.detach_epoch.load(Ordering::Acquire)
    }

    fn last_detached_at(&self) -> Option<Instant> {
        *self
            .last_detached_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// RAII token for one attached DevTools session on a [`RenderProcessHost`].
/// Dropping it decrements the host's live session count and advances its
/// detach epoch when the last session detaches.
pub(crate) struct DevToolsSessionAttachment {
    counter: Arc<DevToolsSessionCounter>,
}

impl Drop for DevToolsSessionAttachment {
    fn drop(&mut self) {
        let prev = self
            .counter
            .count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                Some(n.saturating_sub(1))
            })
            .unwrap_or(0);
        if prev == 1 {
            *self
                .counter
                .last_detached_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
            let _updated = self.counter.detach_epoch.try_update(
                Ordering::Release,
                Ordering::Relaxed,
                |epoch| Some(epoch.saturating_add(1)),
            );
        }
    }
}

/// Lightweight handle bound to one local root hosted inside a
/// [`RenderProcessHost`]. Allows a `WebContents` to send local-root-scoped
/// messages without borrowing [`RenderProcessHosts`].
#[derive(Clone)]
pub struct RendererHandle {
    local_root: LocalFrameToken,
    renderer_id: u64,
    to_renderer: RendererSender,
    to_compositor: CompositorSender,
    file_access: Arc<AtomicBool>,
    /// Set once a `RendererMsg::DevToolsMessage` is sent to this renderer:
    /// a DevTools command before the first commit can materialize a JS engine
    /// in the renderer, locking it to `ScriptEngineKind::JavaScript`.
    devtools_commanded: Arc<AtomicBool>,
    /// Live DevTools sessions attached to this renderer process (shared with
    /// [`RenderProcessHost`] so `ScriptPaused` is accepted only while a
    /// session is attached).
    devtools_sessions: Arc<DevToolsSessionCounter>,
    /// The numbers of the browser's requests of this renderer (its host's).
    request_ids: Arc<RequestIds>,
}

impl RendererHandle {
    pub fn id(&self) -> RendererId {
        RendererId(self.renderer_id)
    }

    pub(crate) fn renderer_id(&self) -> u64 {
        self.renderer_id
    }

    pub fn local_root(&self) -> LocalFrameToken {
        self.local_root
    }

    pub(crate) fn sender(&self) -> RendererSender {
        self.to_renderer.clone()
    }

    /// The number of the browser's next request of this renderer.
    pub(crate) fn next_request_id(&self) -> u64 {
        self.request_ids.next()
    }

    pub fn send(&self, msg: RendererMsg) {
        log_unsent(self.try_send(msg), "message");
    }

    /// Sends `msg`, a request the browser waits on: why it wasn't sent
    /// (gone, or refused by the channel) is the request's failure.
    pub(crate) fn try_send(&self, msg: RendererMsg) -> Result<(), SendError> {
        if matches!(msg, RendererMsg::DevToolsMessage { .. }) {
            self.devtools_commanded.store(true, Ordering::Relaxed);
        }
        self.to_renderer.send(Some(self.local_root), msg)
    }

    /// `WidgetInputHandler::DispatchEvent`: input goes to the renderer's
    /// compositor thread, routed to this local root.
    /// Whether it was sent: one that wasn't gets no ack.
    pub fn send_input_event(&self, event: InputEvent) -> bool {
        let sent = self.to_compositor.send(
            Some(self.local_root),
            CompositorMsg::HandleInputEvent(event),
        );
        let ok = sent.is_ok();
        log_unsent(sent, "input");
        ok
    }

    /// The end Viz tells this local root's compositor by, registered with
    /// its frame sink (`VizMsg::RegisterFrameSinkId`): each message as the
    /// compositor's own, this local root's. A context lost that is the
    /// process's (its images had no memory) or every client's (a new GPU
    /// device) comes by each of its sinks' ends, as Chromium's GPU process
    /// tells each command buffer's client.
    pub fn frame_sink_client(&self) -> FrameSinkClient {
        let to_compositor = self.to_compositor.clone();
        let local_root = self.local_root;
        FrameSinkClient::new(move |msg| match msg {
            CompositorFrameSinkClientMsg::OnBeginFrame(args) => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = to_compositor.send(Some(local_root), CompositorMsg::BeginFrame(args));
            }
            CompositorFrameSinkClientMsg::SharedImagePixelsReturned(mailbox) => {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = to_compositor.send(
                    Some(local_root),
                    CompositorMsg::SharedImagePixelsReturned { mailbox },
                );
            }
            CompositorFrameSinkClientMsg::ContextLost => {
                log_unsent(
                    to_compositor.send(Some(local_root), CompositorMsg::ContextLost),
                    "context lost",
                );
            }
            CompositorFrameSinkClientMsg::VideoFramesShown(shown) => {
                log_unsent(
                    to_compositor.send(Some(local_root), CompositorMsg::VideoFramesShown(shown)),
                    "video frames shown",
                );
            }
        })
    }

    pub(crate) fn set_file_access(&self, may: bool) {
        self.file_access.store(may, Ordering::Relaxed);
    }

    /// Registers one live DevTools session attached to this renderer process
    /// until the returned [`DevToolsSessionAttachment`] is dropped.
    pub(crate) fn attach_devtools_session(&self) -> DevToolsSessionAttachment {
        let _updated =
            self.devtools_sessions
                .count
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    Some(n.saturating_add(1))
                });
        DevToolsSessionAttachment {
            counter: Arc::clone(&self.devtools_sessions),
        }
    }

    #[cfg(test)]
    pub(crate) fn detached_for_testing(renderer_id: u64, local_root: LocalFrameToken) -> Self {
        Self::channel_for_testing(renderer_id, local_root).0
    }

    #[cfg(test)]
    pub(crate) fn channel_for_testing(
        renderer_id: u64,
        local_root: LocalFrameToken,
    ) -> (Self, renderer::RendererReceiver) {
        let (to_renderer, to_compositor, from_browser) = renderer::channel();
        (
            Self {
                local_root,
                renderer_id,
                to_renderer,
                to_compositor,
                file_access: Arc::new(AtomicBool::new(false)),
                devtools_commanded: Arc::new(AtomicBool::new(false)),
                devtools_sessions: Arc::default(),
                request_ids: Arc::default(),
            },
            from_browser,
        )
    }

    /// Asks the renderer process to shut down without waiting (whole-browser
    /// shutdown).
    pub(crate) fn ask_to_shut_down(&self) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_renderer.send(None, RendererMsg::Shutdown);
    }

    /// Sends navigation `navigation_id`'s commit for `frame`
    /// (`RenderFrameHostImpl::CommitNavigation`), the browser's request
    /// `browser_request_id` of the renderer, returning a [`LoadCompleter`]
    /// for its body completion; or why it wasn't sent, which is the
    /// commit's failure.
    pub(crate) fn commit_navigation(
        &self,
        frame: LocalFrameToken,
        params: CommitParams,
        navigation_id: u64,
        browser_request_id: u64,
        document: CommittedDocument,
        loader: u64,
    ) -> Result<LoadCompleter, SendError> {
        let completer = LoadCompleter {
            to_renderer: self.to_renderer.clone(),
            local_root: self.local_root,
            frame,
            navigation_id,
        };
        // Only an `about:blank` has its initiator's origin, and only this
        // renderer's frames are known here.
        let origin_source = params
            .initiator
            .filter(|(renderer, _)| *renderer == self.id() && document.url == "about:blank")
            .map(|(_, frame)| frame);
        let sent = self.to_renderer.send(
            Some(self.local_root),
            RendererMsg::CommitNavigation {
                frame,
                loader,
                navigation_id,
                browser_request_id,
                begin_id: params.begin_id,
                url: protocol::BoundedUrl::try_new(document.url)
                    .unwrap_or_else(|_| protocol::blocked_url()),
                error_page: document.error_page.is_some(),
                mime_type: document.mime_type,
                charset: document.charset,
                content_language: document.content_language,
                body: document.body.into(),
                body_pipe: document.body_pipe,
                history: params.history,
                navigation_start: params.navigation_start,
                loaded: document.loaded.map(Box::new),
                navigation_type: params.navigation_type,
                paint_holding: params.paint_holding,
                sandbox_flags: params.sandbox_flags,
                script_engine: params.script_engine,
                frame_name: params.frame_name,
                cross_origin_isolated: params.cross_origin_isolated,
                is_secure_context: params.is_secure_context,
                prohibits_mixed_security_contexts: document
                    .policy_container
                    .prohibits_mixed_security_contexts,
                insecure_requests_policy: document.policy_container.insecure_requests_policy,
                origin_agent_cluster: params.origin_agent_cluster,
                origin_source,
                referrer: document.referrer,
                referrer_policy: document.policy_container.referrer_policy,
                permissions_policy: params.permissions_policy,
                content_security_policies:
                    protocol::content_security_policy::WireContentSecurityPolicies::from_site(
                        &document.policy_container.content_security_policies,
                    ),
                user_activated: params.user_activated,
            },
        );
        sent.map(|()| completer)
    }
}

/// `content::RenderProcessHost`: a renderer, in this process (its threads)
/// or in one of its own (a child process and the channel to it). The
/// messages and the checks are the same either way.
pub struct RenderProcessHost {
    to_renderer: RendererSender,
    /// The renderer's compositor thread, for Viz's `BeginFrame`s and the
    /// browser's input.
    to_compositor: CompositorSender,
    file_access: Arc<AtomicBool>,
    devtools_commanded: Arc<AtomicBool>,
    devtools_sessions: Arc<DevToolsSessionCounter>,
    /// The IO thread closed the renderer's channel for what waited for it
    /// past the queue's limit: set by the IO thread before it forwards
    /// `RendererGone`, read once as this hears it. Shared as the other
    /// flags between the two threads are; not on a path a message takes.
    queue_full: Arc<AtomicBool>,
    /// What the browser keeps for the renderer, against its budgets
    /// (shared with its IO thread, the network service and the blobs).
    budget: RendererBudget,
    /// The numbers of the browser's requests of the renderer, from 1: one
    /// count for every thread that asks it (the UI thread, its IO thread,
    /// the port router, the IndexedDB thread), as the renderer's failure of
    /// one names it by its number alone. Shared: those threads each hold
    /// it, and number a request with one atomic step.
    request_ids: Arc<RequestIds>,
    /// A renderer in this process: its main thread, and the thread that
    /// takes its messages.
    renderer_thread: Option<JoinHandle<()>>,
    io_thread: Option<JoinHandle<()>>,
    /// What stops its main thread's script, as machopo ends: a thread
    /// can't be killed.
    terminator: Option<renderer::MainThreadTerminator>,
    /// A renderer in a process of its own: the process, and this end of
    /// its channel.
    child: Option<(ipc::platform::Child, ChannelLink)>,
    /// How the process ended, once it has.
    exit: Option<ChildProcessTerminationInfo>,
    /// Set once the process has died or started shutting down / unloading.
    gone: bool,
    /// A renderer with nothing at the other end: what handles the messages
    /// handed in for it, and the queues the browser's messages wait in.
    detached: Option<(IoThreadHost, renderer::RendererReceiver)>,
    /// Its number, which its blob URLs are registered under.
    renderer_id: u64,
    /// Network context of the `StoragePartition` that launched this host, used
    /// on the UI thread to forget revoked blob URLs even when no tab hosts a
    /// local root on it.
    network: NetworkContext,
    /// IndexedDB service of the `StoragePartition` that launched this host,
    /// used on the UI thread when `unregister_shared_worker` drops a worker.
    indexed_db: crate::indexed_db::IndexedDbHost,
    /// `BroadcastChannel` broker of the `StoragePartition` that launched this
    /// host, used on the UI thread when `unregister_shared_worker` drops a
    /// worker.
    broadcast_channels: crate::broadcast_channel::BroadcastChannelService,
    /// Cross-process `MessagePort` router of the `StoragePartition` that
    /// launched this host, used on the UI thread to process `AckPortEpoch` and
    /// clear `gone_renderers` on `RendererGone`.
    ports: crate::port_router::PortRouting,
    /// What the IO thread forwards (`Forwarding` as `u8`).
    forwarding: Arc<AtomicU8>,
    /// Handle to clear the IO thread's forward callback when this host itself
    /// ends, without disturbing callbacks owned by other live hosts.
    clear_forward: Arc<Mutex<Option<RendererMessageCallback>>>,
    /// The loaders the browser gave the renderer's documents, which the IO
    /// thread checks their requests by (`register_loader`).
    loaders: Arc<Mutex<Loaders>>,
    /// Its frames' names the IO thread keeps behind the change on its way
    /// here, one for each frame ([`Self::newer_name`]).
    names: crate::name_changes::NameChanges,
    /// The renderer's in-flight subresource loads, shared with `IoThreadHost`
    /// so UI-thread `SharedWorker` termination can cancel/detach them without
    /// waiting for an IPC round-trip.
    loads: Loads,
    /// The renderer's live WebSocket connections, shared with `IoThreadHost`
    /// so UI-thread `SharedWorker` termination can abort worker sockets
    /// without waiting for an IPC round-trip.
    websockets: crate::websocket::WebSockets,
    /// What its sinks may do, as Viz was told (`Process` mode).
    granted_sinks: Option<GrantedSinks>,
    /// The site of the documents it holds, from the first one with one
    /// that committed in it (Chromium's `SiteInstance`'s `SiteInfo`, which
    /// its process is locked to): none before. A navigation to another
    /// site commits in another renderer.
    site_info: Option<SiteInfo>,
    /// The script engine locked to this process from its first main-frame
    /// commit (or implicitly `JavaScript` once a DevTools command is sent).
    script_engine: Option<ScriptEngineKind>,
    /// Whether it is responding, as the tabs it has frames of work out.
    responsiveness: Responsiveness,
}

/// A loader refused: its top-level site isn't the renderer's lock's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProcessLockMismatch;

/// Embedded HTTP(S) URL credentials (`user:pass@`) carried by a top-level
/// document's committed navigation URL, used to enforce Fetch §4.5 / Chromium
/// `BlockCredentialedSubresources`: subresource requests whose initial URL
/// includes credentials are rejected as network errors unless they are
/// same-origin with the top-level document and carry identical credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmbeddedCredentials {
    pub(crate) origin: url::Origin,
    pub(crate) username: String,
    pub(crate) password: Option<String>,
}

impl EmbeddedCredentials {
    pub(crate) fn from_url(url: &url::Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        if url.username().is_empty() && url.password().is_none() {
            return None;
        }
        let origin = url.origin();
        origin.is_tuple().then(|| Self {
            origin,
            username: url.username().to_owned(),
            password: url.password().map(str::to_owned),
        })
    }

    pub(crate) fn from_url_str(raw: &str) -> Option<Self> {
        let parsed = url::Url::parse(raw).ok()?;
        Self::from_url(&parsed)
    }

    pub(crate) fn matches(&self, url: &url::Url) -> bool {
        url.origin() == self.origin
            && url.username() == self.username
            && url.password() == self.password.as_deref()
    }
}

/// Whether `raw_url` carries embedded HTTP(S) credentials that Fetch §4.5 /
/// Chromium `BlockCredentialedSubresources` rejects as a subresource network
/// error.
///
/// `Document` and `Iframe` navigations are exempt, and `RequestDestination::Empty`
/// is exempt because `fetch()` rejects credentialed URLs in `Request`'s
/// constructor while `XMLHttpRequest.open(..., user, pass)` explicitly allows
/// credentialed HTTP requests.
fn blocks_embedded_credentials(
    destination: RequestDestination,
    raw_url: &str,
    top_level: Option<&EmbeddedCredentials>,
) -> bool {
    if matches!(
        destination,
        RequestDestination::Document | RequestDestination::Iframe | RequestDestination::Empty
    ) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if parsed.username().is_empty() && parsed.password().is_none() {
        return false;
    }
    !top_level.is_some_and(|creds| creds.matches(&parsed))
}

/// The params of a loader the browser gives a document as it commits
/// (Chromium's `URLLoaderFactoryParams`): the origin its requests'
/// initiator is to be (`request_initiator_origin_lock`), and what its
/// requests' cookies go by (`IsolationInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoaderParams {
    pub(crate) origin: url::Origin,
    /// Partitioning key of the environment (Chromium's `blink::StorageKey`),
    /// authorising cross-context and cross-process tuple-origin blob URL
    /// access and revocation.
    pub(crate) storage_key: site::StorageKey,
    /// Its requests' trusted params, but for their embedder policy, which
    /// `policy_container`'s is (`check_request`).
    pub(crate) trusted: TrustedParams,
    /// Its document's policy container (Chromium's factory's
    /// `ClientSecurityState`, and what the blob URLs it makes hand their
    /// documents): its opener policy a child frame's top-level document's
    /// if of that one's origin, else none, as Chromium sets an embedded
    /// document's.
    pub(crate) policy_container: net::policy_container::PolicyContainer,
    /// The isolated group its document's browsing instance is of (its
    /// top-level origin), none for one that isn't: the renderer's lock is
    /// to be of the same (Chromium's `ProcessLock`'s
    /// `WebExposedIsolationInfo`).
    pub(crate) isolation: Option<url::Origin>,
    /// Authoritative Permissions Policy of the document or worker, used to
    /// delegate User-Agent Client Hints on outgoing requests.
    pub(crate) permissions_policy: Arc<site::PermissionsPolicy>,
    /// Top-level document's committed tuple origin (`None` when opaque), used
    /// to look up top-level `Accept-CH` opt-ins for subresource and worker
    /// requests.
    pub(crate) top_level_origin: Option<url::Origin>,
    /// Embedded HTTP(S) credentials of the top-level document when this
    /// document or worker is same-origin with that top-level document.
    pub(crate) top_level_credentials: Option<EmbeddedCredentials>,
    /// The top-level document its keepalive requests are counted under (a
    /// frame's top-level document as it commits, a dedicated worker's
    /// document's, a shared worker's own: Chromium's `top_frame_id`).
    pub(crate) top_frame: net::TopFrameId,
    /// Authoritative Reporting API v1 source registered in `NetworkContext`
    /// when this document or worker committed with `Reporting-Endpoints`.
    pub(crate) reporting_source: Option<net::ReportingSourceId>,
    /// Stripped document or worker URL (`report.url`) for browser-generated
    /// COEP reports.
    pub(crate) document_url: String,
    /// Target execution context in this renderer for `RendererMsg::DeliverReport`,
    /// paired with its owning `local_root` when targeting a frame (`None` for
    /// workers).
    pub(crate) reporting_target:
        Option<(Option<LocalFrameToken>, protocol::reporting::ReportTarget)>,
}

/// A renderer's loaders, by number, from 1. Kept while the renderer is:
/// a document gone may have requests on their way still (Chromium's
/// factory lives until the renderer lets its pipe go). Also keeps each
/// worker's resolved [`BlobPartition`] (and opaque root owner, if any) so the
/// UI thread can forget its blob URLs even after `DedicatedWorkerGone` removes
/// the worker from `IoThreadHost::workers`: till the UI thread has forgotten
/// them, as a worker's own `blob:` URLs are each a revoke of it.
#[derive(Default)]
pub(crate) struct Loaders {
    params: HashMap<u64, LoaderParams>,
    /// Standalone loaders for browser-owned `SharedWorker`s hosted in this
    /// renderer (populated before `CreateSharedWorker` is sent so early IO
    /// thread fetches never race with startup).
    shared_workers: HashMap<SharedWorkerToken, Worker>,
    worker_partitions: HashMap<WorkerToken, (BlobPartition, Option<WorkerToken>)>,
    /// By the loader of a document that is there, or whose going the UI thread
    /// hasn't heard of. None for a worker: it has no media elements.
    media_urls: HashMap<u64, net::MediaUrls>,
    last: u64,
}

impl Loaders {
    /// Computes the [`BlobPartition`] for `(worker, loader, url)` in renderer
    /// `renderer_id`, matching the IO thread's `check_blob_url` and
    /// `check_blob_revoke`.
    fn blob_partition(
        &self,
        renderer_id: u64,
        worker: Option<WorkerToken>,
        loader: u64,
        url: &str,
    ) -> Option<BlobPartition> {
        let url_is_opaque = url::Url::parse(url).is_ok_and(|parsed| !parsed.origin().is_tuple());
        if let Some(worker) = worker {
            let (partition, opaque_owner) = self.worker_partitions.get(&worker)?;
            return Some(if url_is_opaque {
                BlobPartition::Opaque {
                    renderer: renderer_id,
                    loader,
                    worker: *opaque_owner,
                }
            } else {
                partition.clone()
            });
        }
        let params = self.params.get(&loader)?;
        Some(if !params.origin.is_tuple() || url_is_opaque {
            BlobPartition::Opaque {
                renderer: renderer_id,
                loader,
                worker: None,
            }
        } else {
            BlobPartition::StorageKey(params.storage_key.clone())
        })
    }
}

/// What the IO thread knows of a worker of the renderer's (Chromium's
/// `DedicatedWorkerHost` / `SharedWorkerHost` factory state): its creator's
/// loader number (`0` when standalone), its own [`LoaderParams`] snapshot so
/// nested workers inherit its effective policy container rather than the
/// outermost document's, whether it is of an opaque origin (a `data:` URL's,
/// or one an opaque context made), its root `data:` worker token for opaque
/// blob URL partitioning, and its embedder policy once its main script's
/// response has come (`WorkerScriptCheck`).
#[derive(Debug, Clone)]
struct Worker {
    creator_loader: u64,
    params: LoaderParams,
    /// Creator's origin, kept for opaque (`data:`) module workers whose static
    /// graph imports use HTML's outside settings object origin as initiator
    /// while still executing with `opaque_context` trusted params.
    outside_origin: url::Origin,
    opaque: bool,
    blob_opaque_owner: Option<WorkerToken>,
    /// Set on the network service thread as the main script's response
    /// comes, read here for each of the worker's requests after (it runs
    /// no script before): set once, so read without a lock. Chromium's
    /// `DedicatedWorkerHost` keeps it, on the UI thread.
    embedder_policy: Arc<OnceLock<net::cross_origin_embedder_policy::EmbedderPolicy>>,
    /// Set alongside `embedder_policy` when the main script response arrives.
    referrer_policy: Arc<OnceLock<protocol::network::ReferrerPolicy>>,
    /// Its Content Security Policies, set alongside `embedder_policy`.
    content_security_policies: Arc<OnceLock<Arc<[site::csp::Policy]>>>,
    /// Whether this worker is a secure context, set alongside `embedder_policy`.
    is_web_secure_context: Arc<OnceLock<bool>>,
    /// Whether this worker prohibits mixed security contexts, set alongside `embedder_policy`.
    prohibits_mixed_security_contexts: Arc<OnceLock<bool>>,
    /// Effective `block-all-mixed-content` / `upgrade-insecure-requests` policy,
    /// set alongside `embedder_policy`.
    insecure_requests_policy: Arc<OnceLock<site::mixed_content::InsecureRequestPolicy>>,
    /// Its own Reporting API v1 source parsed from the worker main script's
    /// `Reporting-Endpoints` header (never inherited from its creator).
    reporting_source: Arc<OnceLock<Option<net::ReportingSourceId>>>,
    /// Stripped URL of the worker's main script response (`report.url`).
    script_url: Arc<OnceLock<String>>,
}

impl Worker {
    fn for_child(
        token: WorkerToken,
        creator_loader: u64,
        owner: &LoaderParams,
        opaque: bool,
        fresh_opaque: bool,
        blob_opaque_owner: Option<WorkerToken>,
    ) -> Self {
        // HTML's "set up a worker environment settings object": a `data:` URL
        // worker (or an opaque worker whose creator's loader is a parent's
        // tuple loader) gets a fresh unique opaque origin; a non-`data:`
        // worker (e.g. `blob:`) created by an already-opaque owner inherits
        // that exact opaque origin and `StorageKey`.
        let mut params = if opaque && (fresh_opaque || owner.origin.is_tuple()) {
            let origin = url::Origin::new_opaque();
            let trusted = if owner.origin.is_tuple() {
                opaque_context(&owner.trusted)
            } else {
                owner.trusted.clone()
            };
            LoaderParams {
                storage_key: site::StorageKey::first_party(&origin),
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    Some(&owner.permissions_policy),
                    &[],
                    Vec::new(),
                    origin.clone(),
                )),
                top_level_origin: owner.top_level_origin.clone(),
                top_level_credentials: None,
                top_frame: owner.top_frame,
                reporting_source: None,
                document_url: String::new(),
                reporting_target: Some((None, protocol::reporting::ReportTarget::Worker(token))),
                origin,
                trusted,
                policy_container: owner.policy_container.clone(),
                isolation: owner.isolation.clone(),
            }
        } else {
            owner.clone()
        };
        // Workers never inherit their creator document's `Reporting-Endpoints`
        // and deliver their own observer reports to their own worker scope.
        params.reporting_source = None;
        params.reporting_target = Some((None, protocol::reporting::ReportTarget::Worker(token)));
        Self {
            creator_loader,
            params,
            outside_origin: owner.origin.clone(),
            opaque,
            blob_opaque_owner,
            embedder_policy: Arc::new(OnceLock::new()),
            referrer_policy: Arc::new(OnceLock::new()),
            content_security_policies: Arc::new(OnceLock::new()),
            is_web_secure_context: Arc::new(OnceLock::new()),
            prohibits_mixed_security_contexts: Arc::new(OnceLock::new()),
            insecure_requests_policy: Arc::new(OnceLock::new()),
            reporting_source: Arc::new(OnceLock::new()),
            script_url: Arc::new(OnceLock::new()),
        }
    }

    fn for_shared(
        token: SharedWorkerToken,
        params: LoaderParams,
        outside_origin: url::Origin,
        opaque: bool,
    ) -> Self {
        let embedder_policy = Arc::new(OnceLock::from(
            net::cross_origin_embedder_policy::EmbedderPolicy {
                value: params.policy_container.embedder_policy,
                reporting_endpoint: params
                    .policy_container
                    .embedder_policy_reporting_endpoint
                    .clone(),
                report_only_value: params.policy_container.embedder_policy_report_only,
                report_only_reporting_endpoint: params
                    .policy_container
                    .embedder_policy_report_only_reporting_endpoint
                    .clone(),
            },
        ));
        let referrer_policy = Arc::new(OnceLock::from(params.policy_container.referrer_policy));
        let content_security_policies = Arc::new(OnceLock::from(
            params.policy_container.content_security_policies.clone(),
        ));
        let is_web_secure_context = Arc::new(OnceLock::from(
            params.policy_container.is_web_secure_context,
        ));
        let prohibits_mixed_security_contexts = Arc::new(OnceLock::from(
            params.policy_container.prohibits_mixed_security_contexts,
        ));
        let insecure_requests_policy = Arc::new(OnceLock::from(
            params.policy_container.insecure_requests_policy,
        ));
        let reporting_source = Arc::new(OnceLock::from(params.reporting_source));
        let script_url = Arc::new(OnceLock::from(params.document_url.clone()));
        Self {
            creator_loader: 0,
            params,
            outside_origin,
            opaque,
            blob_opaque_owner: crate::shared_worker::shared_blob_opaque_owner(token, opaque),
            embedder_policy,
            referrer_policy,
            content_security_policies,
            is_web_secure_context,
            prohibits_mixed_security_contexts,
            insecure_requests_policy,
            reporting_source,
            script_url,
        }
    }

    fn reporting_source(&self) -> Option<net::ReportingSourceId> {
        self.reporting_source.get().copied().flatten()
    }

    fn effective_policy_container(&self) -> net::policy_container::PolicyContainer {
        let coep = self.embedder_policy.get();
        net::policy_container::PolicyContainer {
            embedder_policy: coep
                .map(|p| p.value)
                .unwrap_or(self.params.policy_container.embedder_policy),
            embedder_policy_report_only: coep
                .map(|p| p.report_only_value)
                .unwrap_or(self.params.policy_container.embedder_policy_report_only),
            embedder_policy_reporting_endpoint: coep.map_or_else(
                || {
                    self.params
                        .policy_container
                        .embedder_policy_reporting_endpoint
                        .clone()
                },
                |p| p.reporting_endpoint.clone(),
            ),
            embedder_policy_report_only_reporting_endpoint: coep.map_or_else(
                || {
                    self.params
                        .policy_container
                        .embedder_policy_report_only_reporting_endpoint
                        .clone()
                },
                |p| p.report_only_reporting_endpoint.clone(),
            ),
            referrer_policy: self
                .referrer_policy
                .get()
                .copied()
                .unwrap_or(self.params.policy_container.referrer_policy),
            // Its owner's until its script's response says: it runs no
            // script, and so asks for nothing, before.
            content_security_policies: self.content_security_policies.get().map_or_else(
                || {
                    self.params
                        .policy_container
                        .content_security_policies
                        .clone()
                },
                Arc::clone,
            ),
            opener_policy: self.params.policy_container.opener_policy,
            opener_policy_report_only: self.params.policy_container.opener_policy_report_only,
            opener_policy_reporting_endpoint: self
                .params
                .policy_container
                .opener_policy_reporting_endpoint
                .clone(),
            opener_policy_report_only_reporting_endpoint: self
                .params
                .policy_container
                .opener_policy_report_only_reporting_endpoint
                .clone(),
            is_web_secure_context: self
                .is_web_secure_context
                .get()
                .copied()
                .unwrap_or(self.params.policy_container.is_web_secure_context),
            prohibits_mixed_security_contexts: self
                .prohibits_mixed_security_contexts
                .get()
                .copied()
                .unwrap_or(
                    self.params
                        .policy_container
                        .prohibits_mixed_security_contexts,
                ),
            insecure_requests_policy: self
                .insecure_requests_policy
                .get()
                .copied()
                .unwrap_or(self.params.policy_container.insecure_requests_policy),
            upgrade_insecure_navigations_set: Arc::clone(
                &self
                    .params
                    .policy_container
                    .upgrade_insecure_navigations_set,
            ),
        }
    }

    fn effective_params(&self) -> LoaderParams {
        LoaderParams {
            policy_container: self.effective_policy_container(),
            reporting_source: self.reporting_source(),
            document_url: self
                .script_url
                .get()
                .cloned()
                .unwrap_or_else(|| self.params.document_url.clone()),
            ..self.params.clone()
        }
    }

    fn opaque_blob_partition(&self, renderer_id: u64) -> BlobPartition {
        BlobPartition::Opaque {
            renderer: renderer_id,
            loader: self.creator_loader,
            worker: self.blob_opaque_owner,
        }
    }

    fn blob_partition(&self, renderer_id: u64) -> BlobPartition {
        if self.opaque || !self.params.origin.is_tuple() {
            self.opaque_blob_partition(renderer_id)
        } else {
            BlobPartition::StorageKey(self.params.storage_key.clone())
        }
    }
}

/// Strips credentials and fragment from a URL string for Reporting API
/// `url` / `blockedURL` fields, preserving non-hierarchical URLs such as
/// `about:blank`.
pub(crate) fn strip_url_for_reporting_str(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(parsed) => site::reporting::strip_url_for_reporting(&parsed),
        Err(_) => raw.split('#').next().unwrap_or(raw).to_owned(),
    }
}

/// Builds a bounded [`protocol::reporting::WireDeliveredReport`] for a
/// `type: "coep"` report ready to send over IPC to a renderer's
/// `ReportingObserver`s.
pub(crate) fn build_coep_delivered_report(
    context_url: &str,
    fields: &site::reporting::CoepReportFields,
) -> Option<protocol::reporting::WireDeliveredReport> {
    let report_type = protocol::reporting::BoundedReportType::try_new("coep").ok()?;
    let url_str = protocol::bounded::truncate_utf8_bytes(
        context_url,
        protocol::reporting::MAX_REPORT_URL_BYTES,
    );
    let url = protocol::reporting::BoundedReportUrl::try_new(url_str).ok()?;
    let body = protocol::reporting::WireReportBody::Coep(Box::new(
        protocol::reporting::WireCoepReportBody::from_fields(fields),
    ));
    Some(protocol::reporting::WireDeliveredReport {
        report_type,
        url,
        body,
    })
}

fn send_coep_report_to_renderer(
    to_renderer: &RendererSender,
    target: (Option<LocalFrameToken>, protocol::reporting::ReportTarget),
    context_url: &str,
    fields: &site::reporting::CoepReportFields,
) {
    let Some(report) = build_coep_delivered_report(context_url, fields) else {
        return;
    };
    let (local_root, report_target) = target;
    log_unsent(
        to_renderer.send(
            local_root,
            RendererMsg::DeliverReport {
                request_id: None,
                target: report_target,
                report,
            },
        ),
        "COEP report",
    );
}

/// Reporting targets of a dedicated worker's creator (frame or parent worker)
/// used to deliver `worker initialization` COEP mismatch reports.
struct WorkerOwnerReporting {
    network: NetworkContext,
    reporting_source: Option<net::ReportingSourceId>,
    context_url: String,
    to_renderer: RendererSender,
    target: Option<(Option<LocalFrameToken>, protocol::reporting::ReportTarget)>,
}

/// Reporting API source registration context attached to a dedicated worker
/// main-script check.
struct WorkerReportingRegistration {
    network: NetworkContext,
    storage_key: site::StorageKey,
    origin: url::Origin,
    trusted: TrustedParams,
    opaque: bool,
    reporting_source: Arc<OnceLock<Option<net::ReportingSourceId>>>,
}

/// What a dedicated worker's main script is checked by as its response
/// comes: its owner's policy container (the loader's it was made with),
/// the policy container of what made its `blob:` URL (none for another),
/// and where the worker's embedder policy goes.
struct WorkerScriptCheck {
    owner: net::policy_container::PolicyContainer,
    blob_maker: Option<net::policy_container::PolicyContainer>,
    embedder_policy: Arc<OnceLock<net::cross_origin_embedder_policy::EmbedderPolicy>>,
    referrer_policy: Arc<OnceLock<protocol::network::ReferrerPolicy>>,
    content_security_policies: Arc<OnceLock<Arc<[site::csp::Policy]>>>,
    is_web_secure_context: Arc<OnceLock<bool>>,
    prohibits_mixed_security_contexts: Arc<OnceLock<bool>>,
    insecure_requests_policy: Arc<OnceLock<site::mixed_content::InsecureRequestPolicy>>,
    script_url: Arc<OnceLock<String>>,
    reporting: Option<WorkerReportingRegistration>,
    owner_reporting: Option<WorkerOwnerReporting>,
}

/// Resolves a worker global scope's Content Security Policies from its main
/// script response URL/headers, its creator's policy container, and (for
/// `blob:` scripts) the blob creator's policy container (HTML's "initialize
/// a worker global scope's policy container"): a `blob:` script's are what
/// made the URL's, a local scheme's its owner's, another's its response's.
/// More than a worker carries is an error: its script doesn't load.
pub(crate) fn resolve_worker_content_security_policies(
    response_url: &str,
    headers: &[(String, String)],
    owner: &net::policy_container::PolicyContainer,
    blob_maker: Option<&net::policy_container::PolicyContainer>,
) -> Result<Arc<[site::csp::Policy]>, site::csp::OverLimit> {
    let url = url::Url::parse(response_url);
    let scheme = url.as_ref().map(url::Url::scheme);
    if scheme == Ok("blob") {
        Ok(blob_maker
            .unwrap_or(owner)
            .content_security_policies
            .clone())
    } else if matches!(scheme, Ok("about" | "data")) {
        Ok(owner.content_security_policies.clone())
    } else {
        let self_source = url.as_ref().map_or_else(
            |_| site::csp::SelfSource::new("", "", None),
            site::csp::SelfSource::of_url,
        );
        let fitted = site::csp::fit(
            site::csp::of_headers(&self_source, headers),
            site::csp::MAX_POLICIES,
        )?;
        Ok(fitted
            .policies
            .into_iter()
            .map(site::csp::Policy::without_errors)
            .collect())
    }
}

/// Resolves a worker global scope's effective `ReferrerPolicy` from its main
/// script response URL/headers, its creator's policy container, and (for
/// `blob:` scripts) the blob creator's policy container (HTML's "create a
/// policy container from a fetch response" / "run a worker"). Unlike COEP,
/// `Referrer-Policy` applies regardless of secure-context status.
pub(crate) fn resolve_worker_referrer_policy(
    response_url: &str,
    headers: &[(String, String)],
    owner: &net::policy_container::PolicyContainer,
    blob_maker: Option<&net::policy_container::PolicyContainer>,
) -> protocol::network::ReferrerPolicy {
    let scheme = url::Url::parse(response_url).map(|url| url.scheme().to_owned());
    if scheme.as_deref() == Ok("blob") {
        blob_maker.unwrap_or(owner).referrer_policy
    } else if matches!(scheme.as_deref(), Ok("about" | "data")) {
        owner.referrer_policy
    } else {
        net::referrer::parse_header(headers).unwrap_or_default()
    }
}

/// Resolves a worker global scope's full enforced and report-only
/// [`net::cross_origin_embedder_policy::EmbedderPolicy`] (including `report-to`
/// endpoints) from its main script response URL/headers, its creator's policy
/// container, and (for `blob:` scripts) the blob creator's policy container
/// (HTML's "create a policy container from a fetch response" / "run a worker").
pub(crate) fn resolve_worker_embedder_policy_full(
    response_url: &str,
    headers: &[(String, String)],
    owner: &net::policy_container::PolicyContainer,
    blob_maker: Option<&net::policy_container::PolicyContainer>,
) -> net::cross_origin_embedder_policy::EmbedderPolicy {
    let from_container = |pc: &net::policy_container::PolicyContainer| {
        net::cross_origin_embedder_policy::EmbedderPolicy {
            value: pc.embedder_policy,
            reporting_endpoint: pc.embedder_policy_reporting_endpoint.clone(),
            report_only_value: pc.embedder_policy_report_only,
            report_only_reporting_endpoint: pc
                .embedder_policy_report_only_reporting_endpoint
                .clone(),
        }
    };
    let scheme = url::Url::parse(response_url).map(|url| url.scheme().to_owned());
    if scheme.as_deref() == Ok("blob") {
        from_container(blob_maker.unwrap_or(owner))
    } else if matches!(scheme.as_deref(), Ok("about" | "data")) {
        from_container(owner)
    } else if owner.is_web_secure_context {
        net::cross_origin_embedder_policy::parse_full(headers)
    } else {
        net::cross_origin_embedder_policy::EmbedderPolicy::default()
    }
}

impl WorkerScriptCheck {
    fn emit_owner_report(
        &self,
        blocked_url: &str,
        disposition: site::reporting::ReportDisposition,
    ) {
        let Some(owner_reporting) = &self.owner_reporting else {
            return;
        };
        let fields = site::reporting::CoepReportFields {
            report_type: site::reporting::CoepReportType::WorkerInitialization,
            blocked_url: site::reporting::sanitize_coep_blocked_url_str(blocked_url),
            destination: None,
            disposition,
        };
        let endpoint = match disposition {
            site::reporting::ReportDisposition::Enforce => {
                self.owner.embedder_policy_reporting_endpoint.as_ref()
            }
            site::reporting::ReportDisposition::Reporting => self
                .owner
                .embedder_policy_report_only_reporting_endpoint
                .as_ref(),
        };
        if let (Some(source_id), Some(endpoint)) = (owner_reporting.reporting_source, endpoint) {
            owner_reporting.network.queue_report(
                source_id,
                net::QueuedReport {
                    endpoint: endpoint.clone(),
                    report_type: "coep".to_owned(),
                    url: owner_reporting.context_url.clone(),
                    body_json: fields.to_reporting_api_json(),
                },
            );
        }
        if let Some(target) = owner_reporting.target {
            send_coep_report_to_renderer(
                &owner_reporting.to_renderer,
                target,
                &owner_reporting.context_url,
                &fields,
            );
        }
    }

    /// The main script's response, `head`, refused if the worker has no
    /// embedder policy compatible with cross-origin isolation where its
    /// owner has (HTML's "check a global object's embedder policy";
    /// Chromium's `DedicatedWorkerHost::CheckCOEP`, which fails the
    /// script's load as its head comes): else the worker's policy kept.
    fn check_head(&self, head: &ResponseHead) -> Result<(), NetError> {
        let policy = resolve_worker_embedder_policy_full(
            &head.url,
            &head.headers,
            &self.owner,
            self.blob_maker.as_ref(),
        );
        if self
            .owner
            .embedder_policy_report_only
            .compatible_with_cross_origin_isolation()
            && !policy.value.compatible_with_cross_origin_isolation()
        {
            self.emit_owner_report(&head.url, site::reporting::ReportDisposition::Reporting);
        }
        if self
            .owner
            .embedder_policy
            .compatible_with_cross_origin_isolation()
            && !policy.value.compatible_with_cross_origin_isolation()
        {
            self.emit_owner_report(&head.url, site::reporting::ReportDisposition::Enforce);
            return Err(NetError::blocked_by_response(
                protocol::network::BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader,
                format!(
                    "{}: a worker without the Cross-Origin-Embedder-Policy its owner's requires",
                    head.url
                ),
            ));
        }
        let referrer_policy = resolve_worker_referrer_policy(
            &head.url,
            &head.headers,
            &self.owner,
            self.blob_maker.as_ref(),
        );
        let policies = resolve_worker_content_security_policies(
            &head.url,
            &head.headers,
            &self.owner,
            self.blob_maker.as_ref(),
        )
        .map_err(|over| {
            NetError::new(
                NetErrorCode::BlockedByResponse,
                format!(
                    "{}: its Content Security Policy is more than a worker carries ({over:?})",
                    head.url
                ),
            )
        })?;
        let is_blob = is_blob_url(&head.url);
        let parsed_url = url::Url::parse(&head.url).ok();
        let is_local = is_blob
            || matches!(
                parsed_url.as_ref().map(url::Url::scheme),
                Some("about" | "data")
            );
        let blob_secure = !is_blob
            || self
                .blob_maker
                .as_ref()
                .is_none_or(|maker| maker.is_web_secure_context);
        let url_secure = is_blob
            || parsed_url
                .as_ref()
                .is_some_and(site::is_potentially_trustworthy_url);
        let worker_is_secure = self.owner.is_web_secure_context && blob_secure && url_secure;
        let blob_prohibits = is_blob
            && self
                .blob_maker
                .as_ref()
                .is_some_and(|maker| maker.prohibits_mixed_security_contexts);
        let url_prohibits = !is_local
            && parsed_url
                .as_ref()
                .is_some_and(site::mixed_content::prohibits_mixed_security_contexts_for_url);
        let worker_prohibits_mixed =
            self.owner.prohibits_mixed_security_contexts || blob_prohibits || url_prohibits;
        let blob_insecure_policy = if is_blob {
            self.blob_maker.as_ref().map_or(
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                |maker| maker.insecure_requests_policy,
            )
        } else {
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
        };
        let worker_insecure_policy = self.owner.insecure_requests_policy
            | blob_insecure_policy
            | site::csp::insecure_requests_policy_of(&policies);
        self.embedder_policy.get_or_init(|| policy);
        self.referrer_policy.get_or_init(|| referrer_policy);
        self.content_security_policies.get_or_init(|| policies);
        self.is_web_secure_context.get_or_init(|| worker_is_secure);
        self.prohibits_mixed_security_contexts
            .get_or_init(|| worker_prohibits_mixed);
        self.insecure_requests_policy
            .get_or_init(|| worker_insecure_policy);
        self.script_url
            .get_or_init(|| strip_url_for_reporting_str(&head.url));
        if let Some(reg) = &self.reporting {
            let source = if !reg.opaque
                && !is_blob_url(&head.url)
                && let Ok(parsed_url) = url::Url::parse(&head.url)
            {
                let values = head.headers.iter().filter_map(|(name, value)| {
                    name.eq_ignore_ascii_case("reporting-endpoints")
                        .then_some(value.as_str())
                });
                let endpoints = site::reporting::parse_reporting_endpoints(&parsed_url, values);
                if endpoints.is_empty() {
                    None
                } else {
                    let source_id = reg.network.allocate_reporting_source();
                    reg.network
                        .register_reporting_source(net::ReportingSourceRegistration {
                            source_id,
                            storage_key: reg.storage_key.clone(),
                            origin: reg.origin.clone(),
                            url: parsed_url,
                            trusted: reg.trusted.clone(),
                            endpoints,
                        });
                    Some(source_id)
                }
            } else {
                None
            };
            reg.reporting_source.get_or_init(|| source);
        }
        Ok(())
    }
}

/// `trusted`, a loader's, for a request of an opaque context through it
/// (a `data:` URL's worker; an initiator of `null` through a loader of a
/// tuple origin): no site for cookies, so no cookies, as a cross-site
/// context's (Chromium's `UpdateIsolationInfoAndStorageAccessForOpaqueOrigin`
/// for an opaque worker); its frame site opaque; the top-level site kept,
/// which its HTTP cache entries stay under.
pub(crate) fn opaque_context(trusted: &TrustedParams) -> TrustedParams {
    TrustedParams {
        site_for_cookies: None,
        frame_site: None,
        initiator: Some("null".to_owned()),
        has_storage_access: false,
        ..trusted.clone()
    }
}

pub(crate) fn origin_lock(origin: &url::Origin) -> String {
    match origin {
        origin @ url::Origin::Tuple(..) => origin.ascii_serialization(),
        url::Origin::Opaque(_) => "null".to_owned(),
    }
}

fn lookup_worker<'a>(
    loaders: &'a Loaders,
    workers: &'a HashMap<WorkerToken, Worker>,
    worker: WorkerToken,
) -> Option<&'a Worker> {
    match worker {
        WorkerToken::Dedicated(_) => workers.get(&worker),
        WorkerToken::Shared(token) => loaders.shared_workers.get(&token),
    }
}

/// Validated request metadata: trusted network parameters (including the
/// browser-verified referrer) and the requester's blob URL authorisation
/// partition.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedRequest {
    trusted: TrustedParams,
    blob_partition: BlobPartition,
    /// Browser-authoritative Client Hints delegation context for `net`.
    client_hints: net::ClientHintContext,
    /// What `net` counts a keepalive request under: its loader's.
    top_frame: net::TopFrameId,
    /// Top-level document's embedded credentials when eligible for subresource
    /// matching (`None` for opaque/cross-origin contexts).
    top_level_credentials: Option<EmbeddedCredentials>,
    /// The policies of the document (its loader's) or the worker that
    /// made it, which the redirects the browser follows itself are asked
    /// of.
    content_security_policies: Arc<[Policy]>,
    /// COEP reporting metadata when the requesting document or worker carries
    /// enforced or report-only COEP (`None` on non-COEP contexts).
    coep_reporting: Option<CheckedCoepReporting>,
    /// Whether the requesting document or worker prohibits mixed security contexts.
    prohibits_mixed_security_contexts: bool,
    /// Authoritative `block-all-mixed-content` / `upgrade-insecure-requests` policy.
    insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
}

/// Snapshot of a requesting document or worker's COEP reporting metadata
/// extracted by [`check_request`] for [`net::LoadOptions::coep_reporting`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedCoepReporting {
    report_only_value: protocol::network::CrossOriginEmbedderPolicy,
    reporting_source: Option<net::ReportingSourceId>,
    enforce_endpoint: Option<String>,
    report_only_endpoint: Option<String>,
    context_url: String,
    target: Option<(Option<LocalFrameToken>, protocol::reporting::ReportTarget)>,
}

impl CheckedCoepReporting {
    fn from_loader(params: &LoaderParams) -> Option<Self> {
        let pc = &params.policy_container;
        if pc.embedder_policy == protocol::network::CrossOriginEmbedderPolicy::UnsafeNone
            && pc.embedder_policy_report_only
                == protocol::network::CrossOriginEmbedderPolicy::UnsafeNone
        {
            return None;
        }
        Some(Self {
            report_only_value: pc.embedder_policy_report_only,
            reporting_source: params.reporting_source,
            enforce_endpoint: pc.embedder_policy_reporting_endpoint.clone(),
            report_only_endpoint: pc.embedder_policy_report_only_reporting_endpoint.clone(),
            context_url: params.document_url.clone(),
            target: params.reporting_target,
        })
    }

    fn into_net_context(self, to_renderer: &RendererSender) -> net::CoepReportingContext {
        let context_url = self.context_url;
        let on_report = self.target.map(|target| {
            let to_renderer = to_renderer.clone();
            let context_url = context_url.clone();
            Arc::new(move |fields: site::reporting::CoepReportFields| {
                send_coep_report_to_renderer(&to_renderer, target, &context_url, &fields);
            }) as Arc<dyn Fn(site::reporting::CoepReportFields) + Send + Sync>
        });
        net::CoepReportingContext {
            report_only_value: self.report_only_value,
            reporting_source: self.reporting_source,
            enforce_endpoint: self.enforce_endpoint,
            report_only_endpoint: self.report_only_endpoint,
            context_url,
            on_report,
        }
    }
}

/// Validated metadata for creating a dedicated worker from either a document
/// (`parent_worker == None`) or an existing worker (`parent_worker == Some`).
struct CheckedWorkerCreate {
    trusted: TrustedParams,
    client_hints: net::ClientHintContext,
    owner_params: LoaderParams,
    owner_opaque: bool,
    parent_blob_opaque_owner: Option<WorkerToken>,
    creator_blob_partition: BlobPartition,
}

/// Validates and sanitizes a renderer-supplied referrer for `request` via
/// [`crate::renderer_claim::verify_referrer`].
fn sanitize_referrer(
    request: &ResourceRequest,
    opaque: bool,
    lock: &str,
) -> Result<Option<protocol::network::BoundedReferrerUrl>, BadMessageReason> {
    crate::renderer_claim::verify_referrer(
        request.referrer.as_ref(),
        request.destination,
        &request.headers,
        opaque,
        lock,
    )
}

/// A request's trusted params and [`BlobPartition`], its loader's or worker's,
/// if the renderer may send it through `loader` (worker `worker`'s, if a
/// worker's): of a loader it was given, the worker's own `LoaderParams` for a
/// worker's, its initiator the lock origin (or outside creator origin for an
/// opaque module worker's static imports) or `"null"`, with no trusted params
/// of its own. An opaque one through a loader of a tuple origin (Chromium's
/// `VerifyRequestInitiatorLock`: "Opaque |initiator| is always allowed"), and
/// an opaque worker's, go as an opaque context's (`opaque_context`): a page's
/// loader can't lend an opaque initiator its cookies. `Ok(None)`: a worker the
/// renderer has no more (gone as the request came), refused without blame.
fn check_request(
    renderer_id: u64,
    loaders: &Loaders,
    workers: &HashMap<WorkerToken, Worker>,
    worker: Option<WorkerToken>,
    loader: u64,
    request: &ResourceRequest,
) -> Result<Option<CheckedRequest>, BadMessageReason> {
    if request.trusted.is_some() {
        return Err(BadMessageReason::TrustedParamsFromRenderer);
    }
    // The browser loads every frame's document, as a navigation: a renderer
    // asking for a document destination or `RequestMode::Navigate` is bad
    // (the network service's "frame destination requires kNavigate mode" and
    // untrusted factory's rejection of `kNavigate`).
    if matches!(
        request.destination,
        RequestDestination::Document | RequestDestination::Iframe
    ) || request.mode == protocol::network::RequestMode::Navigate
    {
        return Err(BadMessageReason::DocumentRequest);
    }
    if !request.is_valid_event_source_request() {
        return Err(BadMessageReason::InvalidEventSourceRequest);
    }
    if let Some(worker) = worker {
        let Some(known) = lookup_worker(loaders, workers, worker) else {
            return if loader != 0 && !loaders.params.contains_key(&loader) {
                Err(BadMessageReason::UnknownLoader)
            } else {
                Ok(None)
            };
        };
        if known.creator_loader != loader {
            return Err(BadMessageReason::WorkerLoaderMismatch);
        }
        let params = known.effective_params();
        let lock = origin_lock(&params.origin);
        let outside_lock = known.opaque.then(|| origin_lock(&known.outside_origin));
        let mut opaque = known.opaque;
        match request.initiator.as_deref() {
            None => return Err(BadMessageReason::NoInitiator),
            Some("null") => opaque = true,
            Some(initiator) if initiator == lock || outside_lock.as_deref() == Some(initiator) => {}
            Some(_) => return Err(BadMessageReason::InitiatorMismatch),
        }
        let referrer = sanitize_referrer(request, opaque, &lock)?;
        let client_hints = client_hints_for_loader(&params, opaque);
        let coep_reporting = CheckedCoepReporting::from_loader(&params);
        let mut trusted = if opaque && params.origin.is_tuple() {
            opaque_context(&params.trusted)
        } else {
            params.trusted
        };
        trusted.embedder_policy = params.policy_container.embedder_policy;
        trusted.referrer = referrer;
        trusted.referrer_policy = params.policy_container.referrer_policy;
        let blob_partition = if opaque || !params.origin.is_tuple() {
            known.opaque_blob_partition(renderer_id)
        } else {
            BlobPartition::StorageKey(params.storage_key)
        };
        return Ok(Some(CheckedRequest {
            trusted,
            blob_partition,
            client_hints,
            top_frame: params.top_frame,
            top_level_credentials: (!opaque).then_some(params.top_level_credentials).flatten(),
            content_security_policies: params.policy_container.content_security_policies,
            coep_reporting,
            prohibits_mixed_security_contexts: params
                .policy_container
                .prohibits_mixed_security_contexts,
            insecure_requests_policy: params.policy_container.insecure_requests_policy,
        }));
    }
    let params = loaders
        .params
        .get(&loader)
        .ok_or(BadMessageReason::UnknownLoader)?;
    let mut opaque = !params.origin.is_tuple();
    let lock = origin_lock(&params.origin);
    match request.initiator.as_deref() {
        None => return Err(BadMessageReason::NoInitiator),
        Some("null") => opaque = true,
        Some(initiator) if initiator == lock => {}
        Some(_) => return Err(BadMessageReason::InitiatorMismatch),
    }
    let referrer = sanitize_referrer(request, opaque, &lock)?;
    let mut trusted = if opaque && params.origin.is_tuple() {
        opaque_context(&params.trusted)
    } else {
        params.trusted.clone()
    };
    trusted.embedder_policy = params.policy_container.embedder_policy;
    trusted.referrer_policy = params.policy_container.referrer_policy;
    trusted.referrer = referrer;
    let blob_partition = if opaque {
        BlobPartition::Opaque {
            renderer: renderer_id,
            loader,
            worker: None,
        }
    } else {
        BlobPartition::StorageKey(params.storage_key.clone())
    };
    let client_hints = client_hints_for_loader(params, opaque);
    let coep_reporting = CheckedCoepReporting::from_loader(params);
    Ok(Some(CheckedRequest {
        trusted,
        blob_partition,
        client_hints,
        top_frame: params.top_frame,
        top_level_credentials: (!opaque)
            .then(|| params.top_level_credentials.clone())
            .flatten(),
        content_security_policies: Arc::clone(&params.policy_container.content_security_policies),
        coep_reporting,
        prohibits_mixed_security_contexts: params
            .policy_container
            .prohibits_mixed_security_contexts,
        insecure_requests_policy: params.policy_container.insecure_requests_policy,
    }))
}

/// Builds the browser-internal [`net::ClientHintContext`] for a subresource or
/// worker request using `params`. An opaque initiator borrowing a tuple-origin
/// loader receives a child opaque policy so `self`-only hints do not leak.
fn client_hints_for_loader(params: &LoaderParams, opaque: bool) -> net::ClientHintContext {
    let policy = if opaque && params.origin.is_tuple() {
        Arc::new(site::PermissionsPolicy::create_from_parent(
            Some(&params.permissions_policy),
            &[],
            Vec::new(),
            url::Origin::new_opaque(),
        ))
    } else {
        params.permissions_policy.clone()
    };
    net::ClientHintContext {
        top_level_origin: params.top_level_origin.clone(),
        policy: net::ClientHintPolicy::Document(policy),
    }
}

/// Validates `DedicatedWorkerCreated` against either its `parent_worker`'s
/// effective `LoaderParams` (for nested workers, inheriting the parent
/// worker's COEP, opacity, and opaque blob owner) or its document `loader`.
fn check_worker_create(
    renderer_id: u64,
    loaders: &Loaders,
    workers: &HashMap<WorkerToken, Worker>,
    parent_worker: Option<WorkerToken>,
    loader: u64,
    request: &ResourceRequest,
) -> Result<Option<CheckedWorkerCreate>, BadMessageReason> {
    let Some(checked) = check_request(
        renderer_id,
        loaders,
        workers,
        parent_worker,
        loader,
        request,
    )?
    else {
        return Ok(None);
    };
    if let Some(parent) = parent_worker {
        let Some(known) = lookup_worker(loaders, workers, parent) else {
            return Ok(None);
        };
        return Ok(Some(CheckedWorkerCreate {
            trusted: checked.trusted,
            client_hints: checked.client_hints,
            owner_params: known.effective_params(),
            owner_opaque: known.opaque,
            parent_blob_opaque_owner: known.blob_opaque_owner,
            creator_blob_partition: checked.blob_partition,
        }));
    }
    let params = loaders
        .params
        .get(&loader)
        .ok_or(BadMessageReason::UnknownLoader)?;
    Ok(Some(CheckedWorkerCreate {
        trusted: checked.trusted,
        client_hints: checked.client_hints,
        owner_params: params.clone(),
        owner_opaque: !params.origin.is_tuple(),
        parent_blob_opaque_owner: None,
        creator_blob_partition: checked.blob_partition,
    }))
}

/// Where script's cookies of `url` (a document's cookie URL) are, through
/// `loader` (`RestrictedCookieManager::ValidateAccessToCookiesAt`, with the
/// loader as the frame's bound origin and context): the URL and the
/// loader's trusted params, if the renderer was given the loader, its
/// origin isn't opaque, and `url` is of it.
fn check_cookie_access(
    loaders: &Loaders,
    loader: u64,
    url: &str,
) -> Result<(url::Url, TrustedParams), BadMessageReason> {
    let params = loaders
        .params
        .get(&loader)
        .ok_or(BadMessageReason::UnknownLoader)?;
    if !params.origin.is_tuple() {
        return Err(BadMessageReason::CookiesOfOpaqueOrigin);
    }
    let url = url::Url::parse(url).map_err(|_| BadMessageReason::CookieUrlMismatch)?;
    if url.origin() != params.origin {
        return Err(BadMessageReason::CookieUrlMismatch);
    }
    Ok((url, params.trusted.clone()))
}

/// Whether the renderer may register blob URL `url` through `loader`
/// (worker `worker`'s, if a worker's): of a loader it was given, the
/// worker's own `LoaderParams` for a worker's, a `blob:` URL of the context's
/// origin or of an opaque one (`BlobURLStoreImpl::BlobUrlIsValid`, the store
/// bound to its frame's or worker's origin). An opaque worker (`data:`) may
/// register only opaque `blob:null/...` URLs. `Ok(None)`: a worker the
/// renderer has no more, which registers nothing, without blame.
fn check_blob_url(
    renderer_id: u64,
    loaders: &Loaders,
    workers: &HashMap<WorkerToken, Worker>,
    worker: Option<WorkerToken>,
    loader: u64,
    url: &str,
) -> Result<Option<(net::policy_container::PolicyContainer, BlobPartition)>, BadMessageReason> {
    let (params, opaque_owner) = if let Some(worker) = worker {
        let Some(known) = lookup_worker(loaders, workers, worker) else {
            return if loader != 0 && !loaders.params.contains_key(&loader) {
                Err(BadMessageReason::UnknownLoader)
            } else {
                Ok(None)
            };
        };
        if known.creator_loader != loader {
            return Err(BadMessageReason::WorkerLoaderMismatch);
        }
        (known.effective_params(), known.blob_opaque_owner)
    } else {
        let params = loaders
            .params
            .get(&loader)
            .ok_or(BadMessageReason::UnknownLoader)?;
        (params.clone(), None)
    };
    let parsed = url::Url::parse(url).map_err(|_| BadMessageReason::BlobUrlOriginMismatch)?;
    if parsed.scheme() != "blob" {
        return Err(BadMessageReason::BlobUrlOriginMismatch);
    }
    let partition = match parsed.origin() {
        url::Origin::Opaque(_) => BlobPartition::Opaque {
            renderer: renderer_id,
            loader,
            worker: opaque_owner,
        },
        origin if origin == params.origin => BlobPartition::StorageKey(params.storage_key),
        url::Origin::Tuple(..) => return Err(BadMessageReason::BlobUrlOriginMismatch),
    };
    Ok(Some((params.policy_container, partition)))
}

/// Validates a `RevokeBlobUrl` message and returns the caller's
/// [`BlobPartition`]. Unknown workers are ignored without blame (`Ok(None)`),
/// loader mismatches and unknown document loaders are bad messages, and
/// non-`blob:` or unparseable URLs are no-ops (`Ok(None)`).
fn check_blob_revoke(
    renderer_id: u64,
    loaders: &Loaders,
    workers: &HashMap<WorkerToken, Worker>,
    worker: Option<WorkerToken>,
    loader: u64,
    url: &str,
) -> Result<Option<BlobPartition>, BadMessageReason> {
    let (params, opaque_owner) = if let Some(worker) = worker {
        let Some(known) = lookup_worker(loaders, workers, worker) else {
            return if loader != 0 && !loaders.params.contains_key(&loader) {
                Err(BadMessageReason::UnknownLoader)
            } else {
                Ok(None)
            };
        };
        if known.creator_loader != loader {
            return Err(BadMessageReason::WorkerLoaderMismatch);
        }
        (known.effective_params(), known.blob_opaque_owner)
    } else {
        let params = loaders
            .params
            .get(&loader)
            .ok_or(BadMessageReason::UnknownLoader)?;
        (params.clone(), None)
    };
    let Ok(parsed) = url::Url::parse(url) else {
        return Ok(None);
    };
    if parsed.scheme() != "blob" {
        return Ok(None);
    }
    let partition = if !params.origin.is_tuple() || !parsed.origin().is_tuple() {
        BlobPartition::Opaque {
            renderer: renderer_id,
            loader,
            worker: opaque_owner,
        }
    } else {
        BlobPartition::StorageKey(params.storage_key)
    };
    Ok(Some(partition))
}

/// Called on a renderer's IO thread with each message it sends the UI
/// thread, by the renderer's id; or with what makes one bad (`Err`).
pub type RendererMessageCallback =
    Box<dyn Fn(RendererId, Result<Routed<RendererHostMsg>, BadMessageReason>) + Send>;

/// Which renderer a message came from (Chromium's `ChildProcessHost` id):
/// a tab heeds its own renderer's alone (`WebContents::is_current_renderer`),
/// so what one it replaced or ended still sends counts for nothing, as a
/// gone process's messages reach no one in Chromium.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RendererId(pub(crate) u64);

impl RendererId {
    /// Its number, as automation names the renderer.
    pub fn number(self) -> u64 {
        self.0
    }

    /// What Viz knows its process by: the same number.
    pub fn child_process_id(self) -> protocol::viz::ChildProcessId {
        protocol::viz::ChildProcessId(self.0)
    }
}

/// The next renderer's number (Chromium's `ChildProcessHost` id), which
/// its blob URLs are registered under: unique among this browser's.
static RENDERER_IDS: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

impl RenderProcessHost {
    /// Launches the renderer as `launcher` says, with `flags`.
    /// `on_message` runs on the IO thread for every message
    /// the renderer sends, with the renderer's id, except subresource
    /// requests, which the IO thread passes to `network` itself; or for
    /// one the IO thread found bad (`Err`), which the UI thread ends the
    /// renderer for.
    pub fn launch(
        flags: RendererFlags,
        launcher: &RendererLauncher,
        viz: impl Into<VizSender>,
        partition: StoragePartition,
        on_message: RendererMessageCallback,
    ) -> std::io::Result<Self> {
        Self::launch_inner(flags, launcher, viz.into(), partition, on_message, false)
    }

    /// Launches a worker-only renderer (no `LocalRoot`, no GPU shared memory;
    /// lazily serves system fonts through `FontDataService` for worker
    /// `OffscreenCanvas` text without local font scanning inside the sandbox).
    pub fn launch_worker_only(
        flags: RendererFlags,
        launcher: &RendererLauncher,
        viz: impl Into<VizSender>,
        partition: StoragePartition,
        on_message: RendererMessageCallback,
    ) -> std::io::Result<Self> {
        Self::launch_inner(flags, launcher, viz.into(), partition, on_message, true)
    }

    fn launch_inner(
        flags: RendererFlags,
        launcher: &RendererLauncher,
        viz: VizSender,
        partition: StoragePartition,
        on_message: RendererMessageCallback,
        worker_only: bool,
    ) -> std::io::Result<Self> {
        let network = partition.network().clone();
        let host_network = network.clone();
        let dom_storage = partition.dom_storage().clone();
        let blobs = partition.blobs().clone();
        let live_renderers = partition.live_renderers().clone();
        let test_blobs = partition.test_blobs().clone();
        let resolved_post_bodies = partition.resolved_post_bodies().clone();
        let resolved_blobs = partition.resolved_blobs().clone();
        let web_tests = flags.web_tests;
        let indexed_db = partition.indexed_db().clone();
        let host_indexed_db = indexed_db.clone();
        let broadcast_channels = partition.broadcast_channels().clone();
        let host_broadcast_channels = broadcast_channels.clone();
        let relays = partition.relays().clone();
        let audio = partition.audio().clone();
        let file_access = Arc::new(AtomicBool::new(false));
        let devtools_commanded = Arc::new(AtomicBool::new(false));
        let devtools_sessions = Arc::new(DevToolsSessionCounter::default());
        let queue_full = Arc::new(AtomicBool::new(false));
        let budget = RendererBudget::new();
        let request_ids = Arc::new(RequestIds::default());
        let forwarding = Arc::new(AtomicU8::new(Forwarding::All as u8));
        let forward_cb: Arc<Mutex<Option<RendererMessageCallback>>> =
            Arc::new(Mutex::new(Some(on_message)));
        let clear_forward = forward_cb.clone();
        let renderer_id = RENDERER_IDS.get_next();
        let loaders = Arc::new(Mutex::new(Loaders::default()));
        let loads: Loads = Loads::default();
        let names = crate::name_changes::NameChanges::default();
        let websockets = crate::websocket::WebSockets::default();
        // The system's fonts, which the renderer's text (including lazy worker
        // `OffscreenCanvas` text) asks the browser for via the singleton
        // `FontDataService`, never scanning font files inside the sandbox.
        let fonts = (SERVES_SYSTEM_FONTS && !flags.test_fonts)
            .then(FontDataService::get)
            .flatten();
        // `BrowserThread::IO`: where a renderer's messages land before
        // being posted to the UI thread. Subresource requests stop here,
        // as a renderer's `URLLoaderFactory` talks to the network service
        // without going through the UI thread. The renderer is gone once
        // its channel is over (Chromium's `OnChannelError`), whether it
        // exited or crashed: nothing it sent can come after that.
        let ports = partition.ports().clone();
        let host_ports = ports.clone();
        let host = |to_renderer: RendererSender| {
            let forwarding = forwarding.clone();
            let forward_cb = forward_cb.clone();
            ports.renderer_started(
                RendererId(renderer_id),
                to_renderer.clone(),
                request_ids.clone(),
            );
            broadcast_channels.renderer_started(renderer_id, to_renderer.clone());
            live_renderers.register(renderer_id, to_renderer.clone());
            IoThreadHost {
                ports: ports.clone(),
                broadcast_channels: broadcast_channels.clone(),
                renderer_id,
                network,
                relays: relays.clone(),
                blobs,
                live_renderers,
                test_blobs,
                resolved_post_bodies,
                resolved_blobs,
                web_tests,
                dom_storage,
                indexed_db,
                idb_scopes: HashMap::new(),
                to_renderer,
                request_ids: request_ids.clone(),
                fonts,
                file_access: file_access.clone(),
                queue_full: queue_full.clone(),
                budget: budget.clone(),
                loaders: loaders.clone(),
                names: names.clone(),
                audio,
                audio_asked: false,
                forward: Arc::new(move |msg| {
                    // What passes is read under the lock `let_go` takes, so
                    // nothing passed comes after the going it posts.
                    let cb = forward_cb.lock().unwrap_or_else(PoisonError::into_inner);
                    if Forwarding::passes(forwarding.load(Ordering::Acquire), &msg)
                        && let Some(cb) = cb.as_ref()
                    {
                        cb(RendererId(renderer_id), msg);
                    }
                }),
                loads: loads.clone(),
                websockets: websockets.clone(),
                workers: HashMap::new(),
            }
        };
        let mut detached = None;
        let mut granted_sinks = None;
        let (to_renderer, to_compositor, renderer_thread, io_thread, terminator, child) =
            match launcher {
                RendererLauncher::InProcess(script_engine) => {
                    let (to_renderer, to_compositor, from_browser) = renderer::channel();
                    let (to_browser, from_renderer) = crossbeam_channel::unbounded();
                    let terminator = renderer::MainThreadTerminator::default();
                    let system_fonts = match fonts {
                        Some(fonts) => renderer::SystemFontSource::Browser(fonts.names().clone()),
                        None if worker_only && SERVES_SYSTEM_FONTS => {
                            renderer::SystemFontSource::None
                        }
                        // Found by the renderer's thread: this platform has no
                        // browser font service (or runs in-process without one).
                        None => renderer::SystemFontSource::FindHere,
                    };
                    let renderer_thread = renderer::spawn_renderer_main_thread(
                        RendererEndpoints {
                            from_browser,
                            to_browser: to_browser.into(),
                            // Bound per local root when `CreateLocalRoot` arrives.
                            viz: CompositorFrameSinkSender::local_factory(viz),
                        },
                        flags,
                        *script_engine,
                        Some(terminator.clone()),
                        system_fonts,
                    )?;
                    // The channel closes once every sender is dropped.
                    let mut host = host(to_renderer.clone());
                    let io_thread = std::thread::Builder::new()
                        .name("Chrome_IOThread".into())
                        .spawn(move || {
                            let _part = memory::part(Part::Ipc);
                            while let Ok(routed) = from_renderer.recv() {
                                host.on_message(routed);
                            }
                            host.on_channel_closed();
                        })?;
                    (
                        to_renderer,
                        to_compositor,
                        Some(renderer_thread),
                        Some(io_thread),
                        Some(terminator),
                        None,
                    )
                }
                RendererLauncher::Process { start, .. } => {
                    let io = io_thread()
                        .ok_or_else(|| std::io::Error::other("the browser has no IO thread"))?;
                    let (child, channel) = child_process_launcher::launch(start())?;
                    let (link, endpoint) =
                        endpoint::endpoint(channel, control_channel::config(true));
                    let process = RendererId(renderer_id).child_process_id();
                    // With Viz in a GPU process, the renderer's own channel
                    // there, which what it sends its sinks goes by (it has
                    // no other), and what its workers draw with WebGL.
                    // None made (the system's out of what a channel takes,
                    // or the GPU process has gone and machopo is ending),
                    // the renderer doesn't start, and is ended: started, it
                    // could draw nothing, and waiting for a region of a
                    // channel that never comes would hold its compositor
                    // thread.
                    let gpu_process = viz.is_process();
                    let to_viz = if gpu_process {
                        let Some(end) = viz.connect_renderer(process, &link) else {
                            end_child(child, &link, None);
                            return Err(std::io::Error::other(
                                "no channel to the GPU process for the renderer",
                            ));
                        };
                        Some(end)
                    } else {
                        None
                    };
                    // What the renderer starts with, before anything else is
                    // sent it: its own first message.
                    let init = ChildInit {
                        flags,
                        fonts: fonts.map(|fonts| fonts.names().clone()),
                        worker_only,
                        gpu_process: to_viz.is_some(),
                    };
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = send_over(&link, to_renderer::MAIN, &init);
                    // Not sent, the renderer has gone (its end of the
                    // channel is dropped, and the GPU process hears it):
                    // it hasn't started.
                    let to_viz_direct = match to_viz {
                        Some(end) => {
                            if let Err(error) = end.give(0) {
                                end_child(child, &link, None);
                                return Err(std::io::Error::other(format!(
                                    "the renderer's channel to the GPU process not sent: {error:?}"
                                )));
                            }
                            true
                        }
                        None => false,
                    };
                    // Shared memory for the tiles it draws, so their pixels
                    // cross without being copied: enough for a frame's worth
                    // of new tiles; with none free, it asks for more, and
                    // past its limit waits for Viz to let go of one. With
                    // Viz in a GPU process its tiles go by its channel
                    // there, which has regions of its own
                    // (`RendererEnd::give`): none is kept here for them.
                    if !gpu_process {
                        for _ in 0..TILE_REGIONS {
                            link.grant_to_peer(TILE_REGION_LEN);
                        }
                    }
                    let to_renderer = RendererSender::over(link.clone());
                    // What other renderers' messages bring it that no
                    // region of this channel's is free for comes after
                    // them, each in a pipe of its own.
                    let to_relay = to_renderer.clone();
                    let pender = relays.renderer_started(
                        renderer_id,
                        link.unique(),
                        Arc::new(move |id, pipe| {
                            to_relay.send(None, RendererMsg::RelayContent { id, pipe })
                        }),
                    );
                    let pender_set = link.set_pender(pender);
                    debug_assert!(pender_set, "a new channel has no pender");
                    granted_sinks = Some(GrantedSinks::new(
                        viz.clone(),
                        process,
                        to_viz_direct.then(|| link.clone()),
                    ));
                    let to_memory = link.clone();
                    let memory =
                        ClientProcess::new(ProcessType::Renderer, child.id(), move |request| {
                            send_over(&to_memory, to_renderer::MEMORY, &request).is_ok()
                        });
                    io.serve(
                        endpoint,
                        ChannelHost {
                            host: Some(host(to_renderer.clone())),
                            process,
                            viz,
                            to_viz_direct,
                            memory: Some(memory),
                        },
                    );
                    let to_compositor = CompositorSender::over(link.clone());
                    (
                        to_renderer,
                        to_compositor,
                        None,
                        None,
                        None,
                        Some((child, link)),
                    )
                }
                RendererLauncher::Detached => {
                    let (to_renderer, to_compositor, from_browser) = renderer::channel();
                    detached = Some((host(to_renderer.clone()), from_browser));
                    (to_renderer, to_compositor, None, None, None, None)
                }
            };
        Ok(Self {
            to_renderer,
            to_compositor,
            file_access,
            devtools_commanded,
            devtools_sessions,
            queue_full,
            budget,
            request_ids,
            renderer_thread,
            io_thread,
            terminator,
            child,
            exit: None,
            gone: false,
            detached,
            renderer_id,
            network: host_network,
            indexed_db: host_indexed_db,
            broadcast_channels: host_broadcast_channels,
            ports: host_ports,
            forwarding,
            clear_forward,
            loaders,
            names,
            loads,
            websockets,
            granted_sinks,
            site_info: None,
            script_engine: None,
            responsiveness: Responsiveness::default(),
        })
    }

    /// The process's shared `MessagePort` router.
    pub(crate) fn ports(&self) -> &crate::port_router::PortRouting {
        &self.ports
    }

    /// Grants `init.frame_sink_id` to this renderer process, sends
    /// `RendererMsg::CreateLocalRoot`, and returns a [`RendererHandle`] bound
    /// to `init.local_root`.
    pub fn create_local_root(&mut self, init: LocalRootInit) -> RendererHandle {
        #[cfg(test)]
        notify_create_local_root_for_testing(&init);
        let handle = self.add_local_root_sink(init.local_root, init.frame_sink_id);
        self.send_process(RendererMsg::CreateLocalRoot {
            local_root: init.local_root,
            devtools_frame_token: init.devtools_frame_token,
            page: init.page,
            is_main_frame: init.is_main_frame,
            parent: init.parent,
            replication: init.replication,
            replaces: init.replaces,
            opener: init.opener,
            permitted_sandboxed_navigator: init.permitted_sandboxed_navigator,
            opened_by_script: init.opened_by_script,
            frame_sink_id: init.frame_sink_id,
            visual_properties: init.visual_properties,
            hidden: init.hidden,
            focused: init.focused,
            is_focused_frame: init.is_focused_frame,
        });
        handle
    }

    /// Grants `frame_sink_id` to this renderer process for a local root the
    /// renderer makes synchronously itself (a new window from
    /// `CreateNewWindow`), returning a [`RendererHandle`] bound to `local_root`
    /// without sending `CreateLocalRoot`.
    pub(crate) fn add_local_root_sink(
        &mut self,
        local_root: LocalFrameToken,
        frame_sink_id: FrameSinkId,
    ) -> RendererHandle {
        if let Some(granted) = &mut self.granted_sinks {
            granted.add_local_root_sink(local_root, frame_sink_id);
        }
        self.handle_for(local_root)
    }

    /// Retires the `FrameSinkId` owned by `local_root`: Viz drops what the
    /// renderer sent for it before it heard, till the renderer acknowledges
    /// `epoch` (`AckFrameLifecycleEpoch`, which it sends Viz too, after what
    /// it sent the sink), and takes nothing more for it.
    pub(crate) fn retire_local_root_sink(
        &mut self,
        local_root: LocalFrameToken,
        epoch: Option<u64>,
    ) {
        if let Some(granted) = &mut self.granted_sinks {
            granted.retire_local_root_sink(local_root, epoch);
        }
    }

    /// The renderer acknowledged `epoch` (`AckFrameLifecycleEpoch`): the
    /// sinks retired as of it are no more to be told a GPU process started
    /// again.
    pub(crate) fn ack_retired_sinks(&mut self, epoch: u64) {
        if let Some(granted) = &mut self.granted_sinks {
            granted.ack_retired(epoch);
        }
    }

    /// A GPU process is started in place of one gone, after the tabs told
    /// it their sinks again: it is told what the renderer's sinks may do
    /// again, and a renderer whose messages go to it by a channel of their
    /// own gets another, and draws all again as it comes. One whose
    /// messages go by the browser's way is the new one's already: its
    /// sinks' context is lost, and it draws all again now.
    pub(crate) fn gpu_process_started_again(&mut self) {
        if let Some(granted) = &mut self.granted_sinks
            && granted.tell_again()
        {
            return;
        }
        if let Err(error) = self.to_compositor.deliver(None, CompositorMsg::ContextLost) {
            tracing::debug!(?error, "a context lost after the renderer's compositor");
        }
    }

    /// Authorizes `parent` (owned by this renderer) to embed `child` with
    /// `token` in its `CompositorFrame`s, returning the parent sink's latest
    /// `embed_epoch` barrier to send to the parent renderer.
    pub(crate) fn grant_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
        token: EmbedToken,
    ) -> Result<u64, EpochsExhausted> {
        match &mut self.granted_sinks {
            Some(granted) => granted.grant_embed(parent, child, token),
            None => Ok(0),
        }
    }

    /// Revokes `parent`'s authorization to embed `child`, which Viz keeps
    /// letting `parent`'s frames embed until one carries the returned
    /// `embed_epoch` barrier, so asynchronous teardown (or scrolling
    /// off-screen and back) never false-kills `parent`.
    pub(crate) fn revoke_embed(
        &mut self,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Result<Option<u64>, EpochsExhausted> {
        match &mut self.granted_sinks {
            Some(granted) => granted.revoke_embed(parent, child),
            None => Ok(None),
        }
    }

    /// Revokes every active child surface authorization held by `parent`.
    pub(crate) fn revoke_all_embeds(&mut self, parent: FrameSinkId) -> Result<(), EpochsExhausted> {
        match &mut self.granted_sinks {
            Some(granted) => granted.revoke_all_embeds(parent),
            None => Ok(()),
        }
    }

    /// Returns a [`RendererHandle`] bound to `local_root` on this host.
    pub(crate) fn handle_for(&self, local_root: LocalFrameToken) -> RendererHandle {
        RendererHandle {
            local_root,
            renderer_id: self.renderer_id,
            to_renderer: self.to_renderer.clone(),
            to_compositor: self.to_compositor.clone(),
            file_access: self.file_access.clone(),
            devtools_commanded: self.devtools_commanded.clone(),
            devtools_sessions: self.devtools_sessions.clone(),
            request_ids: self.request_ids.clone(),
        }
    }

    /// Whether at least one DevTools session is currently attached to any
    /// local root hosted by this renderer process.
    pub(crate) fn has_devtools_session(&self) -> bool {
        self.devtools_sessions.has_session()
    }

    /// Monotonic counter incremented whenever this renderer's live DevTools
    /// session count drops to zero.
    pub(crate) fn devtools_detach_epoch(&self) -> u64 {
        self.devtools_sessions.detach_epoch()
    }

    /// When this renderer's live DevTools session count last dropped to zero.
    pub(crate) fn last_devtools_detached_at(&self) -> Option<Instant> {
        self.devtools_sessions.last_detached_at()
    }

    /// Tells the renderer to destroy `local_root` while the process stays
    /// alive for other local roots: with `swap`, a main frame's, which
    /// leaves that proxy in its place.
    pub fn destroy_local_root(
        &self,
        local_root: LocalFrameToken,
        swap: Option<protocol::renderer::RemoteMainFrame>,
        retire_epoch: u64,
    ) {
        self.send_process(RendererMsg::DestroyLocalRoot {
            local_root,
            swap: swap.map(Box::new),
            retire_epoch,
        });
    }

    /// Sends a process-level message (`local_root: None`) to the renderer.
    pub(crate) fn send_process(&self, msg: RendererMsg) {
        log_unsent(self.to_renderer.send(None, msg), "process message");
    }

    /// Sends `ask(id)`, a request of the renderer's whole process numbered
    /// `id`, its next: the number, or why it wasn't sent (gone, or refused
    /// by the channel), which is the request's failure.
    pub(crate) fn send_process_request(
        &self,
        ask: impl FnOnce(u64) -> RendererMsg,
    ) -> Result<u64, SendError> {
        let id = self.request_ids.next();
        self.to_renderer.send(None, ask(id))?;
        Ok(id)
    }

    /// Clones the non-blocking [`RendererSender`] for this host.
    pub(crate) fn sender(&self) -> RendererSender {
        self.to_renderer.clone()
    }

    /// `frame`'s name change on its way from the IO thread is routed: the
    /// newest name the renderer set since, if any, which is the one to set
    /// (the IO thread forwards the next change).
    pub(crate) fn newer_name(&self, frame: LocalFrameToken) -> Option<protocol::BoundedFrameName> {
        self.names.taken(frame)
    }

    /// What the IO thread keeps of its frames' names: a test's, to put
    /// what it would.
    #[cfg(test)]
    pub(crate) fn names_for_testing(&self) -> &crate::name_changes::NameChanges {
        &self.names
    }

    /// Whether this host has died, been killed, or begun shutting down /
    /// unloading and must not be reused for new navigations.
    pub(crate) fn is_ending(&self) -> bool {
        self.gone
    }

    /// The site of the documents it holds, if one has committed.
    pub(crate) fn site_info(&self) -> Option<&SiteInfo> {
        self.site_info.as_ref()
    }

    /// A main frame's document of `site` commits in it: the first locks it
    /// to that site, for as long as it is (Chromium's `ProcessLock`, set
    /// before the process loads anything, and never changed); any after is
    /// of that site. `Err` with its lock for one of another, which the tab
    /// would have committed in another renderer (`site_info::admits`):
    /// boxed, as a lock with an isolated group is large and the error rare.
    pub(crate) fn set_site_info(&mut self, site: SiteInfo) -> Result<(), Box<SiteInfo>> {
        match &self.site_info {
            Some(lock) if *lock != site => Err(Box::new(lock.clone())),
            _ => {
                self.site_info = Some(site);
                Ok(())
            }
        }
    }

    /// The script engine locked to this process: explicit from the first
    /// main-frame commit, or implicitly `JavaScript` if a DevTools command
    /// was sent before any commit (which may have instantiated V8).
    pub(crate) fn script_engine(&self) -> Option<ScriptEngineKind> {
        self.script_engine.or_else(|| {
            self.devtools_commanded
                .load(Ordering::Relaxed)
                .then_some(ScriptEngineKind::JavaScript)
        })
    }

    /// Whether this process can commit a main-frame document running `kind`.
    pub(crate) fn admits_script_engine(&self, kind: ScriptEngineKind) -> bool {
        self.script_engine().is_none_or(|locked| locked == kind)
    }

    /// Locks this process to `kind` on its first main-frame commit, or
    /// confirms it matches the existing lock.
    pub(crate) fn set_script_engine(
        &mut self,
        kind: ScriptEngineKind,
    ) -> Result<(), ScriptEngineKind> {
        match self.script_engine() {
            Some(locked) if locked != kind => Err(locked),
            _ => {
                self.script_engine = Some(kind);
                Ok(())
            }
        }
    }

    /// Drops this host's IO-thread forward callback once the host itself ends.
    /// No tab uses the renderer any more: nothing it says is forwarded
    /// from here on, and the tabs hear it gone now (`RendererGone`), as what
    /// one may still wait on it for (a navigation it began of another tab's
    /// frame, which waits for its task to end) it won't be told. Under the
    /// forwarding's lock, so whatever its IO thread forwards comes before.
    /// A renderer gone already (one ended after it crashed) is heard gone
    /// twice, which the second time finds nothing to do.
    fn let_go(&self) {
        let forward = self
            .clear_forward
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.forwarding
            .store(Forwarding::Nothing as u8, Ordering::Release);
        if let Some(forward) = forward.as_ref() {
            forward(
                self.id(),
                Ok(Routed {
                    local_root: None,
                    msg: RendererHostMsg::RendererGone,
                }),
            );
        }
    }

    fn clear_forward(&self) {
        *self
            .clear_forward
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// A loader for a document about to commit, with `params`: its number,
    /// which the commit carries (`CommitNavigation`'s `loader`). `Err` if
    /// the renderer's process lock refuses it: checked against the
    /// frame's own origin (`site_info::allows_origin`: a renderer holds
    /// documents of its own site, wherever in a tab they are), and against
    /// its browsing instance's isolation (a renderer holds documents of one
    /// isolated group, or of none).
    pub(crate) fn register_loader(&self, params: LoaderParams) -> Result<u64, ProcessLockMismatch> {
        let allowed = crate::site_info::allows_origin(self.site_info.as_ref(), &params.origin);
        let isolation_allowed = self
            .site_info
            .as_ref()
            .is_none_or(|lock| lock.isolation() == params.isolation.as_ref());
        if !allowed || !isolation_allowed {
            return Err(ProcessLockMismatch);
        }
        let mut loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "one a document committed: a u64 lasts centuries"
        )]
        {
            loaders.last += 1;
        }
        let id = loaders.last;
        loaders.params.insert(id, params);
        loaders.media_urls.insert(id, net::MediaUrls::default());
        Ok(id)
    }

    /// Document `loader` is gone: no later request of its media elements comes.
    pub(crate) fn forget_media_urls(&self, loader: u64) {
        self.loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .media_urls
            .remove(&loader);
    }

    #[cfg(test)]
    pub(crate) fn knows_media_urls_of(&self, loader: u64) -> bool {
        let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
        loaders.media_urls.contains_key(&loader)
    }

    /// Returns a snapshot of document `loader`'s [`LoaderParams`], or `None`
    /// if the renderer was never granted `loader`.
    pub(crate) fn loader_params(&self, loader: u64) -> Option<LoaderParams> {
        self.loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params
            .get(&loader)
            .cloned()
    }

    /// Updates document `loader`'s policy container referrer policy in place
    /// when a `<meta name="referrer">` element is applied (Chromium's
    /// `PolicyContainerHost::SetReferrerPolicy`).
    pub(crate) fn set_loader_referrer_policy(
        &self,
        loader: u64,
        policy: protocol::network::ReferrerPolicy,
    ) {
        if let Some(params) = self
            .loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params
            .get_mut(&loader)
        {
            params.policy_container.referrer_policy = policy;
        }
    }

    /// Replaces document `loader`'s policy container's Content Security
    /// Policies with `policies`, its document's now that a `<meta>` added
    /// some (Chromium's `PolicyContainerHost::
    /// AddContentSecurityPolicies`): what the blob URLs it makes and the
    /// workers it starts from then on inherit.
    pub(crate) fn set_loader_content_security_policies(
        &self,
        loader: u64,
        policies: std::sync::Arc<[site::csp::Policy]>,
    ) {
        if let Some(params) = self
            .loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params
            .get_mut(&loader)
        {
            params.policy_container.insecure_requests_policy |=
                site::csp::insecure_requests_policy_of(&policies);
            params.policy_container.content_security_policies = policies;
        }
    }

    /// Updates document `loader`'s per-document Storage Access grant bit in
    /// place (`TrustedParams::has_storage_access`) so subsequent subresources,
    /// `document.cookie`, `navigator.cookieEnabled`, WebSockets, and newly
    /// created Dedicated Workers immediately observe grants and revocations.
    pub(crate) fn set_loader_storage_access(&self, loader: u64, granted: bool) {
        if let Some(params) = self
            .loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params
            .get_mut(&loader)
        {
            params.trusted.has_storage_access = granted;
        }
    }

    /// Flushes and releases the Reporting API v1 source attached to document
    /// `loader`, if any (idempotent: takes the stored source ID once).
    pub(crate) fn destroy_loader_reporting_source(&self, loader: u64) {
        let source_id = self
            .loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params
            .get_mut(&loader)
            .and_then(|params| params.reporting_source.take());
        if let Some(source_id) = source_id {
            self.network.destroy_reporting_source(source_id);
        }
    }

    /// Registers a standalone loader for browser-owned `SharedWorker` `token`
    /// before `RendererMsg::CreateSharedWorker` is sent. `outside_origin` is
    /// the creator's origin so opaque `data:` module shared workers can issue
    /// static imports using HTML's outside settings object initiator.
    pub(crate) fn register_shared_worker(
        &self,
        token: SharedWorkerToken,
        params: LoaderParams,
        outside_origin: url::Origin,
        opaque: bool,
    ) {
        let worker_token = WorkerToken::Shared(token);
        let worker = Worker::for_shared(token, params, outside_origin, opaque);
        let partition = worker.blob_partition(self.renderer_id);
        let opaque_owner = worker.blob_opaque_owner;
        let mut loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
        loaders
            .worker_partitions
            .insert(worker_token, (partition, opaque_owner));
        loaders.shared_workers.insert(token, worker);
    }

    /// Removes `token`'s standalone shared-worker loader, revokes and forgets
    /// any `blob:` URLs it registered, then its partition, and
    /// cancels/detaches its in-flight loads.
    pub(crate) fn unregister_shared_worker(&self, token: SharedWorkerToken) {
        let worker_token = WorkerToken::Shared(token);
        let removed = self
            .loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shared_workers
            .remove(&token);
        if let Some(source_id) = removed.and_then(|worker| worker.reporting_source()) {
            self.network.destroy_reporting_source(source_id);
        }
        for url in self
            .network
            .revoke_blob_urls_of_worker(self.renderer_id, worker_token)
        {
            self.forget_blob_url(Some(worker_token), 0, &url);
        }
        self.forget_worker_partition(worker_token);
        self.indexed_db
            .forget_shared_worker(self.renderer_id, token);
        self.broadcast_channels
            .forget_worker(self.renderer_id, worker_token);
        cancel_worker_loads(&self.loads, worker_token);
        self.websockets.abort_worker(worker_token);
    }

    /// Resolves the [`BlobPartition`] of `(worker, loader, url)` for this
    /// renderer on the UI thread (including workers already removed by
    /// `DedicatedWorkerGone`).
    pub(crate) fn blob_partition(
        &self,
        worker: Option<WorkerToken>,
        loader: u64,
        url: &str,
    ) -> Option<BlobPartition> {
        self.loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .blob_partition(self.renderer_id, worker, loader, url)
    }

    /// `worker`'s partition, as the IO thread keeps it when it starts.
    #[cfg(test)]
    pub(crate) fn keep_worker_partition_for_testing(
        &self,
        worker: WorkerToken,
        partition: BlobPartition,
    ) {
        self.loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .worker_partitions
            .insert(worker, (partition, None));
    }

    /// Forgets `worker`'s partition on the UI thread, once its `blob:` URLs
    /// are: a worker that has gone revokes nothing more.
    pub(crate) fn forget_worker_partition(&self, worker: WorkerToken) {
        self.loaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .worker_partitions
            .remove(&worker);
    }

    /// Forgets a revoked `blob:` URL on the UI thread once prior navigations
    /// have been dispatched, using this host's own `StoragePartition` network
    /// context.
    pub(crate) fn forget_blob_url(&self, worker: Option<WorkerToken>, loader: u64, url: &str) {
        if let Some(partition) = self.blob_partition(worker, loader, url) {
            self.network.forget_blob_url(&partition, url);
        }
    }

    /// A message from a renderer with nothing at the other end
    /// ([`RendererLauncher::Detached`]), handled as one off a channel is,
    /// before this returns. Nothing, for any other renderer.
    pub(crate) fn deliver(&mut self, routed: Routed<RendererHostMsg>) {
        if let Some((host, receiver)) = &mut self.detached {
            // A renderer's thread waits for its sync call's answer from
            // before it sends the call: what speaks for it, too.
            if let Some(request_id) = routed.msg.sync_request_id() {
                receiver.expect_reply_for_testing(request_id);
            }
            host.on_message(routed);
        }
    }

    /// The detached renderer waits for the answer to its sync call
    /// `request_id`, as a renderer's thread does from before it sends it.
    #[cfg(test)]
    pub(crate) fn expect_detached_reply_for_testing(&self, request_id: u64) {
        if let Some((_, receiver)) = &self.detached {
            receiver.expect_reply_for_testing(request_id);
        }
    }

    /// Reads the sync reply queued for `request_id` on a detached renderer.
    #[cfg(test)]
    pub(crate) fn detached_reply_for_testing(&self, request_id: u64) -> Option<RendererMsg> {
        self.detached
            .as_ref()
            .and_then(|(_, receiver)| receiver.reply_for_testing(request_id))
    }

    /// Drains queued browser -> renderer messages on a detached renderer:
    /// what its tests and fuzzers, which speak for it, answer.
    pub(crate) fn drain_detached_messages_for_testing(
        &self,
    ) -> Vec<(Option<LocalFrameToken>, RendererMsg)> {
        self.detached
            .as_ref()
            .map(|(_, receiver)| receiver.drain_browser_messages_for_testing())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn drain_detached_devtools_for_testing(&self) -> Vec<renderer::DevToolsQueued> {
        self.detached
            .as_ref()
            .map(|(_, receiver)| receiver.drain_devtools_tasks_for_testing())
            .unwrap_or_default()
    }

    /// Takes the answers to sync calls queued on a detached renderer, which
    /// no thread waited for.
    pub(crate) fn take_detached_replies_for_testing(&self) -> Vec<RendererMsg> {
        self.detached
            .as_ref()
            .map(|(_, receiver)| receiver.take_replies_for_testing())
            .unwrap_or_default()
    }

    /// The renderer's end of a detached renderer's channel goes, the
    /// browser yet to hear: what is sent to it from now on fails.
    #[cfg(test)]
    pub(crate) fn close_detached_channel_for_testing(&self) {
        if let Some((_, receiver)) = &self.detached {
            receiver.close_for_testing();
        }
    }

    /// The channel of a renderer with nothing at the other end is over,
    /// as when a renderer goes: what it had is let go, and the tab is
    /// told (`RendererGone`).
    pub(crate) fn deliver_gone(&mut self) {
        if let Some((host, receiver)) = self.detached.take() {
            receiver.close_for_testing();
            host.on_channel_closed();
        }
    }

    /// What the browser keeps for the renderer, against its budgets.
    pub(crate) fn budget(&self) -> &RendererBudget {
        &self.budget
    }

    /// The renderer's process, if it has one of its own.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|(child, _)| child.id())
    }

    /// The shared memory this end keeps for what it sends a renderer
    /// process (the regions its large data goes by): their bytes, and how
    /// many of them are free. None for a renderer in this process.
    pub(crate) fn shared_memory(&self) -> Option<(usize, usize)> {
        self.child.as_ref().map(|(_, link)| link.regions())
    }

    /// Which renderer it is, as its messages say.
    pub(crate) fn id(&self) -> RendererId {
        RendererId(self.renderer_id)
    }

    /// Ends the renderer at once, as `chrome://kill` does, and passes on
    /// only `RendererGone` (so other tabs sharing the host still learn it
    /// died). A renderer's threads are asked to end, and do when they get
    /// to it; a renderer process isn't asked: it is killed, and is no more
    /// when this returns.
    pub fn kill(&mut self) {
        self.gone = true;
        self.forwarding
            .store(Forwarding::Gone as u8, Ordering::Release);
        match self.child.take() {
            Some((child, link)) => self.exit = Some(end_child(child, &link, None).info),
            None => self.send_process(RendererMsg::Shutdown),
        }
    }

    /// Ends the renderer for what it sent (Chromium's
    /// `RenderProcessHost::ShutdownForBadMessage`), as [`Self::kill`]
    /// does, and keeps why with how it ended: a crash key and UMA have it
    /// in Chromium, and here whoever watches the tabs (the automation
    /// pipe's `Target.targetCrashed`) is told. One already ending keeps how
    /// it ended: this didn't end it.
    pub(crate) fn kill_for_bad_message(&mut self, reason: BadMessageReason) {
        let ending = self.gone;
        self.kill();
        if !ending {
            self.exit
                .get_or_insert_with(ChildProcessTerminationInfo::default)
                .bad_message = Some(reason);
        }
    }

    /// The renderer's channel is over (`RendererGone`): its process, if it
    /// has one of its own, is seen to its end. One that crashed has
    /// exited, or is about to; one whose channel went for another reason
    /// (it closed it, the channel refused what it sent) may be running,
    /// and is killed. One that didn't read what it was sent is ended at
    /// once, as one that sent a bad message is, and keeps why: no answer
    /// of its own is waited for. One already ending keeps how it ended.
    pub(crate) fn ended(&mut self) {
        let ending = self.gone;
        self.gone = true;
        let queue_full = !ending && self.queue_full.load(Ordering::Acquire);
        if let Some((child, link)) = self.child.take() {
            let wait = (!queue_full).then_some(GONE_EXIT_WAIT);
            self.exit = Some(end_child(child, &link, wait).info);
        }
        if queue_full {
            self.exit
                .get_or_insert_with(ChildProcessTerminationInfo::default)
                .queue_full = true;
        }
    }

    /// Has the renderer crash (`chrome://crash`), if it is a process of its
    /// own: `false` for one that is this process's threads, which can't.
    /// The process ends itself, and is no more when this returns, so
    /// whatever the tab is asked next finds a renderer that is gone, as
    /// after a kill (a real crash comes whenever it does; this one is
    /// asked for). One that doesn't crash in time is killed. Only
    /// `RendererGone` is forwarded to any other tabs sharing this host.
    pub(crate) fn crash(&mut self) -> bool {
        let Some((child, link)) = self.child.take() else {
            return false;
        };
        self.gone = true;
        self.forwarding
            .store(Forwarding::Gone as u8, Ordering::Release);
        self.send_process(RendererMsg::Crash);
        self.exit = Some(end_child(child, &link, Some(CRASH_WAIT)).info);
        true
    }

    /// Whether it is responding, as the tabs it has frames of work out.
    pub(crate) fn responsiveness(&self) -> &Responsiveness {
        &self.responsiveness
    }

    pub(crate) fn responsiveness_mut(&mut self) -> &mut Responsiveness {
        &mut self.responsiveness
    }

    /// How the renderer ended, if it has: its process's exit, and why the
    /// browser ended it for what it sent. None for one of this process's
    /// threads that ended for another reason.
    pub(crate) fn exit(&self) -> Option<ChildProcessTerminationInfo> {
        self.exit
    }

    /// Lets the renderer's threads end on their own: a renderer that has
    /// gone, replaced by another. Waiting for one that hangs would hang the
    /// browser.
    pub fn abandon(mut self) {
        self.gone = true;
        self.let_go();
        self.renderer_thread.take();
        self.io_thread.take();
        // A process is ended, not left: nothing waits for one that is
        // killed.
        if let Some((child, link)) = self.child.take() {
            end_child(child, &link, None);
        }
        self.clear_forward();
    }

    /// The tab's next document commits in another renderer and this host has
    /// no remaining local roots: this one is told to unload the document it
    /// shows (its `pagehide` and `unload`) and to shut down, and is given
    /// [`UNLOAD_TIMEOUT`] before it is ended, on a thread of its own: the
    /// tab doesn't wait. The script of a renderer of this process is
    /// stopped after that, and its thread left running after
    /// [`CHILD_EXIT_WAIT`] more.
    pub(crate) fn unload(mut self) {
        self.gone = true;
        self.let_go();
        self.send_process(RendererMsg::Unload);
        drop(self.end_in_background(
            "UnloadTimer",
            EndAfter {
                process: UNLOAD_TIMEOUT,
                // What it posted last (from its `pagehide`, say) gets
                // there, as a renderer asked to exit's does.
                process_with_relay_getters: CHILD_EXIT_WAIT,
                stop_script_after: UNLOAD_TIMEOUT,
                leave_after: CHILD_EXIT_WAIT,
            },
        ));
    }

    /// Asks the renderer to exit (the last frame it had of a tab closed),
    /// and ends it on a thread of its own, as one told to unload is: the
    /// UI doesn't wait for a renderer to end (Chromium's process launcher
    /// thread and `BackgroundReaper`). Its process is given
    /// [`CHILD_EXIT_WAIT`], then killed; the script of a renderer of this
    /// process is stopped at once, again and again, and its thread left
    /// running after [`shutdown::LIMIT`](crate::shutdown::LIMIT). Asked
    /// first, not killed at once, so that it writes its trace. One told to
    /// end already (to unload), or gone, isn't asked again.
    ///
    /// The thread, if there is something to end: it ends with whether the
    /// renderer's threads in this process ended, and without panicking.
    pub fn shutdown(&mut self) -> Option<JoinHandle<bool>> {
        if !self.gone {
            self.gone = true;
            self.let_go();
            self.ask_to_shut_down();
        }
        // A renderer with nothing at the other end lets go of what it had
        // as one whose channel closed does: else the partition's registries
        // keep its sender, and the queue behind it, for the partition's life.
        if let Some((host, _)) = self.detached.take() {
            host.on_channel_closed();
        }
        self.end_in_background(
            "RendererShutdown",
            EndAfter {
                process: CHILD_EXIT_WAIT,
                process_with_relay_getters: CHILD_EXIT_WAIT,
                stop_script_after: std::time::Duration::ZERO,
                leave_after: crate::shutdown::LIMIT,
            },
        )
    }

    /// Hands what is left to end of the renderer (its process, or its
    /// threads in this one) to a thread named `name`, which ends it as
    /// `after` says: none if nothing is left. The channel stays open till
    /// then, so that what it was told last (to unload) isn't cut short.
    fn end_in_background(&mut self, name: &str, after: EndAfter) -> Option<JoinHandle<bool>> {
        let ending = Ending {
            renderer_thread: self.renderer_thread.take(),
            io_thread: self.io_thread.take(),
            terminator: self.terminator.take(),
            child: self.child.take(),
            _to_renderer: self.to_renderer.clone(),
            _to_compositor: self.to_compositor.clone(),
        };
        self.clear_forward();
        if ending.child.is_none() && ending.renderer_thread.is_none() && ending.io_thread.is_none()
        {
            return None;
        }
        let asked = std::time::Instant::now();
        match std::thread::Builder::new()
            .name(name.into())
            .spawn(move || ending.end(asked, after))
        {
            Ok(thread) => Some(thread),
            Err(e) => {
                // What it had went with the closure: a process is killed
                // at once, threads are left.
                tracing::error!("no thread to end a renderer on: {e}");
                None
            }
        }
    }

    /// Asks the renderer to exit, without waiting: machopo, ending, asks
    /// every renderer first, then waits for them all with one deadline
    /// ([`wait_for_shutdown`](Self::wait_for_shutdown)), so that hung ones
    /// take that long however many they are.
    pub fn ask_to_shut_down(&self) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_renderer.send(None, RendererMsg::Shutdown);
    }

    /// Waits for the renderer [`ask_to_shut_down`](Self::ask_to_shut_down)
    /// asked to exit until `deadline`: what was given up on then, if
    /// anything.
    pub fn wait_for_shutdown(&mut self, deadline: std::time::Instant) -> Option<GaveUp> {
        self.gone = true;
        if let (Some(terminator), Some(thread)) = (&self.terminator, &self.renderer_thread) {
            while !thread.is_finished() {
                if std::time::Instant::now() >= deadline {
                    // Its IO thread ends with it: both are left.
                    self.renderer_thread.take();
                    self.io_thread.take();
                    self.clear_forward();
                    return Some(GaveUp::LeftRunning);
                }
                terminator.terminate();
                std::thread::sleep(SCRIPT_STOP_INTERVAL);
            }
        }
        self.join_threads();
        let gave_up = self.child.take().and_then(|(child, link)| {
            let pid = child.id();
            let wait = deadline.saturating_duration_since(std::time::Instant::now());
            end_child(child, &link, Some(wait))
                .killed
                .then_some(GaveUp::Killed { pid })
        });
        self.clear_forward();
        gave_up
    }
}

impl RenderProcessHost {
    /// Joins the renderer-side threads in this process, returning `false` if
    /// any thread panicked.
    fn join_threads(&mut self) -> bool {
        let mut clean = true;
        for handle in [self.renderer_thread.take(), self.io_thread.take()]
            .into_iter()
            .flatten()
        {
            if handle.join().is_err() {
                tracing::error!("renderer-side thread panicked");
                clean = false;
            }
        }
        clean
    }
}

/// How a renderer ended (Chromium's `ChildProcessTerminationInfo`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildProcessTerminationInfo {
    /// What the system says of its process: its exit code, or the signal
    /// that ended it. `None` where that couldn't be read, and for a
    /// renderer that is this process's threads.
    pub status: Option<std::process::ExitStatus>,
    /// It asked for more memory than its sandbox lets it commit (Chromium's
    /// `TERMINATION_STATUS_OOM`), whatever it ended with: the limit makes
    /// an allocation fail, and a process may end of that in several ways,
    /// or take it in its stride and end later for another reason. Only a
    /// sandbox that limits memory says so (Windows's).
    pub out_of_memory: bool,
    /// The browser ended it for what it sent
    /// ([`RenderProcessHost::kill_for_bad_message`]).
    pub bad_message: Option<BadMessageReason>,
    /// The browser ended it for what it was sent and didn't read: more
    /// than a queue's limit waited for it. One that ended itself for what
    /// it sent and the browser didn't read exits with
    /// [`renderer::QUEUE_FULL_EXIT`] instead.
    pub queue_full: bool,
}

/// What [`RenderProcessHost::wait_for_shutdown`] gave up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaveUp {
    /// The renderer's process, killed.
    Killed { pid: u32 },
    /// The renderer's threads, in this process, left running.
    LeftRunning,
}

/// The threads ending the renderers a closed tab let go of
/// ([`WebContents::shutdown`](crate::WebContents::shutdown)). Dropped (as
/// the browser does), they end them on their own.
pub struct RenderersEnding(pub(crate) Vec<JoinHandle<bool>>);

impl RenderersEnding {
    /// Waits for them to end: whether every renderer thread of this
    /// process they waited for ended, and without panicking (not left
    /// running).
    pub fn join(self) -> bool {
        let mut clean = true;
        for thread in self.0 {
            clean &= thread.join().unwrap_or(false);
        }
        clean
    }
}

/// How often the script of a renderer of this process is stopped while
/// machopo waits for it to end.
const SCRIPT_STOP_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// How long a renderer told to unload, its document replaced by another
/// renderer's, is given before it is ended (Chromium's `kUnloadTimeout`).
pub(crate) const UNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// How long a renderer process asked to exit is given before it is ended.
const CHILD_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a renderer process told to crash is given to have done it.
const CRASH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a renderer process whose channel is over is given to have
/// exited by itself (the channel of one that crashed is over a moment
/// before the system says the process is) before it is killed.
const GONE_EXIT_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// How [`end_child`] ended a process.
struct ChildEnd {
    info: ChildProcessTerminationInfo,
    /// It didn't exit by itself in time, and was killed.
    killed: bool,
}

/// Ends a renderer process: waits `wait` for it to exit by itself (it was
/// asked to), then kills it; closes this end of its channel, and tells
/// the platform it has gone (a child that never took its end).
fn end_child(
    child: ipc::platform::Child,
    link: &ChannelLink,
    wait: Option<std::time::Duration>,
) -> ChildEnd {
    end_child_relaying(child, link, wait, std::time::Duration::ZERO)
}

/// [`end_child`], waiting up to `with_relay_getters` (if longer than
/// `wait`) while the browser holds getters of bytes the renderer posted
/// to others: it waits for them to be pulled before it exits.
fn end_child_relaying(
    mut child: ipc::platform::Child,
    link: &ChannelLink,
    wait: Option<std::time::Duration>,
    with_relay_getters: std::time::Duration,
) -> ChildEnd {
    let asked = std::time::Instant::now();
    let exited = wait.is_some_and(|wait| {
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break true,
                Ok(None)
                    if keeps_waiting(asked.elapsed(), wait, with_relay_getters, || {
                        link.relay_getters_held()
                    }) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                _ => break false,
            }
        }
    });
    let status = if exited {
        child.try_wait().ok().flatten()
    } else {
        drop(child.kill());
        child.wait().ok()
    };
    // What its job said by the time it ended, all of it now.
    #[cfg(windows)]
    let out_of_memory = child.exceeded_memory_limit();
    #[cfg(not(windows))]
    let out_of_memory = false;
    tracing::info!(
        pid = child.id(),
        ?status,
        killed = !exited,
        out_of_memory,
        "a renderer process ended"
    );
    link.close();
    ipc::platform::child_gone(child.id());
    ChildEnd {
        info: ChildProcessTerminationInfo {
            status,
            out_of_memory,
            bad_message: None,
            queue_full: false,
        },
        killed: !exited,
    }
}

impl Drop for RenderProcessHost {
    fn drop(&mut self) {
        // What is left is ended on a thread no one waits for.
        drop(self.shutdown());
    }
}

/// How long a renderer the browser let go of is given.
#[derive(Debug, Clone, Copy)]
struct EndAfter {
    /// Its process: then it is killed…
    process: std::time::Duration,
    /// …unless the browser holds getters of bytes it posted to others
    /// still: then it is waited for, while it does, up to this.
    process_with_relay_getters: std::time::Duration,
    /// Its threads in this process: from then on their script is stopped,
    /// again and again till they end…
    stop_script_after: std::time::Duration,
    /// …and they are left running after this much more (in native code,
    /// where script can't be stopped).
    leave_after: std::time::Duration,
}

/// Whether a renderer process asked to end `elapsed` ago is waited for
/// still: for `wait`, and while the browser holds getters of bytes it
/// posted to others (`relay_getters`), for `with_relay_getters`.
fn keeps_waiting(
    elapsed: std::time::Duration,
    wait: std::time::Duration,
    with_relay_getters: std::time::Duration,
    relay_getters: impl FnOnce() -> usize,
) -> bool {
    elapsed < wait || (elapsed < with_relay_getters && relay_getters() > 0)
}

/// What is left to end of a renderer the browser let go of, on a thread of
/// its own ([`RenderProcessHost::end_in_background`]).
struct Ending {
    renderer_thread: Option<JoinHandle<()>>,
    io_thread: Option<JoinHandle<()>>,
    terminator: Option<renderer::MainThreadTerminator>,
    child: Option<(ipc::platform::Child, ChannelLink)>,
    /// The browser's ways to it, kept so that its channel stays open till
    /// it ends: one told to unload runs its document's handlers first.
    _to_renderer: RendererSender,
    _to_compositor: CompositorSender,
}

impl Ending {
    /// Ends it, `asked` having been when it was asked to: whether its
    /// threads ended (weren't left running), and without panicking.
    fn end(mut self, asked: std::time::Instant, after: EndAfter) -> bool {
        if let Some((child, link)) = self.child.take() {
            let elapsed = asked.elapsed();
            end_child_relaying(
                child,
                &link,
                Some(after.process.saturating_sub(elapsed)),
                after.process_with_relay_getters.saturating_sub(elapsed),
            );
        }
        if let Some(thread) = &self.renderer_thread {
            while !thread.is_finished() && asked.elapsed() < after.stop_script_after {
                std::thread::sleep(SCRIPT_STOP_INTERVAL);
            }
            if let Some(terminator) = &self.terminator {
                let stopping = std::time::Instant::now();
                while !thread.is_finished() {
                    if stopping.elapsed() >= after.leave_after {
                        tracing::warn!("a renderer thread asked to end left running");
                        // Its IO thread ends with it: both are left.
                        self.renderer_thread.take();
                        self.io_thread.take();
                        return false;
                    }
                    terminator.terminate();
                    std::thread::sleep(SCRIPT_STOP_INTERVAL);
                }
            }
        }
        let mut clean = true;
        for thread in [self.renderer_thread.take(), self.io_thread.take()]
            .into_iter()
            .flatten()
        {
            if thread.join().is_err() {
                tracing::error!("renderer-side thread panicked");
                clean = false;
            }
        }
        clean
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        // Not ended (no thread to end it on): a process is killed at once.
        if let Some((child, link)) = self.child.take() {
            end_child(child, &link, None);
        }
    }
}

/// What a frame's navigation commits with, whichever renderer it commits
/// in (Chromium's `CommitNavigationParams`): that is decided as it
/// commits, not as it starts, as the renderer may have gone meanwhile.
pub(crate) struct CommitParams {
    begin_id: Option<u64>,
    history: HistoryEntryParams,
    saved_history: Option<OriginBound<SavedHistoryState>>,
    /// When the navigation started (`NavigationRequest`'s
    /// `navigation_start`).
    navigation_start: ipc::TimeTicks,
    navigation_type: FrameLoadType,
    /// The main frame's page before may stay shown till it is drawn
    /// (`CommitNavigation`'s `paint_holding`).
    paint_holding: bool,
    /// The document's realm is cross-origin isolated
    /// (`CommitNavigation`'s `cross_origin_isolated`).
    cross_origin_isolated: bool,
    /// The document's realm is a secure context
    /// (`CommitNavigation`'s `is_secure_context`).
    is_secure_context: bool,
    /// The document's agent cluster is origin-keyed
    /// (`CommitNavigation`'s `origin_agent_cluster`).
    origin_agent_cluster: bool,
    /// What the document is sandboxed by: its frame's pending flags as the
    /// navigation started (Chromium's `commit_params_->frame_policy`).
    sandbox_flags: protocol::sandbox::SandboxFlags,
    /// Snapshotted container permissions policy (`<iframe allow>`) as the
    /// navigation started (Chromium's `commit_params_->frame_policy.container_policy`).
    container_policy: Vec<site::permissions_policy::ParsedDeclaration>,
    /// Browser-authoritative Permissions Policy serialized for `CommitNavigation`.
    permissions_policy: protocol::permissions_policy::WirePermissionsPolicy,
    /// The script engine the browser selected for this document.
    script_engine: ScriptEngineKind,
    /// The main frame's browsing context's name (`window.name`), for its new
    /// window in a renderer that may not know it.
    frame_name: Option<protocol::BoundedFrameName>,
    /// The browser started it (the address bar, automation: Chromium's
    /// browser-initiated navigations), not a page.
    browser_initiated: bool,
    /// Its opener policy, step by step, requires a browsing instance of
    /// its own (its `CrossOriginOpenerPolicyStatus`'s).
    opener_policy_swap: bool,
    /// The frame that asked for it, and its renderer: an `about:blank`
    /// that commits there has that frame's document's origin.
    initiator: Option<(RendererId, LocalFrameToken)>,
    /// The origin of the document that asked for it as the user acted on it.
    acted_on: Option<url::Origin>,
    /// The user acted on the page before, for this one too
    /// (`CommitNavigation`'s `user_activated`).
    user_activated: bool,
}

/// A navigation's document as it commits.
pub(crate) struct CommittedDocument {
    pub(crate) url: String,
    pub(crate) mime_type: String,
    pub(crate) charset: Option<String>,
    pub(crate) content_language: Option<String>,
    /// The body's first bytes, or all of it without a `body_pipe`.
    pub(crate) body: Bytes,
    /// The rest of the body, for one that came over the network.
    pub(crate) body_pipe: Option<ipc::data_pipe::Consumer>,
    /// What its load took; none for a page of the browser's own or an
    /// error page.
    pub(crate) loaded: Option<NavigationLoad>,
    /// Redirect chain followed before this document's response, summarized
    /// against the final committed origin inside `WebContents::commit`.
    pub(crate) redirects: RedirectChain,
    /// Why `url` didn't load, if this is the browser's error page for it: its
    /// `body` is made as it commits, for the frame it commits in.
    pub(crate) error_page: Option<NetError>,
    /// Its policy container: its response's (a top-level document's
    /// opener policy from a secure context's response,
    /// `net::cross_origin_opener_policy::of_response`; its embedder policy
    /// in a secure context), or the one it inherits (`about:blank`,
    /// `about:srcdoc`, a blob URL's); an empty one for an error page.
    pub(crate) policy_container: net::policy_container::PolicyContainer,
    /// Parsed `Origin-Agent-Cluster` header of the final HTTP response
    /// (`Absent` for local schemes, blobs, built-ins, and error pages).
    pub(crate) origin_agent_cluster_header: net::origin_agent_cluster::OriginAgentClusterValue,
    /// Combined `Permissions-Policy` HTTP response header value (`None` for
    /// local schemes, blobs, built-ins, error pages, or absent headers).
    pub(crate) permissions_policy_header: Option<String>,
    /// Committed `Document.referrer` string (empty when omitted).
    pub(crate) referrer: String,
    /// Request referrer policy used on the final hop (stored in session history
    /// for reloads and back/forward traversals).
    pub(crate) request_referrer_policy: protocol::network::ReferrerPolicy,
    /// Whether the final committed HTTP load used `POST`.
    pub(crate) is_post: bool,
    /// Serialized `POST` body for session-history replay when `is_post`.
    pub(crate) post_data: Option<protocol::network::PostData>,
    /// Serialized initiator origin paired with `post_data`.
    pub(crate) post_initiator: Option<String>,
    /// Whether the final response carried a verified
    /// `Activate-Storage-Access: load` header on an eligible iframe load.
    pub(crate) activate_storage_access_load: bool,
    /// Preserved origin for same-origin child-frame self-navigation Storage
    /// Access inheritance (`None` unless the frame already held Storage Access
    /// and stayed same-origin across every redirect hop).
    pub(crate) storage_access_inherit_origin: Option<url::Origin>,
    /// Embedded HTTP(S) credentials on the committed navigation URL (`None`
    /// for built-ins, error pages, or URLs without credentials).
    pub(crate) embedded_credentials: Option<EmbeddedCredentials>,
    /// Parsed `Reporting-Endpoints` from the final HTTP(S) response headers.
    pub(crate) reporting_endpoints: Vec<site::reporting::ReportingEndpoint>,
}

impl CommittedDocument {
    /// A page the browser made (`about:`): HTML, no load.
    pub(crate) fn page(url: String, markup: String) -> Self {
        Self {
            url,
            mime_type: "text/html".into(),
            charset: None,
            content_language: None,
            body: markup.into(),
            body_pipe: None,
            loaded: None,
            redirects: RedirectChain::default(),
            error_page: None,
            policy_container: net::policy_container::PolicyContainer::default(),
            origin_agent_cluster_header: net::origin_agent_cluster::OriginAgentClusterValue::Absent,
            permissions_policy_header: None,
            referrer: String::new(),
            request_referrer_policy: protocol::network::ReferrerPolicy::Default,
            is_post: false,
            post_data: None,
            post_initiator: None,
            activate_storage_access_load: false,
            storage_access_inherit_origin: None,
            embedded_credentials: None,
            reporting_endpoints: Vec::new(),
        }
    }

    /// The error page for `url`, which failed to load for `error`.
    pub(crate) fn error_page(url: String, error: NetError) -> Self {
        Self {
            error_page: Some(error),
            ..Self::page(url, String::new())
        }
    }

    /// Its origin, as its URL's (an error page's, opaque), and whether it
    /// may open local files: a local file (not an error page for one).
    pub(crate) fn origin(&self) -> crate::frame_tree::CommittedOrigin {
        if self.error_page.is_some() {
            return crate::frame_tree::CommittedOrigin::opaque();
        }
        crate::frame_tree::CommittedOrigin {
            origin: url::Url::parse(&self.url).map_or_else(
                |_| crate::frame_tree::CommittedOrigin::opaque().origin,
                |url| url.origin(),
            ),
            local: is_file_url(&self.url),
        }
    }
}

impl CommitParams {
    /// Whether the document's realm is cross-origin isolated, as the
    /// browser works it out as it commits.
    pub(crate) fn set_cross_origin_isolated(&mut self, cross_origin_isolated: bool) {
        self.cross_origin_isolated = cross_origin_isolated;
    }

    /// Whether the document's realm is a secure context, as the browser works
    /// it out as it commits (`PolicyContainer::is_web_secure_context`).
    pub(crate) fn set_is_secure_context(&mut self, is_secure_context: bool) {
        self.is_secure_context = is_secure_context;
    }

    /// Whether the document's agent cluster is origin-keyed, as the browser
    /// decided for its browsing instance as it commits.
    pub(crate) fn set_origin_agent_cluster(&mut self, origin_agent_cluster: bool) {
        self.origin_agent_cluster = origin_agent_cluster;
    }

    /// Whether the page before may stay shown till it is drawn, as the
    /// browser decided as it commits.
    pub(crate) fn set_paint_holding(&mut self, paint_holding: bool) {
        self.paint_holding = paint_holding;
    }

    /// It commits in another renderer than the one that asked for it,
    /// which hasn't the renderer's number for it.
    pub(crate) fn forget_begin_id(&mut self) {
        self.begin_id = None;
    }

    /// Navigation commit params (the renderer's `begin_id`, if it asked
    /// for it), to an entry with `history`.
    pub(crate) fn new(
        begin_id: Option<u64>,
        history: HistoryEntryParams,
        navigation_start: ipc::TimeTicks,
        navigation_type: FrameLoadType,
        sandbox_flags: protocol::sandbox::SandboxFlags,
    ) -> Self {
        Self {
            begin_id,
            history,
            saved_history: None,
            navigation_start,
            navigation_type,
            paint_holding: true,
            cross_origin_isolated: false,
            is_secure_context: false,
            origin_agent_cluster: true,
            sandbox_flags,
            container_policy: Vec::new(),
            permissions_policy: protocol::permissions_policy::WirePermissionsPolicy::default(),
            script_engine: ScriptEngineKind::JavaScript,
            frame_name: None,
            browser_initiated: false,
            opener_policy_swap: false,
            initiator: None,
            acted_on: None,
            user_activated: false,
        }
    }

    /// The params its error page commits with, in its place: the same
    /// entry, navigation and frame policy, but none of the entry's saved
    /// state (an error page's opaque origin isn't the one that saved it).
    /// What the commit works out by its document it works out again.
    pub(crate) fn for_error_page(&self) -> Self {
        let history = HistoryEntryParams {
            index: self.history.index,
            length: self.history.length,
            entries_heard: self.history.entries_heard,
            ..HistoryEntryParams::default()
        };
        let mut params = Self::new(
            self.begin_id,
            history,
            self.navigation_start,
            self.navigation_type,
            self.sandbox_flags,
        );
        params.container_policy.clone_from(&self.container_policy);
        params.frame_name.clone_from(&self.frame_name);
        params.browser_initiated = self.browser_initiated;
        params.opener_policy_swap = self.opener_policy_swap;
        params.initiator = self.initiator;
        params
    }

    /// Attaches origin-bound saved history state (`history.state`, resolved
    /// `Blob` / `File` entries, and scroll restoration mode) until commit
    /// filters it against the final authoritative committed origin.
    pub(crate) fn set_saved_history(&mut self, saved: Option<OriginBound<SavedHistoryState>>) {
        self.saved_history = saved;
    }

    /// Unwraps and applies `saved_history` onto `self.history` iff its
    /// authoring origin matches `origin`, returning any resolved blobs to
    /// export. On mismatch (cross-origin redirect, error page, newly sandboxed
    /// opaque origin), resets `history.state`, `history.blobs`,
    /// `manual_scroll_restoration`, and `scroll_offset` to defaults and
    /// returns `None`.
    pub(crate) fn apply_saved_history_for_origin(
        &mut self,
        origin: &url::Origin,
    ) -> Option<crate::storage_partition::ResolvedBlobs> {
        self.history.state = None;
        self.history.blobs.clear();
        self.history.manual_scroll_restoration = false;
        self.history.scroll_offset = None;
        let saved = self
            .saved_history
            .take()
            .and_then(|bound| bound.into_for_origin(origin))?;
        self.history.state = saved.state;
        self.history.manual_scroll_restoration = saved.manual_scroll_restoration;
        self.history.scroll_offset = saved.scroll_offset;
        saved.blobs
    }

    pub(crate) fn set_history_blobs_wire(&mut self, blobs: Vec<protocol::blob::SerializedBlob>) {
        self.history.blobs = protocol::BoundedHistoryBlobs::try_new(blobs).unwrap_or_default();
    }

    /// The frame that asked for it, in the renderer it is in.
    pub(crate) fn set_initiator(&mut self, renderer: RendererId, frame: LocalFrameToken) {
        self.initiator = Some((renderer, frame));
    }

    /// The origin of the document that asked for it, if the user had just
    /// acted on it.
    pub(crate) fn set_acted_on(&mut self, origin: Option<url::Origin>) {
        self.acted_on = origin;
    }

    pub(crate) fn acted_on(&self) -> Option<&url::Origin> {
        self.acted_on.as_ref()
    }

    /// Whether the user acted on the page before, for this one too, as the
    /// browser decided as it commits.
    pub(crate) fn set_user_activated(&mut self, activated: bool) {
        self.user_activated = activated;
    }

    pub(crate) fn user_activated(&self) -> bool {
        self.user_activated
    }

    /// The browser started it, not a page.
    pub(crate) fn set_browser_initiated(&mut self, browser_initiated: bool) {
        self.browser_initiated = browser_initiated;
    }

    /// Whether the browser started it.
    pub(crate) fn browser_initiated(&self) -> bool {
        self.browser_initiated
    }

    /// Whether its opener policy requires a browsing instance of its own,
    /// as its responses had it.
    pub(crate) fn set_opener_policy_swap(&mut self, swap: bool) {
        self.opener_policy_swap = swap;
    }

    /// Whether its opener policy requires a browsing instance of its own.
    pub(crate) fn opener_policy_swap(&self) -> bool {
        self.opener_policy_swap
    }

    /// How it came about.
    pub(crate) fn navigation_type(&self) -> FrameLoadType {
        self.navigation_type
    }

    /// The main frame's document: its browsing context is named `name`.
    pub(crate) fn set_frame_name(&mut self, name: protocol::BoundedFrameName) {
        self.frame_name = Some(name);
    }

    pub(crate) fn set_script_engine(&mut self, script_engine: ScriptEngineKind) {
        self.script_engine = script_engine;
    }

    /// What the document is sandboxed by.
    pub(crate) fn sandbox_flags(&self) -> protocol::sandbox::SandboxFlags {
        self.sandbox_flags
    }

    /// Combines additional sandbox restrictions (such as a response's or
    /// inherited policy container's CSP `sandbox` directive) into this
    /// navigation's commit flags without mutating the frame's persistent
    /// `pending_sandbox`.
    pub(crate) fn union_sandbox_flags(&mut self, flags: protocol::sandbox::SandboxFlags) {
        self.sandbox_flags = self.sandbox_flags | flags;
    }

    /// Snapshotted container permissions policy (`<iframe allow>`) for this navigation.
    pub(crate) fn set_container_policy(
        &mut self,
        container_policy: Vec<site::permissions_policy::ParsedDeclaration>,
    ) {
        self.container_policy = container_policy;
    }

    /// Snapshotted container permissions policy (`<iframe allow>`) for this navigation.
    pub(crate) fn container_policy(&self) -> &[site::permissions_policy::ParsedDeclaration] {
        &self.container_policy
    }

    /// Browser-authoritative Permissions Policy for `CommitNavigation`.
    pub(crate) fn set_permissions_policy(
        &mut self,
        permissions_policy: protocol::permissions_policy::WirePermissionsPolicy,
    ) {
        self.permissions_policy = permissions_policy;
    }

    /// Where its entry is in the session history as it commits, and how
    /// many entries there are then (Chromium's
    /// `UpdateHistoryParamsInCommitNavigationParams`, as `CommitNavigation`
    /// is sent): what changed since it started counts, if it is pending
    /// (`place`). `entries_heard`: of the renderer's own new entries, how
    /// many the browser has heard of by then.
    pub(crate) fn set_history_place(&mut self, place: Option<(u32, u32)>, entries_heard: u64) {
        if let Some((index, length)) = place {
            self.history.index = index;
            self.history.length = length;
        }
        self.history.entries_heard = entries_heard;
    }
}

/// Tells the renderer how the load of a document it was sent to commit
/// ended (`URLLoaderClient::OnComplete`), through the renderer it went to.
pub(crate) struct LoadCompleter {
    to_renderer: RendererSender,
    local_root: LocalFrameToken,
    frame: LocalFrameToken,
    navigation_id: u64,
}

impl LoadCompleter {
    pub(crate) fn complete(self, status: protocol::network::CompletionStatus) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_renderer.send(
            Some(self.local_root),
            RendererMsg::NavigationLoadCompleted {
                frame: self.frame,
                navigation_id: self.navigation_id,
                status,
            },
        );
    }
}

/// A load of a renderer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum LoadKey {
    /// A `FetchResource` of its main thread's or of its worker `worker`'s, by
    /// its request id (unique to whichever asked).
    Resource {
        worker: Option<WorkerToken>,
        request_id: u64,
    },
    /// A synchronous subresource load (`FetchResourceSync`) from the main
    /// thread, keyed independently of asynchronous `FetchResource` ids.
    SyncResource(u64),
    /// The main script of its dedicated worker (`DedicatedWorkerCreated`),
    /// its redirects followed here (Chromium's `WorkerScriptFetcher`).
    WorkerScript {
        worker: DedicatedWorkerToken,
        request_id: u64,
    },
}

impl LoadKey {
    /// The worker whose it is.
    fn worker(self) -> Option<WorkerToken> {
        match self {
            Self::Resource { worker, .. } => worker,
            Self::SyncResource(_) => None,
            Self::WorkerScript { worker, .. } => Some(WorkerToken::Dedicated(worker)),
        }
    }

    /// The renderer's number for it.
    fn request_id(self) -> u64 {
        match self {
            Self::Resource { request_id, .. }
            | Self::SyncResource(request_id)
            | Self::WorkerScript { request_id, .. } => request_id,
        }
    }

    /// What answers it once, or tells the thread that waits for it that it
    /// failed.
    fn responder(self, to_renderer: &RendererSender) -> Responder<RendererSender> {
        Responder::new(
            to_renderer.clone(),
            self.request_id(),
            RequestRoute {
                local_root: None,
                worker: self.worker(),
            },
        )
    }

    /// What tells the renderer of its response, `head`, and the pipe its
    /// body comes by, `body` (`collect`: for the renderer's IO thread to
    /// collect, the thread that asked taking the body whole; a sync load's
    /// and a worker's script's always are), with what a sync load
    /// `followed`.
    fn start(
        self,
        head: ResponseHead,
        body: ipc::data_pipe::Consumer,
        collect: bool,
        followed: Followed,
    ) -> RendererMsg {
        match self {
            Self::SyncResource(request_id) => RendererMsg::SyncResourceResponse {
                request_id,
                redirects: followed.redirects,
                violations: followed.violations,
                result: Ok(protocol::network::ResourceResponse {
                    head,
                    encoded_body_length: 0,
                    body: protocol::BigBuffer::default(),
                }),
                body_pipe: Some(body),
            },
            Self::WorkerScript { worker, request_id } => RendererMsg::DedicatedWorkerScript {
                request_id,
                worker,
                result: Ok(protocol::network::ResourceResponse {
                    head,
                    encoded_body_length: 0,
                    body: protocol::BigBuffer::default(),
                }),
                body_pipe: Some(body),
            },
            Self::Resource { worker, request_id } => RendererMsg::ResourceResponseHead {
                request_id,
                worker,
                head: Box::new(head),
                body_pipe: body,
                collect,
            },
        }
    }

    /// What tells the renderer it is over, all at once: with `result` and,
    /// for a sync load, what it `followed`.
    fn answer(self, followed: Followed, result: LoadResult) -> RendererMsg {
        match self {
            Self::Resource { worker, request_id } => RendererMsg::ResourceResponse {
                request_id,
                worker,
                result,
            },
            Self::SyncResource(request_id) => RendererMsg::SyncResourceResponse {
                request_id,
                redirects: followed.redirects,
                violations: followed.violations,
                result,
                body_pipe: None,
            },
            Self::WorkerScript { worker, request_id } => RendererMsg::DedicatedWorkerScript {
                request_id,
                worker,
                result,
                body_pipe: None,
            },
        }
    }
}

/// What a sync load's answer tells beside how it went: the redirects it
/// followed, and what their check found of its document's policies.
#[derive(Default)]
struct Followed {
    redirects: Vec<RedirectInfo>,
    violations: WireCspViolations,
}

/// A renderer's loads in flight, which the IO thread and the
/// `NetworkService` thread (telling of one as it goes, taking out one that
/// is over) share.
type Loads = Arc<Mutex<HashMap<LoadKey, HeldLoad>>>;

/// The most loads a renderer may have in flight (Chromium's
/// `kMaxOutstandingRequestsPerProcess`): one more fails at once, and the
/// renderer goes on. What the browser holds for each is what this bounds.
const MAX_LOADS_PER_RENDERER: usize = 2_700;

fn lock_loads(loads: &Loads) -> std::sync::MutexGuard<'_, HashMap<LoadKey, HeldLoad>> {
    loads.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The Content Security Policy of a document or a worker as one of its
/// requests was made, which the browser asks of the redirects it follows
/// itself: a sync XHR's, an `EventSource`'s, and a keepalive request's once
/// its client has gone, each script's connection (`connect-src`); and a
/// dedicated or a shared worker's script's, of its creator's (`worker-src`).
/// Chromium's renderer asks its document's as it follows a load's
/// (`ResourceLoader::WillFollowRedirect`), its browser a keepalive
/// request's whose renderer has gone (`KeepAliveURLLoader::
/// IsRedirectAllowedByCSP`); a worker's script's redirects it doesn't ask
/// of anything.
pub(crate) struct RedirectCsp {
    policies: Arc<[Policy]>,
    destination: site::csp::RequestDestination,
    /// The URL first asked for, which a violation names.
    asked: url::Url,
}

impl RedirectCsp {
    /// For a request for `url`, a `destination`'s, of a document or a
    /// worker whose policies are `policies`; none for one with none, or a
    /// URL that doesn't parse (`net` fails its load).
    pub(crate) fn new(
        policies: Arc<[Policy]>,
        destination: site::csp::RequestDestination,
        url: &str,
    ) -> Option<Self> {
        if policies.is_empty() {
            return None;
        }
        Some(Self {
            policies,
            destination,
            asked: url::Url::parse(url).ok()?,
        })
    }

    /// What `net` asks of each redirect: its violations given to `tell`,
    /// and the load ended as one the network refused if one of them
    /// refuses it (Chromium's `ERR_BLOCKED_BY_CSP`).
    pub(crate) fn check(
        self,
        mut tell: impl FnMut(Vec<Violation>) + Send + 'static,
    ) -> net::RedirectCheck {
        Box::new(move |next, pre_upgrade| {
            let violations = site::csp::violations_of_request_with_pre_upgrade(
                &self.policies,
                self.destination,
                &site::csp::FetchMetadata::default(),
                next,
                &self.asked,
                pre_upgrade,
                true,
            );
            let refused = violations.iter().any(Violation::blocks);
            if !violations.is_empty() {
                tell(violations);
            }
            if refused {
                return Err(NetError::new(NetErrorCode::BlockedByCsp, next.as_str()));
            }
            Ok(())
        })
    }
}

/// What tells the renderer of the violations a redirect of `load`
/// (request `request_id` of `worker`'s) found, as a part of the load.
fn tell_violations(
    loads: &Loads,
    load: LoadKey,
    request_id: u64,
    worker: Option<WorkerToken>,
) -> impl FnMut(Vec<Violation>) + Send + 'static {
    let loads = loads.clone();
    move |violations| {
        let violations = violations
            .iter()
            .filter_map(WireCspViolation::from_site)
            .collect();
        send_load_part(
            &loads,
            load,
            RendererMsg::ContentSecurityPolicyViolations {
                request_id,
                worker,
                violations: wire_violations(violations),
            },
        );
    }
}

/// `violations` for the wire, the latest ones past the bound (a sync
/// load's last redirect's are why it ended).
pub(crate) fn wire_violations(violations: Vec<WireCspViolation>) -> WireCspViolations {
    let past = violations.len().saturating_sub(site::csp::MAX_POLICIES);
    let kept: Vec<WireCspViolation> = violations.into_iter().skip(past).collect();
    WireCspViolations::try_new(kept).unwrap_or_default()
}

/// A load in flight, what tells the renderer of it, and what becomes of it
/// as its client goes (Chromium's `URLLoader`, which holds its
/// `URLLoaderClient` remote).
struct HeldLoad {
    /// None while the load starts.
    handle: Option<LoadHandle>,
    /// A keepalive request that follows redirects: it goes on, following
    /// them, when the renderer or the worker that asked has gone (one whose
    /// redirects script is to see or to refuse has no one to show them).
    outlives_client: bool,
    /// What tells the renderer of the load: taken out while a part of its
    /// answer goes, and as it is over.
    responder: Option<Responder<RendererSender>>,
    /// A sync load's redirect came before its handle: followed as the
    /// handle comes.
    follow_when_started: bool,
    /// Its response's head and body's pipe went, for the renderer to
    /// collect: the renderer's IO thread collects the body and waits for
    /// how the load ended, so a load stopped from here on tells it that it
    /// failed.
    body_started: bool,
    /// A sync load's: what its redirects' check found, which its answer
    /// tells.
    violations: Vec<WireCspViolation>,
    /// One that outlives its client: its document's policies, which its
    /// redirects are asked of once it has gone.
    redirect_csp: Option<RedirectCsp>,
}

impl HeldLoad {
    /// Its client has gone: stopped, or left to go on (its redirects asked
    /// of its document's policies, what they refuse told to no one, as in
    /// Chromium); either way no one is told.
    fn client_gone(mut self) {
        let outlives_client = self.outlives_client;
        let check = self
            .redirect_csp
            .take()
            .map(|csp| csp.check(|_: Vec<Violation>| {}));
        if let Some(handle) = self.forget() {
            if outlives_client {
                handle.detach(check);
            } else {
                handle.cancel();
            }
        }
    }

    /// The renderer stopped waiting for it: stopped, no one told.
    fn cancel(self) {
        if let Some(handle) = self.forget() {
            handle.cancel();
        }
    }

    /// Lets its responder go telling no one, unless its body started (see
    /// [`end_unanswered`]): its handle.
    fn forget(self) -> Option<LoadHandle> {
        if let Some(responder) = self.responder {
            end_unanswered(responder, self.body_started);
        }
        self.handle
    }
}

/// Lets the responder of a load no one waits for any more go. One whose
/// body started tells the renderer the load failed: the thread that asked
/// may have gone, but the renderer's IO thread collects the body, and the
/// pipe's end alone doesn't say the body is whole; without an end it would
/// keep what it collected until the channel is over. Any other tells no
/// one.
fn end_unanswered(responder: Responder<RendererSender>, body_started: bool) {
    if body_started {
        drop(responder);
    } else {
        responder.forget();
    }
}

/// Sends a part of load `load`'s answer (a redirect, its response's head,
/// its body's start) while the renderer waits for it. One the channel
/// refuses fails the load (its responder tells the renderer), which stops.
fn send_load_part(loads: &Loads, load: LoadKey, part: RendererMsg) {
    let starts_body = matches!(
        part,
        RendererMsg::ResourceResponseHead { collect: true, .. }
            | RendererMsg::SyncResourceResponse {
                body_pipe: Some(_),
                ..
            }
            | RendererMsg::DedicatedWorkerScript {
                body_pipe: Some(_),
                ..
            }
    );
    let responder = lock_loads(loads)
        .get_mut(&load)
        .and_then(|held| held.responder.take());
    // Sent unlocked: a response's head may be long to write.
    let Some(responder) = responder else {
        return;
    };
    let sent = responder.send_part(|_| part);
    part_sent(loads, load, sent, starts_body);
}

/// After a part of load `load`'s answer went (`starts_body`: its body's
/// start), its responder back, unless the load was cancelled as the part
/// went: [`end_unanswered`] then. One the channel refused fails the load
/// (its responder told the renderer), which stops.
fn part_sent(
    loads: &Loads,
    load: LoadKey,
    sent: Result<Responder<RendererSender>, SendError>,
    starts_body: bool,
) {
    let mut held = lock_loads(loads);
    match sent {
        Ok(responder) => match held.get_mut(&load) {
            Some(entry) => {
                entry.responder = Some(responder);
                entry.body_started |= starts_body;
            }
            None => {
                // Not with the loads locked: it may send.
                drop(held);
                end_unanswered(responder, starts_body);
            }
        },
        Err(_) => {
            if let Some(entry) = held.remove(&load) {
                drop(held);
                entry.cancel();
            }
        }
    }
}

/// Follows the redirect load `load` waits at: at once, or as its handle
/// comes, if it isn't in yet.
fn follow_redirect(loads: &Loads, load: LoadKey) {
    if let Some(held) = lock_loads(loads).get_mut(&load) {
        match &held.handle {
            Some(handle) => handle.follow_redirect(),
            None => held.follow_when_started = true,
        }
    }
}

/// Answers load `load` with `answer` (built from its id), if the renderer
/// still waits for it.
fn answer_load(loads: &Loads, load: LoadKey, answer: impl FnOnce(u64) -> RendererMsg) {
    let held = lock_loads(loads).remove(&load);
    if let Some(responder) = held.and_then(|held| held.responder) {
        responder.respond(answer);
    }
}

/// Held by a load's callbacks, which `net` holds: as it lets go of them
/// without telling how the load ended (its service gone, the load's task
/// lost), the load's responder goes, telling the renderer it failed. One
/// that ended, or that the renderer stopped waiting for, is out already.
struct LoadCallbacks {
    loads: Loads,
    load: LoadKey,
}

impl LoadCallbacks {
    fn answer(&self, followed: Followed, result: LoadResult) {
        answer_load(&self.loads, self.load, |_| {
            self.load.answer(followed, result)
        });
    }

    /// What the load's redirects' check found, taken for its answer.
    fn take_violations(&self) -> WireCspViolations {
        let found = lock_loads(&self.loads)
            .get_mut(&self.load)
            .map(|held| std::mem::take(&mut held.violations))
            .unwrap_or_default();
        wire_violations(found)
    }
}

impl Drop for LoadCallbacks {
    fn drop(&mut self) {
        let held = lock_loads(&self.loads).remove(&self.load);
        drop(held);
    }
}

/// What the browser does with one renderer's messages before any reaches
/// the UI thread (Chromium's `RenderProcessHostImpl::IOThreadHostImpl` and
/// the interfaces bound on the IO thread: the renderer's
/// `URLLoaderFactory`, its `BlobURLStore`, its frames'
/// `RestrictedCookieManager`s): it checks each against what the browser
/// gave the renderer, sends subresource requests, script's cookies and
/// storage changes straight to their services, and passes the rest on.
/// One way in, [`on_message`](Self::on_message): whatever reads the
/// renderer's channel (a thread's queue now, a process's pipe later) hands
/// each message here, and the checks are the same either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum IdbScopeKey {
    Document(u64),
    Worker(WorkerToken),
}

struct IoThreadHost {
    renderer_id: u64,
    network: NetworkContext,
    /// The contents other renderers' messages bring this one after them.
    relays: crate::relay_contents::RelayContents,
    blobs: ::blob_storage::BlobStorageContext,
    live_renderers: crate::storage_partition::LiveRendererGate,
    test_blobs: crate::storage_partition::TestBlobRegistry,
    resolved_post_bodies: crate::storage_partition::ResolvedPostBodies,
    resolved_blobs: crate::storage_partition::ResolvedBlobStore,
    web_tests: bool,
    dom_storage: crate::dom_storage::DomStorageContext,
    indexed_db: crate::indexed_db::IndexedDbHost,
    /// Browser-allocated IndexedDB `ClientId` per execution context scope
    /// (`(bound_loader, client_id)` for documents and `(0, client_id)` for
    /// workers), enforcing loader affinity and independent unload cleanup.
    idb_scopes: HashMap<IdbScopeKey, (u64, ::indexed_db::ClientId)>,
    to_renderer: RendererSender,
    /// The numbers of the browser's requests of the renderer (its host's).
    request_ids: Arc<RequestIds>,
    /// What answers the renderer's questions of the system's fonts, if it
    /// was given them.
    fonts: Option<&'static FontDataService>,
    file_access: Arc<AtomicBool>,
    /// Set as the channel closes for a queue past its limit
    /// ([`RenderProcessHost`]'s).
    queue_full: Arc<AtomicBool>,
    /// What the browser keeps for the renderer ([`RenderProcessHost`]'s).
    budget: RendererBudget,
    /// The loaders the browser gave the renderer's documents.
    loaders: Arc<Mutex<Loaders>>,
    /// Its frames' names on their way to the UI thread ([`RenderProcessHost`]'s).
    names: crate::name_changes::NameChanges,
    /// The router of the message pipes between renderers, which the
    /// renderer's port messages stop at (no hop to the UI thread).
    ports: crate::port_router::PortRouting,
    /// The partition's `BroadcastChannel` broker, handled directly on the IO
    /// thread without hopping through the UI thread.
    broadcast_channels: crate::broadcast_channel::BroadcastChannelService,
    /// What the renderer's sound goes to.
    audio: crate::AudioService,
    /// It asked for the channel for that, which it does once.
    audio_asked: bool,
    /// To the UI thread: a message, or why one was bad. Shared with the
    /// thread that reads the renderer's sound, which may find one bad too.
    forward: Arc<dyn Fn(Result<Routed<RendererHostMsg>, BadMessageReason>) + Send + Sync>,
    /// The renderer's loads still loading.
    loads: Loads,
    /// Per-renderer WebSocket host (`services/network/websocket.cc`).
    websockets: crate::websocket::WebSockets,
    /// Its workers, which may load (Chromium's `DedicatedWorkerHost`s, each
    /// with its own `LoaderParams`). Each worker's blob URLs are tracked by
    /// `(renderer_id, worker_token)` inside `BlobUrlRegistry`.
    workers: HashMap<WorkerToken, Worker>,
}

impl Drop for IoThreadHost {
    fn drop(&mut self) {
        self.websockets.abort_all();
    }
}

impl IoThreadHost {
    fn forward_on(&self, routed: Routed<RendererHostMsg>) {
        (self.forward)(Ok(routed));
    }

    /// Gives the renderer the channel its sound goes by, or says there is
    /// none to be had.
    fn open_audio_channel(&mut self) {
        if std::mem::replace(&mut self.audio_asked, true) {
            return (self.forward)(Err(BadMessageReason::SecondAudioChannel));
        }
        let answer = |end| {
            self.to_renderer
                .send(None, RendererMsg::AudioChannel { end })
        };
        let channel = self
            .audio
            .start()
            .then(|| self.to_renderer.second_channel());
        // The browser's end is served once the other is on its way: one that
        // couldn't be sent leaves nothing behind.
        if let Some((ours, theirs)) = channel.flatten() {
            match answer(Some(theirs)) {
                Ok(()) => {
                    let forward = Arc::clone(&self.forward);
                    return self.audio.connect(
                        RendererId(self.renderer_id),
                        ours,
                        Arc::clone(&self.budget.playing_sounds),
                        move |reason| forward(Err(reason)),
                    );
                }
                Err(SendError::Refused) => {}
                Err(SendError::Gone) => return,
            }
        }
        tracing::warn!(renderer = self.renderer_id, "no channel for its sound");
        match answer(None) {
            // It has gone, or the message is refused, which it is too short
            // to be.
            Ok(()) | Err(SendError::Gone | SendError::Refused) => {}
        }
    }

    /// The question `request_id` of the system's fonts, to the font
    /// thread, which answers the renderer; a bad one failed all the same,
    /// so the main thread waits no more.
    fn ask_fonts(&self, request_id: u64, request: FontRequest) {
        let responder = self.responder(request_id);
        let asked = match self.fonts {
            Some(fonts) => fonts.ask(responder, request),
            None => Err(BadMessageReason::FontRequest),
        };
        if let Err(reason) = asked {
            (self.forward)(Err(reason));
        }
    }

    /// What answers the renderer's main thread's request `request_id`
    /// once, or tells it the request failed.
    fn responder(&self, request_id: u64) -> Responder<RendererSender> {
        self.responder_of(request_id, None)
    }

    /// What answers request `request_id` of `worker`'s thread (the main
    /// thread's, if none) once, or tells that thread the request failed.
    fn responder_of(
        &self,
        request_id: u64,
        worker: Option<WorkerToken>,
    ) -> Responder<RendererSender> {
        Responder::new(
            self.to_renderer.clone(),
            request_id,
            RequestRoute {
                local_root: None,
                worker,
            },
        )
    }

    fn fetch(
        &self,
        load: LoadKey,
        blob_partition: &BlobPartition,
        request: ResourceRequest,
        options: net::LoadOptions,
        content_security_policies: Arc<[Policy]>,
    ) {
        fetch_for_renderer(
            &self.network,
            blob_partition,
            &self.file_access,
            &self.to_renderer,
            &self.loads,
            load,
            request,
            options,
            None,
            content_security_policies,
        );
    }

    fn resolve_wire_blobs_slice(
        &self,
        blobs: &[protocol::blob::SerializedBlob],
        resolved_token: Option<u64>,
    ) -> Result<Option<crate::storage_partition::ResolvedBlobs>, BadMessageReason> {
        if resolved_token.is_some() {
            return Err(BadMessageReason::InvalidBlobRequest);
        }
        if blobs.is_empty() {
            return Ok(None);
        }
        let resolved = crate::storage_partition::resolve_serialized_blobs(
            &self.blobs,
            ::blob_storage::RendererId(self.renderer_id),
            &self.budget.blobs,
            blobs,
        )
        .map_err(|_| BadMessageReason::InvalidBlobRequest)?;
        Ok(resolved)
    }

    fn resolve_wire_blobs(
        &self,
        blobs: &mut Vec<protocol::blob::SerializedBlob>,
        resolved_token: Option<u64>,
    ) -> Result<Option<crate::storage_partition::ResolvedBlobs>, BadMessageReason> {
        let resolved = self.resolve_wire_blobs_slice(blobs, resolved_token)?;
        blobs.clear();
        Ok(resolved)
    }

    /// The blobs `message` carries, taken out of it into the renderer's
    /// blob storage, once it is checked: with them still in it, as it
    /// came (their types, names and bytes count with its own).
    fn take_message_blobs(
        &self,
        message: &mut protocol::renderer::TransferableMessage,
    ) -> Result<Option<crate::storage_partition::ResolvedBlobs>, BadMessageReason> {
        // A token only this thread gives is a forged blob request first.
        if message.resolved_blobs_token.is_some() {
            return Err(BadMessageReason::InvalidBlobRequest);
        }
        if !message.check() {
            return Err(BadMessageReason::InvalidPortMessage);
        }
        self.resolve_wire_blobs(&mut message.message.blobs, None)
    }

    fn resolve_navigation_post_data(
        &self,
        url: &str,
        post: &mut protocol::network::PostData,
    ) -> Result<(), BadMessageReason> {
        if post.resolved_token.is_some() {
            return Err(BadMessageReason::InvalidPostData);
        }
        if !post.has_blob_parts() {
            return Ok(());
        }
        if !protocol::network::PostData::check_for_url(url, Some(post)) {
            return Err(BadMessageReason::InvalidPostData);
        }
        let resolved = crate::storage_partition::resolve_request_body_parts(
            &self.blobs,
            ::blob_storage::RendererId(self.renderer_id),
            &post.parts,
            protocol::network::MAX_FORM_POST_BODY_BYTES,
        )
        .map_err(|_| BadMessageReason::InvalidBlobRequest)?;
        let token = self.resolved_post_bodies.insert(self.renderer_id, resolved);
        post.resolved_token = Some(token);
        Ok(())
    }

    /// A message from the renderer.
    fn on_message(&mut self, routed: Routed<RendererHostMsg>) {
        // Each of the renderer's messages, as this thread takes it (the
        // first thread of the browser's to).
        let _span = trace_event::trace_event!("Receive", message = %Named(&routed.msg));
        let Routed { local_root, msg } = routed;
        let renderer = RendererId(self.renderer_id);
        let msg = match msg {
            RendererHostMsg::ExportPort { port, peer } => {
                return self.route_port(|router| router.export(renderer, port, peer));
            }
            RendererHostMsg::PostPortMessage { from, mut message } => {
                let resolved = match self.take_message_blobs(&mut message) {
                    Ok(resolved) => resolved,
                    Err(reason) => return (self.forward)(Err(reason)),
                };
                return self.route_port(|router| {
                    router.post_with_blobs(renderer, from, message, resolved)
                });
            }
            RendererHostMsg::ReleasePort { port } => {
                return self.route_port(|router| router.release(renderer, port));
            }
            RendererHostMsg::PortReleaseMessage { port, mut message } => {
                let resolved = match self.take_message_blobs(&mut message) {
                    Ok(resolved) => resolved,
                    Err(reason) => return (self.forward)(Err(reason)),
                };
                return self
                    .route_port(|router| router.give_back(renderer, port, message, resolved));
            }
            RendererHostMsg::PortReleaseDone { port } => {
                return self.route_port(|router| router.given_back(renderer, port));
            }
            RendererHostMsg::RequestAudioChannel => return self.open_audio_channel(),
            // Of whatever port: the request's number says what it answers.
            RendererHostMsg::PortLaneLeft {
                browser_request_id, ..
            } => {
                return self.route_port(|router| router.lane_left(renderer, browser_request_id));
            }
            // The renderer's failure of one of the browser's requests, of
            // whatever local root (one gone since too): to the thread that
            // keeps the request, which finds it by its number.
            RendererHostMsg::RequestFailed { id, owner, reason } => {
                tracing::debug!(
                    id,
                    ?owner,
                    ?reason,
                    "a renderer failed the browser's request"
                );
                return match owner {
                    RequestOwner::Ports => {
                        self.route_port(|router| router.request_failed(renderer, id));
                    }
                    RequestOwner::IndexedDb => {
                        self.indexed_db.request_failed(self.renderer_id, id);
                    }
                    RequestOwner::Ui => self.forward_on(Routed {
                        local_root: None,
                        msg: RendererHostMsg::RequestFailed { id, owner, reason },
                    }),
                };
            }
            RendererHostMsg::ClosePort { port } => {
                return self.route_port(|router| router.close(renderer, port));
            }
            msg => msg,
        };
        match msg {
            RendererHostMsg::FetchResource {
                request_id,
                worker,
                loader,
                request,
            } => {
                self.handle_fetch_resource(
                    LoadKey::Resource { worker, request_id },
                    worker,
                    loader,
                    request,
                );
            }
            RendererHostMsg::FetchResourceSync {
                request_id,
                loader,
                mut request,
            } => {
                // Synchronous loads never stream or outlive their caller.
                request.stream_response = false;
                request.keepalive = false;
                self.handle_fetch_resource(
                    LoadKey::SyncResource(request_id),
                    None,
                    loader,
                    request,
                );
            }
            RendererHostMsg::DedicatedWorkerCreated {
                request_id,
                worker,
                parent_worker,
                loader,
                mut request,
            } => {
                let token = WorkerToken::Dedicated(worker);
                let load = LoadKey::WorkerScript { worker, request_id };
                if self.workers.contains_key(&token) {
                    (self.forward)(Err(BadMessageReason::WorkerTokenInUse));
                    return;
                }
                let checked = {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    check_worker_create(
                        self.renderer_id,
                        &loaders,
                        &self.workers,
                        parent_worker,
                        loader,
                        &request,
                    )
                };
                match checked {
                    Ok(None) => {
                        let denied = Err(NetError::new(NetErrorCode::AccessDenied, request.url));
                        load.responder(&self.to_renderer)
                            .respond(|_| load.answer(Followed::default(), denied));
                    }
                    Ok(Some(created)) => {
                        if blocks_embedded_credentials(
                            request.destination,
                            &request.url,
                            (!created.owner_opaque)
                                .then_some(created.owner_params.top_level_credentials.as_ref())
                                .flatten(),
                        ) {
                            let blocked = Err(NetError::new(
                                NetErrorCode::BlockedByClient,
                                "embedded credentials in subresource URL",
                            ));
                            load.responder(&self.to_renderer)
                                .respond(|_| load.answer(Followed::default(), blocked));
                            return;
                        }
                        let is_data_url = request
                            .url
                            .get(..5)
                            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
                        // A `data:` URL's worker is of an opaque origin
                        // (HTML's "set up a worker environment settings
                        // object"), and so is one created by an opaque context
                        // or with an opaque initiator.
                        let opaque = is_data_url
                            || created.owner_opaque
                            || !created.owner_params.origin.is_tuple()
                            || request.initiator.as_deref() == Some("null");
                        let blob_opaque_owner = if is_data_url {
                            Some(token)
                        } else {
                            created.parent_blob_opaque_owner
                        };
                        request.trusted = Some(created.trusted);
                        request.referrer = None;
                        if created
                            .owner_params
                            .policy_container
                            .insecure_requests_policy
                            .upgrades_insecure_requests()
                        {
                            request.upgrade_if_insecure = true;
                        }
                        // A worker's script is fetched with no body
                        // (Chromium's browser makes that request itself):
                        // one a renderer sent isn't kept for the load, nor
                        // the bytes it holds in the renderer.
                        request.body = None;
                        let known = Worker::for_child(
                            token,
                            loader,
                            &created.owner_params,
                            opaque,
                            is_data_url,
                            blob_opaque_owner,
                        );
                        let child_partition = known.blob_partition(self.renderer_id);
                        self.loaders
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .worker_partitions
                            .insert(token, (child_partition, blob_opaque_owner));
                        let blob_maker = is_blob_url(&request.url)
                            .then(|| self.network.blob_url_policy_container(&request.url));
                        let owner_reporting = Some(WorkerOwnerReporting {
                            network: self.network.clone(),
                            reporting_source: created.owner_params.reporting_source,
                            context_url: created.owner_params.document_url.clone(),
                            to_renderer: self.to_renderer.clone(),
                            target: created.owner_params.reporting_target,
                        });
                        let check = WorkerScriptCheck {
                            blob_maker,
                            owner: created.owner_params.policy_container.clone(),
                            embedder_policy: known.embedder_policy.clone(),
                            referrer_policy: known.referrer_policy.clone(),
                            content_security_policies: known.content_security_policies.clone(),
                            is_web_secure_context: known.is_web_secure_context.clone(),
                            prohibits_mixed_security_contexts: known
                                .prohibits_mixed_security_contexts
                                .clone(),
                            insecure_requests_policy: known.insecure_requests_policy.clone(),
                            script_url: known.script_url.clone(),
                            reporting: Some(WorkerReportingRegistration {
                                network: self.network.clone(),
                                storage_key: known.params.storage_key.clone(),
                                origin: known.params.origin.clone(),
                                trusted: known.params.trusted.clone(),
                                opaque: known.opaque,
                                reporting_source: known.reporting_source.clone(),
                            }),
                            owner_reporting,
                        };
                        self.workers.insert(token, known);
                        fetch_for_renderer(
                            &self.network,
                            &created.creator_blob_partition,
                            &self.file_access,
                            &self.to_renderer,
                            &self.loads,
                            load,
                            request,
                            net::LoadOptions {
                                upload_body: None,
                                client_hints: created.client_hints,
                                top_frame: Some(created.owner_params.top_frame),
                                redirect_check: None,
                                external_redirects: None,
                                coep_reporting: None,
                                prohibits_mixed_security_contexts: created
                                    .owner_params
                                    .policy_container
                                    .prohibits_mixed_security_contexts,
                                insecure_requests_policy: created
                                    .owner_params
                                    .policy_container
                                    .insecure_requests_policy,
                                upgrade_insecure_navigations: Arc::from([]),
                                media_urls: None,
                            },
                            Some(check),
                            Arc::clone(
                                &created
                                    .owner_params
                                    .policy_container
                                    .content_security_policies,
                            ),
                        );
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            // Its loads close with it.
            RendererHostMsg::DedicatedWorkerGone { worker } => {
                let token = WorkerToken::Dedicated(worker);
                let removed = self.workers.remove(&token);
                if let Some(source_id) = removed.as_ref().and_then(Worker::reporting_source) {
                    self.network.destroy_reporting_source(source_id);
                }
                let removed_loader = removed.map_or(0, |known| known.creator_loader);
                // Revoked, as a revoke of each: for loads here, for
                // navigations on the UI thread (which looks up `token` in
                // `Loaders::worker_partitions`).
                for url in self
                    .network
                    .revoke_blob_urls_of_worker(self.renderer_id, token)
                {
                    if let Ok(url) = protocol::BoundedUrl::try_new(url) {
                        self.forward_on(Routed {
                            local_root: None,
                            msg: RendererHostMsg::RevokeBlobUrl {
                                worker: Some(token),
                                loader: removed_loader,
                                url,
                            },
                        });
                    }
                }
                if let Some((_, client)) = self.idb_scopes.remove(&IdbScopeKey::Worker(token)) {
                    self.indexed_db.forget_client(client);
                }
                cancel_worker_loads(&self.loads, token);
                self.websockets.abort_worker(token);
                self.broadcast_channels
                    .forget_worker(self.renderer_id, token);
                // After its revokes: the UI thread forgets them, then its
                // partition (nothing of it comes from here after this).
                self.forward_on(Routed {
                    local_root: None,
                    msg: RendererHostMsg::DedicatedWorkerGone { worker },
                });
            }
            RendererHostMsg::SharedWorkerScriptFailed { worker }
            | RendererHostMsg::SharedWorkerGone { worker } => {
                let token = WorkerToken::Shared(worker);
                let removed = self
                    .loaders
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .shared_workers
                    .remove(&worker);
                if let Some(source_id) = removed.and_then(|known| known.reporting_source()) {
                    self.network.destroy_reporting_source(source_id);
                }
                for url in self
                    .network
                    .revoke_blob_urls_of_worker(self.renderer_id, token)
                {
                    if let Ok(url) = protocol::BoundedUrl::try_new(url) {
                        self.forward_on(Routed {
                            local_root: None,
                            msg: RendererHostMsg::RevokeBlobUrl {
                                worker: Some(token),
                                loader: 0,
                                url,
                            },
                        });
                    }
                }
                self.idb_scopes.remove(&IdbScopeKey::Worker(token));
                self.indexed_db
                    .forget_shared_worker(self.renderer_id, worker);
                cancel_worker_loads(&self.loads, token);
                self.websockets.abort_worker(token);
                self.broadcast_channels
                    .forget_worker(self.renderer_id, token);
                self.forward_on(Routed { local_root, msg });
            }
            RendererHostMsg::QueueReport {
                worker,
                loader,
                report,
            } => {
                let authorized = {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(worker_token) = worker {
                        match lookup_worker(&loaders, &self.workers, worker_token) {
                            None => {
                                if loader != 0 && !loaders.params.contains_key(&loader) {
                                    Err(BadMessageReason::UnknownLoader)
                                } else {
                                    Ok(None)
                                }
                            }
                            Some(known) => {
                                if known.creator_loader != loader {
                                    Err(BadMessageReason::WorkerLoaderMismatch)
                                } else {
                                    Ok(Some((
                                        known.reporting_source(),
                                        known.params.origin.clone(),
                                        known.opaque || !known.params.origin.is_tuple(),
                                    )))
                                }
                            }
                        }
                    } else if let Some(params) = loaders.params.get(&loader) {
                        Ok(Some((
                            params.reporting_source,
                            params.origin.clone(),
                            !params.origin.is_tuple(),
                        )))
                    } else {
                        Err(BadMessageReason::UnknownLoader)
                    }
                };
                match authorized {
                    Ok(Some((Some(source_id), origin, opaque))) => {
                        if let Some(queued) =
                            crate::renderer_claim::verify_queued_report(report, &origin, opaque)
                        {
                            self.network.queue_report(source_id, queued);
                        }
                    }
                    Ok(Some((None, _, _)) | None) => {}
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            // Here, before any load that comes after it on
            // the channel (Chromium's `BlobURLStore` is a
            // pipe of its own, its messages kept in order
            // with the loads by an associated interface).
            RendererHostMsg::RegisterBlobUrl {
                worker,
                loader,
                url,
                mime_type,
                data,
            } => {
                let checked = check_blob_url(
                    self.renderer_id,
                    &self.loaders.lock().unwrap_or_else(PoisonError::into_inner),
                    &self.workers,
                    worker,
                    loader,
                    &url,
                );
                match checked {
                    // A worker gone: nothing.
                    Ok(None) => {}
                    Ok(Some((policy_container, partition))) => {
                        let content = match data {
                            protocol::blob::BlobUrlData::Getter(getter) => {
                                let registered = self.register_pulled_blob_url(
                                    worker,
                                    partition,
                                    &url,
                                    mime_type,
                                    getter,
                                    policy_container,
                                );
                                if registered.is_err() {
                                    (self.forward)(Err(BadMessageReason::BlobUrlTaken));
                                }
                                return;
                            }
                            protocol::blob::BlobUrlData::Blob { id, offset, len } => {
                                let rid = ::blob_storage::RendererId(self.renderer_id);
                                self.blobs.acquire_from_renderer(rid, id).map_or(
                                    Err(BadMessageReason::InvalidBlobRequest),
                                    |lease| {
                                        if lease.broken_error().is_some() {
                                            return Ok(net::BlobContent::Broken);
                                        }
                                        if offset
                                            .checked_add(len)
                                            .is_some_and(|end| end <= lease.len())
                                        {
                                            let source =
                                                crate::storage_partition::blob_source_from_lease(
                                                    &self.blobs,
                                                    lease,
                                                );
                                            Ok(net::BlobContent::Source {
                                                source,
                                                offset,
                                                len,
                                            })
                                        } else {
                                            Err(BadMessageReason::InvalidBlobRequest)
                                        }
                                    },
                                )
                            }
                            protocol::blob::BlobUrlData::Broken => Ok(net::BlobContent::Broken),
                        };
                        match content {
                            Ok(content) => {
                                let registered = self.network.register_blob_url_content(
                                    self.renderer_id,
                                    worker,
                                    partition,
                                    &url,
                                    mime_type,
                                    content,
                                    policy_container,
                                );
                                if registered.is_err() {
                                    (self.forward)(Err(BadMessageReason::BlobUrlTaken));
                                }
                            }
                            Err(reason) => (self.forward)(Err(reason)),
                        }
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            // For loads here; the UI thread forgets it after
            // the navigations asked for before.
            RendererHostMsg::RevokeBlobUrl {
                worker,
                loader,
                url,
            } => {
                let checked = check_blob_revoke(
                    self.renderer_id,
                    &self.loaders.lock().unwrap_or_else(PoisonError::into_inner),
                    &self.workers,
                    worker,
                    loader,
                    &url,
                );
                match checked {
                    Ok(None) => {}
                    Ok(Some(partition)) => {
                        self.network.revoke_blob_url(&partition, &url);
                        self.forward_on(Routed {
                            local_root: None,
                            msg: RendererHostMsg::RevokeBlobUrl {
                                worker,
                                loader,
                                url,
                            },
                        });
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            // To the storage thread at once: after the
            // answer that gave the renderer the area (the
            // UI thread's), before any open after it.
            RendererHostMsg::ChangeStorage {
                area,
                change,
                source,
                url,
            } => {
                self.dom_storage
                    .change(self.renderer_id, area, change, source, url);
            }
            RendererHostMsg::ForgetStorageAreas => {
                self.dom_storage.forget(self.renderer_id);
                self.idb_scopes.clear();
                self.indexed_db.forget_renderer(self.renderer_id);
                self.websockets.abort_all();
                self.broadcast_channels.forget_renderer(self.renderer_id);
            }
            RendererHostMsg::IndexedDb(request) => self.handle_indexed_db(request),
            RendererHostMsg::EstimateStorage {
                request_id,
                loader,
                worker,
            } => self.estimate_storage(request_id, loader, worker),
            RendererHostMsg::Blob(request) => self.handle_blob(request),
            RendererHostMsg::WebSocket(request) => self.handle_websocket(request),
            RendererHostMsg::BroadcastChannel(request) => self.handle_broadcast_channel(request),
            // Script's cookies, to the network service at
            // once, in order (the frame's
            // `RestrictedCookieManager`); a bad one answered
            // all the same, so the main thread waits no more.
            RendererHostMsg::GetCookies {
                loader,
                url,
                request_id,
            } => {
                let checked = check_cookie_access(
                    &self.loaders.lock().unwrap_or_else(PoisonError::into_inner),
                    loader,
                    &url,
                );
                // Dropped uncalled (a bad request, or the network service
                // letting it go), its responder tells the call it failed.
                let responder = self.responder(request_id);
                let done = move |cookies| {
                    responder.respond(|request_id| RendererMsg::Cookies {
                        request_id,
                        cookies,
                    });
                };
                match checked {
                    Ok((url, trusted)) => {
                        self.network.get_cookies_for_script(url, trusted, done);
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            RendererHostMsg::SetCookie { loader, url, line } => {
                let checked = check_cookie_access(
                    &self.loaders.lock().unwrap_or_else(PoisonError::into_inner),
                    loader,
                    &url,
                );
                match checked {
                    Ok((url, trusted)) => {
                        self.network.set_cookie_from_script(url, trusted, line);
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            RendererHostMsg::CookiesEnabled {
                loader,
                url,
                request_id,
            } => {
                let checked = check_cookie_access(
                    &self.loaders.lock().unwrap_or_else(PoisonError::into_inner),
                    loader,
                    &url,
                );
                let responder = self.responder(request_id);
                let done = move |enabled| {
                    responder.respond(|request_id| RendererMsg::CookiesEnabled {
                        request_id,
                        enabled,
                    });
                };
                match checked {
                    Ok((url, trusted)) => {
                        self.network.cookies_enabled_for(url, trusted, done);
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            RendererHostMsg::GetFontFamily { family, request_id } => {
                self.ask_fonts(request_id, FontRequest::Family { family });
            }
            RendererHostMsg::GetFontFallback {
                script,
                language,
                request_id,
            } => {
                self.ask_fonts(request_id, FontRequest::Fallback { script, language });
            }
            RendererHostMsg::GetFontFiles { files, request_id } => {
                self.ask_fonts(request_id, FontRequest::Files { files });
            }
            RendererHostMsg::GetFontUniqueName { name, request_id } => {
                self.ask_fonts(request_id, FontRequest::UniqueName { name });
            }
            RendererHostMsg::FollowRedirect { request_id, worker } => {
                if let Some(handle) = lock_loads(&self.loads)
                    .get(&LoadKey::Resource { worker, request_id })
                    .and_then(|load| load.handle.as_ref())
                {
                    handle.follow_redirect();
                }
            }
            RendererHostMsg::CancelResource {
                request_id,
                worker,
                client_gone,
            } => {
                let load =
                    lock_loads(&self.loads).remove(&LoadKey::Resource { worker, request_id });
                match load {
                    Some(load) if client_gone => load.client_gone(),
                    Some(load) => load.cancel(),
                    None => {}
                }
            }
            RendererHostMsg::CancelSyncResource { request_id } => {
                let load = lock_loads(&self.loads).remove(&LoadKey::SyncResource(request_id));
                if let Some(load) = load {
                    load.cancel();
                }
            }
            mut msg @ (RendererHostMsg::BeginNavigation { .. }
            | RendererHostMsg::CreateNewWindow { .. }) => {
                let resolved = match &mut msg {
                    RendererHostMsg::BeginNavigation {
                        kind:
                            protocol::renderer::BeginNavigationKind::To {
                                url,
                                post_data: Some(post),
                                ..
                            },
                        ..
                    }
                    | RendererHostMsg::CreateNewWindow {
                        url,
                        post_data: Some(post),
                        ..
                    } => self.resolve_navigation_post_data(url, post),
                    _ => Ok(()),
                };
                match resolved {
                    Ok(()) => self.forward_on(Routed { local_root, msg }),
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            RendererHostMsg::RouteMessageEvent {
                source,
                source_origin,
                target,
                target_origin,
                mut message,
            } => match self.take_message_blobs(&mut message) {
                Ok(Some(resolved)) => {
                    let token = self.resolved_blobs.insert(self.renderer_id, resolved);
                    message.resolved_blobs_token = Some(token);
                    self.forward_on(Routed {
                        local_root,
                        msg: RendererHostMsg::RouteMessageEvent {
                            source,
                            source_origin,
                            target,
                            target_origin,
                            message,
                        },
                    });
                }
                Ok(None) => self.forward_on(Routed {
                    local_root,
                    msg: RendererHostMsg::RouteMessageEvent {
                        source,
                        source_origin,
                        target,
                        target_origin,
                        message,
                    },
                }),
                Err(reason) => (self.forward)(Err(reason)),
            },
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url,
                replace,
                state,
                mut blobs,
                mut resolved_blobs_token,
                navigation_id,
            } => {
                if !blobs.is_empty() && (state.is_none() || navigation_id.is_some()) {
                    return (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                }
                match self.resolve_wire_blobs_slice(blobs.as_slice(), resolved_blobs_token) {
                    Ok(Some(resolved)) => {
                        blobs.clear();
                        resolved_blobs_token =
                            Some(self.resolved_blobs.insert(self.renderer_id, resolved));
                        self.forward_on(Routed {
                            local_root,
                            msg: RendererHostMsg::DidCommitSameDocumentNavigation {
                                frame,
                                url,
                                replace,
                                state,
                                blobs,
                                resolved_blobs_token,
                                navigation_id,
                            },
                        });
                    }
                    Ok(None) => {
                        blobs.clear();
                        self.forward_on(Routed {
                            local_root,
                            msg: RendererHostMsg::DidCommitSameDocumentNavigation {
                                frame,
                                url,
                                replace,
                                state,
                                blobs,
                                resolved_blobs_token,
                                navigation_id,
                            },
                        });
                    }
                    Err(reason) => (self.forward)(Err(reason)),
                }
            }
            // Only the newest name of a frame waits for the UI thread.
            RendererHostMsg::DidChangeName { frame, name } => {
                if let Some(name) = self.names.arrived(frame, name) {
                    self.forward_on(Routed {
                        local_root,
                        msg: RendererHostMsg::DidChangeName { frame, name },
                    });
                }
            }
            msg => self.forward_on(Routed { local_root, msg }),
        }
    }

    /// `url`'s blob, which the renderer keeps and `getter` reaches: pulled
    /// once, now, into the blob storage (Chromium's blob registry pulls a
    /// renderer's blob as it is made), charged first to the renderer's blob
    /// budget and to its partition's, so that the browser never holds more
    /// of it than they allow; past either, a broken blob, not pulled. Its
    /// loads wait for it, and then read the blob storage, not the renderer.
    fn register_pulled_blob_url(
        &self,
        worker: Option<WorkerToken>,
        partition: net::BlobPartition,
        url: &str,
        mime_type: String,
        getter: ipc::getter::Getter,
        policy_container: net::policy_container::PolicyContainer,
    ) -> Result<(), net::BlobUrlTaken> {
        let len = getter.len();
        let reserved = (len > 0)
            .then(|| self.blobs.reserve_bytes_for(len, &self.budget.blobs))
            .transpose();
        let reservation = match reserved {
            Ok(Some(reservation)) => reservation,
            Ok(None) => {
                return self.network.register_blob_url_content(
                    self.renderer_id,
                    worker,
                    partition,
                    url,
                    mime_type,
                    net::BlobContent::Bytes(bytes::Bytes::new()),
                    policy_container,
                );
            }
            Err(_) => {
                return self.network.register_blob_url_content(
                    self.renderer_id,
                    worker,
                    partition,
                    url,
                    mime_type,
                    net::BlobContent::Broken,
                    policy_container,
                );
            }
        };
        let blobs = self.blobs.clone();
        // On the `NetworkService` thread, where the URL's loads wait.
        let pull = async move {
            let lease = match getter.read(0, len) {
                Ok(consumer) => reservation.fill_from(consumer).await.ok(),
                Err(_) => None,
            };
            lease.map_or(net::BlobContent::Broken, |lease| net::BlobContent::Source {
                source: crate::storage_partition::blob_source_from_lease(&blobs, lease),
                offset: 0,
                len,
            })
        };
        self.network.register_blob_url_pulled(
            self.renderer_id,
            worker,
            partition,
            url,
            mime_type,
            pull,
            policy_container,
        )
    }

    /// Validates and starts either an asynchronous `FetchResource` or a
    /// main-thread synchronous `FetchResourceSync`, always replying with an
    /// access-denied error on rejection so sync callers never block forever.
    fn handle_fetch_resource(
        &self,
        load: LoadKey,
        worker: Option<WorkerToken>,
        loader: u64,
        mut request: ResourceRequest,
    ) {
        let streaming = request.stream_response;
        let reply_error = |err: NetError| {
            answer_at_once(load.responder(&self.to_renderer), load, streaming, err);
        };
        let (checked, media_urls) = {
            let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
            let checked = check_request(
                self.renderer_id,
                &loaders,
                &self.workers,
                worker,
                loader,
                &request,
            );
            let media_urls = worker
                .is_none()
                .then(|| loaders.media_urls.get(&loader).cloned())
                .flatten();
            (checked, media_urls)
        };
        let checked = match checked {
            Ok(checked) => checked,
            Err(reason) => {
                reply_error(NetError::new(NetErrorCode::AccessDenied, request.url));
                (self.forward)(Err(reason));
                return;
            }
        };
        let Some(checked) = checked else {
            // One it didn't make, or gone.
            reply_error(NetError::new(NetErrorCode::AccessDenied, request.url));
            return;
        };
        if blocks_embedded_credentials(
            request.destination,
            &request.url,
            checked.top_level_credentials.as_ref(),
        ) {
            reply_error(NetError::new(
                NetErrorCode::BlockedByClient,
                "embedded credentials in subresource URL",
            ));
            return;
        }
        let upload_body = if let Some(body) = request.body.take() {
            match crate::storage_partition::resolve_request_body(
                &self.blobs,
                ::blob_storage::RendererId(self.renderer_id),
                &body,
            ) {
                Ok(Ok(upload)) => Some(upload),
                Ok(Err(())) => {
                    reply_error(NetError::new(
                        NetErrorCode::Failed,
                        format!("{}: blob upload is unreadable", request.url),
                    ));
                    return;
                }
                Err(_) => {
                    reply_error(NetError::new(NetErrorCode::AccessDenied, request.url));
                    (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                    return;
                }
            }
        } else {
            None
        };
        request.trusted = Some(checked.trusted);
        request.referrer = None;
        if checked
            .insecure_requests_policy
            .upgrades_insecure_requests()
        {
            request.upgrade_if_insecure = true;
        }
        let coep_reporting = checked
            .coep_reporting
            .map(|spec| Box::new(spec.into_net_context(&self.to_renderer)));
        self.fetch(
            load,
            &checked.blob_partition,
            request,
            net::LoadOptions {
                upload_body,
                client_hints: checked.client_hints,
                top_frame: Some(checked.top_frame),
                redirect_check: None,
                external_redirects: None,
                coep_reporting,
                prohibits_mixed_security_contexts: checked.prohibits_mixed_security_contexts,
                insecure_requests_policy: checked.insecure_requests_policy,
                upgrade_insecure_navigations: Arc::from([]),
                media_urls,
            },
            checked.content_security_policies,
        );
    }

    /// The renderer's channel closed (Chromium's `OnChannelError`): its
    /// loads go with it (its `URLLoader`s close), and its blob URLs.
    /// What the renderer asks of the port router: done, or the renderer
    /// ended for it.
    fn route_port(
        &self,
        call: impl FnOnce(&mut crate::port_router::PortRouter) -> Vec<crate::port_router::Action>,
    ) {
        if !self.ports.route(call) {
            (self.forward)(Err(BadMessageReason::InvalidPortMessage));
        }
    }

    fn handle_indexed_db(&mut self, request: protocol::indexed_db::IdbHostRequest) {
        use protocol::indexed_db::{IdbHostRequest, IdbSource};

        let source = match &request {
            IdbHostRequest::ForgetScope { scope_id } => {
                if let Some((_, client)) = self.idb_scopes.remove(&IdbScopeKey::Document(*scope_id))
                {
                    self.indexed_db.forget_client(client);
                }
                return;
            }
            IdbHostRequest::AckResults { bytes } => {
                self.indexed_db.ack_results(self.renderer_id, *bytes);
                return;
            }
            IdbHostRequest::Databases { source, .. }
            | IdbHostRequest::Open { source, .. }
            | IdbHostRequest::DeleteDatabase { source, .. }
            | IdbHostRequest::AckVersionChange { source, .. }
            | IdbHostRequest::CloseConnection { source, .. }
            | IdbHostRequest::BeginTransaction { source, .. }
            | IdbHostRequest::SubmitOp { source, .. }
            | IdbHostRequest::CommitTransaction { source, .. }
            | IdbHostRequest::AbortTransaction { source, .. } => *source,
        };

        let (scope_key, expected_loader, worker, scope_id) = match source {
            IdbSource::Document { loader, scope_id } => {
                (IdbScopeKey::Document(scope_id), loader, None, scope_id)
            }
            IdbSource::Worker(token) => (IdbScopeKey::Worker(token), 0, Some(token), 0),
        };
        // Dropped unanswered (a bad request), it tells the context that
        // asked that its request failed.
        let answer =
            crate::indexed_db::IdbAnswer::of(&request, worker, scope_id, &self.to_renderer);

        let storage_key = {
            let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
            match source {
                IdbSource::Document { loader, .. } => {
                    loaders.params.get(&loader).map(|p| p.storage_key.clone())
                }
                IdbSource::Worker(token) => lookup_worker(&loaders, &self.workers, token)
                    .map(|w| w.params.storage_key.clone()),
            }
        };

        let Some(storage_key) = storage_key else {
            if let Some(WorkerToken::Shared(_)) = worker {
                self.idb_scopes.remove(&scope_key);
            }
            crate::indexed_db::IndexedDbHost::abort_stale_request(&request, answer);
            return;
        };

        let client = if let Some(&(bound_loader, existing)) = self.idb_scopes.get(&scope_key) {
            if matches!(source, IdbSource::Document { .. }) && bound_loader != expected_loader {
                (self.forward)(Err(BadMessageReason::IndexedDbLoaderMismatch));
                return;
            }
            existing
        } else {
            let Some(fresh) = self.indexed_db.register_client(
                self.renderer_id,
                worker,
                scope_id,
                self.to_renderer.clone(),
                self.request_ids.clone(),
            ) else {
                crate::indexed_db::IndexedDbHost::abort_stale_request(&request, answer);
                return;
            };
            self.idb_scopes.insert(scope_key, (expected_loader, fresh));
            fresh
        };

        let mut decoded_op = match crate::indexed_db::decode_submit_op(&request) {
            Ok(op) => op,
            Err(_) => {
                (self.forward)(Err(BadMessageReason::InvalidIndexedDbRequest));
                return;
            }
        };

        let staged_blobs = match crate::indexed_db::resolve_write_blobs(
            &self.blobs,
            ::blob_storage::RendererId(self.renderer_id),
            decoded_op.as_mut(),
        ) {
            Ok(staged) => staged,
            Err(_) => {
                (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                return;
            }
        };

        self.indexed_db.dispatch(
            client,
            self.renderer_id,
            storage_key,
            request,
            decoded_op,
            staged_blobs,
            answer,
        );
    }

    /// Answers what the site of the document of `loader`, or of its
    /// `worker`, stores (Chromium's `QuotaManagerHost`).
    fn estimate_storage(&self, request_id: u64, loader: u64, worker: Option<WorkerToken>) {
        // Dropped unanswered (a bad request, a worker that ended meanwhile),
        // it tells the thread that asked that its request failed.
        let answer = self.responder_of(request_id, worker);
        let storage_key = {
            let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
            match worker {
                Some(token) => match lookup_worker(&loaders, &self.workers, token) {
                    Some(known) if known.creator_loader != loader => {
                        Err(BadMessageReason::WorkerLoaderMismatch)
                    }
                    Some(known) => Ok(Some(known.params.storage_key.clone())),
                    None => Ok(None),
                },
                None => loaders
                    .params
                    .get(&loader)
                    .map(|params| Some(params.storage_key.clone()))
                    .ok_or(BadMessageReason::UnknownLoader),
            }
        };
        match storage_key {
            Ok(Some(storage_key)) => {
                self.indexed_db
                    .estimate(self.renderer_id, storage_key, move |estimate| {
                        answer.respond(|request_id| RendererMsg::StorageEstimate {
                            request_id,
                            worker,
                            estimate,
                        });
                    });
            }
            Ok(None) => {}
            Err(reason) => (self.forward)(Err(reason)),
        }
    }

    fn handle_websocket(&self, request: protocol::websocket::WebSocketHostRequest) {
        use protocol::websocket::WebSocketHostRequest;

        let result = match request {
            WebSocketHostRequest::Open {
                socket_id,
                loader,
                worker,
                url,
                protocols,
            } => {
                let authorized = {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(worker_token) = worker {
                        if let Some(known) = lookup_worker(&loaders, &self.workers, worker_token) {
                            if known.creator_loader != loader {
                                Err(BadMessageReason::WorkerLoaderMismatch)
                            } else {
                                let params = known.effective_params();
                                let origin = if known.opaque {
                                    url::Origin::new_opaque()
                                } else {
                                    params.origin.clone()
                                };
                                let mut trusted = if known.opaque && params.origin.is_tuple() {
                                    opaque_context(&params.trusted)
                                } else {
                                    params.trusted.clone()
                                };
                                trusted.initiator = Some(origin_lock(&origin));
                                Ok(Some((
                                    origin,
                                    trusted,
                                    params.policy_container.prohibits_mixed_security_contexts,
                                )))
                            }
                        } else if loader != 0 && !loaders.params.contains_key(&loader) {
                            Err(BadMessageReason::UnknownLoader)
                        } else {
                            // Worker terminated while its Open raced over IPC.
                            Ok(None)
                        }
                    } else if let Some(params) = loaders.params.get(&loader) {
                        let origin = params.origin.clone();
                        let mut trusted = params.trusted.clone();
                        trusted.initiator = Some(origin_lock(&origin));
                        Ok(Some((
                            origin,
                            trusted,
                            params.policy_container.prohibits_mixed_security_contexts,
                        )))
                    } else {
                        Err(BadMessageReason::UnknownLoader)
                    }
                };
                // Dropped unanswered (a bad request), it tells the thread
                // that opened the socket that it failed.
                let answer = self.responder_of(socket_id, worker);
                match authorized {
                    Ok(None) => self.websockets.retire_and_answer_failed(answer, worker),
                    Ok(Some((origin, trusted, prohibits_mixed_security_contexts))) => {
                        let top_frame_origin = trusted
                            .top_frame_site
                            .as_deref()
                            .and_then(|serialized| url::Url::parse(serialized).ok())
                            .map(|parsed| parsed.origin());
                        self.websockets.open(
                            &self.network,
                            answer,
                            worker,
                            &url,
                            protocols,
                            origin,
                            top_frame_origin,
                            prohibits_mixed_security_contexts,
                            trusted,
                        )
                    }
                    Err(reason) => Err(reason),
                }
            }
            other => self.websockets.handle_existing(other),
        };
        if let Err(reason) = result {
            (self.forward)(Err(reason));
        }
    }

    fn handle_broadcast_channel(
        &self,
        request: protocol::broadcast_channel::BroadcastChannelHostRequest,
    ) {
        use protocol::broadcast_channel::BroadcastChannelHostRequest;

        if !request.check() {
            (self.forward)(Err(BadMessageReason::InvalidBroadcastChannelRequest));
            return;
        }
        let result = match request {
            BroadcastChannelHostRequest::Register {
                channel_id,
                loader,
                worker,
                opaque_scope,
                name,
            } => {
                let authorized = {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(worker_token) = worker {
                        if let Some(known) = lookup_worker(&loaders, &self.workers, worker_token) {
                            if known.creator_loader != loader {
                                Err(BadMessageReason::WorkerLoaderMismatch)
                            } else {
                                Ok(Some(known.params.storage_key.clone()))
                            }
                        } else if loader != 0 && !loaders.params.contains_key(&loader) {
                            Err(BadMessageReason::UnknownLoader)
                        } else {
                            // Worker terminated while its Register raced over IPC.
                            Ok(None)
                        }
                    } else if let Some(params) = loaders.params.get(&loader) {
                        Ok(Some(params.storage_key.clone()))
                    } else {
                        Err(BadMessageReason::UnknownLoader)
                    }
                };
                match authorized {
                    Ok(None) => Ok(()),
                    Ok(Some(storage_key)) => self.broadcast_channels.register(
                        self.renderer_id,
                        channel_id,
                        worker,
                        storage_key,
                        opaque_scope,
                        name.into_inner(),
                    ),
                    Err(reason) => Err(reason),
                }
            }
            BroadcastChannelHostRequest::PostMessage {
                channel_id,
                local_token,
                message,
            } => self.broadcast_channels.post_message(
                self.renderer_id,
                &self.budget.blobs,
                channel_id,
                local_token,
                message,
            ),
            BroadcastChannelHostRequest::Unregister { channel_id } => {
                self.broadcast_channels
                    .unregister(self.renderer_id, channel_id);
                Ok(())
            }
        };
        if let Err(reason) = result {
            (self.forward)(Err(reason));
        }
    }

    fn handle_blob(&self, request: protocol::blob::BlobHostRequest) {
        use ::blob_storage::{ReadError, RendererId as BlobRendererId};
        use protocol::blob::{BlobClientEvent, BlobError, BlobHostRequest};

        let rid = BlobRendererId(self.renderer_id);
        match request {
            BlobHostRequest::Register { client_id, parts } => {
                if self
                    .blobs
                    .register_from_renderer(rid, &self.budget.blobs, client_id, parts)
                    .is_err()
                {
                    (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                }
            }
            BlobHostRequest::Read {
                request_id,
                worker,
                id,
                offset,
                len,
            } => {
                // Dropped unanswered (a bad request), it tells the thread
                // that reads that the read failed.
                let answer = self.responder_of(request_id, worker);
                let started = |result, pipe| {
                    move |request_id| RendererMsg::Blob {
                        worker,
                        event: BlobClientEvent::ReadStarted {
                            request_id,
                            result,
                            pipe,
                        },
                    }
                };
                if let Some(token) = worker {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    if lookup_worker(&loaders, &self.workers, token).is_none() {
                        answer.respond(started(Err(BlobError::ShuttingDown), None));
                        return;
                    }
                }
                match self.blobs.read_range_for_renderer(rid, id, offset, len) {
                    Ok(stream) => {
                        answer.respond(started(Ok(stream.expected_len), Some(stream.consumer)));
                    }
                    Err(ReadError::Blob(err)) => answer.respond(started(Err(err), None)),
                    Err(ReadError::Capability(_)) => {
                        (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                    }
                }
            }
            BlobHostRequest::Drop { id } => {
                if self.blobs.drop_renderer_blob(rid, id).is_err() {
                    (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                }
            }
            BlobHostRequest::AcquireTestBlob {
                request_id,
                worker,
                name,
            } => {
                let answer = self.responder_of(request_id, worker);
                if !self.web_tests {
                    (self.forward)(Err(BadMessageReason::InvalidBlobRequest));
                    return;
                }
                let acquired = |result| {
                    move |request_id| RendererMsg::Blob {
                        worker,
                        event: BlobClientEvent::TestBlobAcquired { request_id, result },
                    }
                };
                if let Some(token) = worker {
                    let loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
                    if lookup_worker(&loaders, &self.workers, token).is_none() {
                        answer.respond(acquired(None));
                        return;
                    }
                }
                let result = self.test_blobs.get(&name).and_then(|fixture| {
                    let size = fixture.lease.len();
                    self.blobs
                        .export_to_renderer(rid, &fixture.lease)
                        .ok()
                        .map(|wire_id| (wire_id, size, fixture.mime_type))
                });
                answer.respond(acquired(result));
            }
        }
    }

    fn on_channel_closed(mut self) {
        self.ports.renderer_gone(RendererId(self.renderer_id));
        self.relays.renderer_gone(self.renderer_id);
        self.broadcast_channels.forget_renderer(self.renderer_id);
        for (_, worker) in self.workers.drain() {
            if let Some(source_id) = worker.reporting_source() {
                self.network.destroy_reporting_source(source_id);
            }
        }
        {
            let mut loaders = self.loaders.lock().unwrap_or_else(PoisonError::into_inner);
            for params in loaders.params.values_mut() {
                if let Some(source_id) = params.reporting_source.take() {
                    self.network.destroy_reporting_source(source_id);
                }
            }
            for (_, worker) in loaders.shared_workers.drain() {
                if let Some(source_id) = worker.reporting_source() {
                    self.network.destroy_reporting_source(source_id);
                }
            }
        }
        for (_, load) in self.loads.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            load.client_gone();
        }
        self.network.revoke_blob_urls_of(self.renderer_id);
        self.live_renderers
            .unregister_and_forget(self.renderer_id, &self.blobs);
        self.dom_storage.renderer_gone(self.renderer_id);
        self.indexed_db.forget_renderer(self.renderer_id);
        self.forward_on(Routed {
            local_root: None,
            msg: RendererHostMsg::RendererGone,
        });
    }
}

fn cancel_worker_loads(loads: &Loads, token: WorkerToken) {
    let mut loads = loads.lock().unwrap_or_else(PoisonError::into_inner);
    let ended: Vec<LoadKey> = loads
        .keys()
        .copied()
        .filter(|load| load.worker() == Some(token))
        .collect();
    for load in ended {
        if let Some(load) = loads.remove(&load) {
            load.client_gone();
        }
    }
}

/// What hears of a load and tells the renderer of it as it goes: its
/// redirects, its response's head and the body's pipe, how it ended. A
/// streaming load's body (`fetch()`, XHR, `EventSource`) the thread that
/// asked reads as it comes; one taken whole (`collect`: a script's, a
/// stylesheet's, an image's, a sync XHR's) the renderer's IO thread
/// collects and hands that thread whole. As in Chromium, whose network
/// service gives every body a pipe, an empty one too.
struct ResourceClient {
    callbacks: LoadCallbacks,
    collect: bool,
    /// The redirects a sync load followed, which go with its response:
    /// the main thread waits for nothing but its answer.
    followed: Vec<RedirectInfo>,
    /// A dedicated worker's main script's check of its response's head.
    script_check: Option<WorkerScriptCheck>,
    /// Its response's head went, or its failure did.
    responded: bool,
}

impl ResourceClient {
    fn new(callbacks: LoadCallbacks, collect: bool) -> Self {
        Self {
            callbacks,
            collect,
            followed: Vec::new(),
            script_check: None,
            responded: false,
        }
    }

    /// A dedicated worker's main script's, its head checked by `check`.
    fn for_worker_script(callbacks: LoadCallbacks, check: Option<WorkerScriptCheck>) -> Self {
        Self {
            script_check: check,
            ..Self::new(callbacks, true)
        }
    }

    /// What a sync load followed, for its answer.
    fn followed(&mut self) -> Followed {
        Followed {
            redirects: std::mem::take(&mut self.followed),
            violations: self.callbacks.take_violations(),
        }
    }
}

impl UrlLoaderClient for ResourceClient {
    fn on_receive_redirect(&mut self, redirect: RedirectInfo) {
        let load = self.callbacks.load;
        if let LoadKey::SyncResource(_) = load {
            self.followed.push(redirect);
            follow_redirect(&self.callbacks.loads, load);
            return;
        }
        send_load_part(
            &self.callbacks.loads,
            load,
            RendererMsg::ReceivedRedirect {
                request_id: load.request_id(),
                worker: load.worker(),
                redirect: Box::new(redirect),
            },
        );
    }

    fn on_receive_response(&mut self, head: ResponseHead, body: ipc::data_pipe::Consumer) {
        self.responded = true;
        if let Some(check) = &self.script_check
            && let Err(error) = check.check_head(&head)
        {
            // Refused as its head comes: its body, unread, stops the load.
            self.callbacks.answer(Followed::default(), Err(error));
            return;
        }
        let load = self.callbacks.load;
        let followed = self.followed();
        send_load_part(
            &self.callbacks.loads,
            load,
            load.start(head, body, self.collect, followed),
        );
    }

    fn on_complete(&mut self, status: CompletionStatus) {
        if self.collect && !self.responded {
            // No response: the IO thread has no body to collect, and the
            // thread that asked waits for the load's one answer.
            let error = status
                .error
                .unwrap_or_else(|| NetError::new(NetErrorCode::Failed, "the load had no response"));
            let followed = self.followed();
            self.callbacks.answer(followed, Err(error));
            return;
        }
        let worker = self.callbacks.load.worker();
        answer_load(&self.callbacks.loads, self.callbacks.load, |request_id| {
            RendererMsg::ResourceComplete {
                request_id,
                worker,
                status,
            }
        });
    }
}

/// Answers load `load`, which `responder` answers, at once with `error`:
/// a streaming one's as how it ended, any other's as its one answer.
fn answer_at_once(
    responder: Responder<RendererSender>,
    load: LoadKey,
    streaming: bool,
    error: NetError,
) {
    let worker = match load {
        LoadKey::Resource { worker, .. } if streaming => worker,
        _ => {
            responder.respond(|_| load.answer(Followed::default(), Err(error)));
            return;
        }
    };
    responder.respond(|request_id| RendererMsg::ResourceComplete {
        request_id,
        worker,
        status: CompletionStatus {
            error: Some(error),
            encoded_body_length: 0,
            decoded_body_length: 0,
            completion_time: ipc::TimeTicks::now(),
        },
    });
}

#[allow(clippy::too_many_arguments)]
/// Starts `load`, `request` of the renderer's, answered through
/// `to_renderer`; the redirects it follows itself asked of
/// `content_security_policies`, those of whoever made it (a worker's
/// script's, of its creator).
fn fetch_for_renderer(
    network: &NetworkContext,
    blob_partition: &BlobPartition,
    file_access: &AtomicBool,
    to_renderer: &RendererSender,
    loads: &Loads,
    load: LoadKey,
    request: ResourceRequest,
    mut options: net::LoadOptions,
    script_check: Option<WorkerScriptCheck>,
    content_security_policies: Arc<[Policy]>,
) {
    let streaming = matches!(load, LoadKey::Resource { .. })
        && request.stream_response
        && script_check.is_none();
    let responder = load.responder(to_renderer);
    if is_file_url(&request.url) && !file_access.load(Ordering::Relaxed) {
        tracing::warn!(url = %request.url, "renderer may not read local files");
        let err = NetError::new(NetErrorCode::AccessDenied, request.url);
        answer_at_once(responder, load, streaming, err);
        return;
    }
    // In before the load starts, so one over at once (or one `net` lets go
    // of at once) finds its entry to take out; not locked while it starts,
    // as one `net` lets go of at once takes it out on this thread.
    let outlives_client =
        request.keepalive && request.redirect == protocol::network::RedirectMode::Follow;
    // Its redirects that no renderer sees are asked here of the policies
    // of whoever made it (a worker's script's, of its creator's): a sync
    // load's, an `EventSource`'s and a worker's script's as they come,
    // what they find told with its answer or as a part of the load; one
    // that outlives its client's once it has gone. The renderer asks of
    // the others' as it follows them.
    let event_source = streaming && request.event_source.is_some();
    let worker_script = matches!(load, LoadKey::WorkerScript { .. });
    let asks = matches!(load, LoadKey::SyncResource(_))
        || event_source
        || worker_script
        || outlives_client;
    let destination = if worker_script {
        site::csp::RequestDestination::Worker
    } else {
        site::csp::RequestDestination::Empty
    };
    let redirect_csp = asks
        .then_some(content_security_policies)
        .and_then(|policies| RedirectCsp::new(policies, destination, &request.url));
    let (redirect_check, kept_csp) = match (redirect_csp, load) {
        (None, _) => (None, None),
        (Some(csp), LoadKey::SyncResource(_)) => {
            let loads = loads.clone();
            let check = csp.check(move |violations| {
                if let Some(held) = lock_loads(&loads).get_mut(&load) {
                    held.violations
                        .extend(violations.iter().filter_map(WireCspViolation::from_site));
                }
            });
            (Some(check), None)
        }
        (Some(csp), LoadKey::Resource { worker, request_id }) if event_source => (
            Some(csp.check(tell_violations(loads, load, request_id, worker))),
            None,
        ),
        // To the worker's thread, which waits for its script: it tells its
        // creator.
        (Some(csp), LoadKey::WorkerScript { worker, request_id }) => {
            let worker = Some(WorkerToken::Dedicated(worker));
            (
                Some(csp.check(tell_violations(loads, load, request_id, worker))),
                None,
            )
        }
        (Some(csp), _) if outlives_client => (None, Some(csp)),
        (Some(_), _) => (None, None),
    };
    options.redirect_check = redirect_check;
    let mut held = lock_loads(loads);
    if held.len() >= MAX_LOADS_PER_RENDERER {
        drop(held);
        // Not a warning: a page may do this thousands of times, and its
        // console shows each (Chromium logs nothing here either).
        tracing::debug!(url = %request.url, "a renderer has as many loads as it may");
        let err = NetError::new(NetErrorCode::InsufficientResources, request.url);
        answer_at_once(responder, load, streaming, err);
        return;
    }
    held.insert(
        load,
        HeldLoad {
            handle: None,
            outlives_client,
            responder: Some(responder),
            follow_when_started: false,
            body_started: false,
            violations: Vec::new(),
            redirect_csp: kept_csp,
        },
    );
    drop(held);
    let callbacks = LoadCallbacks {
        loads: loads.clone(),
        load,
    };
    let (client, redirects) = if streaming {
        let redirects = if request.event_source.is_some() {
            AtRedirects::Follow
        } else {
            AtRedirects::Wait
        };
        (ResourceClient::new(callbacks, false), redirects)
    } else {
        match load {
            // A sync load's redirects its client follows.
            LoadKey::Resource { .. } | LoadKey::SyncResource(_) => {
                (ResourceClient::new(callbacks, true), AtRedirects::Wait)
            }
            // A worker's script's `net` follows: its thread waits for
            // nothing but its script (Chromium's `WorkerScriptFetcher`
            // follows them in the browser).
            LoadKey::WorkerScript { .. } => (
                ResourceClient::for_worker_script(callbacks, script_check),
                AtRedirects::Follow,
            ),
        }
    };
    // A blob URL's blob, as it is now: looked up at once, so a revoke after
    // the request doesn't reach it (Chromium's `BlobURLLoader`, a loader as
    // any other scheme's).
    let handle = if is_blob_url(&request.url) {
        network.load_blob_url(&request, Some(blob_partition), client)
    } else {
        network.load_with_options(request, options, redirects, client)
    };
    // Still in: its handle, to follow and to cancel it by. Over already:
    // the handle goes with nothing to do.
    if let Some(held) = lock_loads(loads).get_mut(&load) {
        if held.follow_when_started {
            handle.follow_redirect();
        }
        held.handle = Some(handle);
    }
}

pub(crate) fn is_file_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

pub(crate) fn is_blob_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("blob:"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn routed(msg: RendererHostMsg) -> Routed<RendererHostMsg> {
        Routed {
            local_root: None,
            msg,
        }
    }

    fn dedicated(byte: u8) -> DedicatedWorkerToken {
        DedicatedWorkerToken([byte; 16])
    }

    fn worker_token(byte: u8) -> WorkerToken {
        WorkerToken::Dedicated(dedicated(byte))
    }

    fn a_example_partition() -> BlobPartition {
        let origin = url::Url::parse("https://a.example/").unwrap().origin();
        BlobPartition::StorageKey(site::StorageKey::first_party(&origin))
    }

    fn loaders() -> Loaders {
        let mut loaders = Loaders::default();
        let a_origin = url::Url::parse("https://a.example/").unwrap().origin();
        let opaque_origin = url::Url::parse("data:,").unwrap().origin();
        loaders.params.insert(
            1,
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: "https://a.example/".to_owned(),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    a_origin.clone(),
                )),
                top_level_origin: Some(a_origin.clone()),
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&a_origin),
                origin: a_origin,
                trusted: TrustedParams {
                    site_for_cookies: Some("https://a.example".to_owned()),
                    top_frame_site: Some("https://a.example".to_owned()),
                    ..TrustedParams::default()
                },
                policy_container: net::policy_container::PolicyContainer {
                    opener_policy:
                        net::cross_origin_opener_policy::CrossOriginOpenerPolicy::SameOrigin,
                    embedder_policy: protocol::network::CrossOriginEmbedderPolicy::RequireCorp,
                    referrer_policy: protocol::network::ReferrerPolicy::Default,
                    is_web_secure_context: true,
                    content_security_policies: site::csp::of_headers(
                        &site::csp::SelfSource::new("https", "a.example", Some(443)),
                        &[(
                            "content-security-policy".to_owned(),
                            "img-src 'self'".to_owned(),
                        )],
                    )
                    .into(),
                    ..net::policy_container::PolicyContainer::default()
                },
            },
        );
        loaders.params.insert(
            2,
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: "data:,".to_owned(),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    opaque_origin.clone(),
                )),
                top_level_origin: None,
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&opaque_origin),
                origin: opaque_origin,
                trusted: TrustedParams::default(),
                policy_container: net::policy_container::PolicyContainer::default(),
            },
        );
        loaders
    }

    fn request(initiator: Option<&str>) -> ResourceRequest {
        let mut request =
            ResourceRequest::try_new("https://b.example/x", RequestDestination::Image).unwrap();
        request.initiator = initiator.map(str::to_owned);
        request
    }

    /// A request through a loader the renderer was given takes the
    /// loader's trusted params, and its document's embedder policy, its
    /// initiator the loader's origin; an opaque one's, as an opaque
    /// context's: no site for cookies, the top-level site kept. None,
    /// another origin, a loader it wasn't given, or trusted params of its
    /// own are bad.
    #[test]
    fn a_request_takes_its_loaders_params() {
        let (loaders, workers) = (loaders(), HashMap::new());
        let check = |loader, request: &ResourceRequest| {
            check_request(7, &loaders, &workers, None, loader, request)
                .map(|checked| checked.map(|checked| checked.trusted))
        };
        let trusted = TrustedParams {
            embedder_policy: protocol::network::CrossOriginEmbedderPolicy::RequireCorp,
            ..loaders.params[&1].trusted.clone()
        };
        assert_eq!(
            check(1, &request(Some("https://a.example"))),
            Ok(Some(trusted.clone()))
        );
        let opaque = check(1, &request(Some("null"))).unwrap().unwrap();
        assert_eq!(opaque.embedder_policy, trusted.embedder_policy);
        assert_eq!(opaque.site_for_cookies, None);
        assert_eq!(opaque.top_frame_site, trusted.top_frame_site);
        assert_eq!(opaque.frame_site, None);
        assert_eq!(opaque.initiator.as_deref(), Some("null"));
        assert_eq!(check(1, &request(None)), Err(BadMessageReason::NoInitiator));
        assert_eq!(
            check(1, &request(Some("https://b.example"))),
            Err(BadMessageReason::InitiatorMismatch)
        );
        assert_eq!(
            check(1, &request(Some("https://a.example:444"))),
            Err(BadMessageReason::InitiatorMismatch)
        );
        // An opaque loader's: "null" alone.
        assert_eq!(
            check(2, &request(Some("null"))),
            Ok(Some(TrustedParams::default()))
        );
        assert_eq!(
            check(2, &request(Some("https://a.example"))),
            Err(BadMessageReason::InitiatorMismatch)
        );
        assert_eq!(
            check(3, &request(None)),
            Err(BadMessageReason::UnknownLoader)
        );
        assert_eq!(
            check(0, &request(None)),
            Err(BadMessageReason::UnknownLoader)
        );
        let mut claimed = request(None);
        claimed.trusted = Some(trusted);
        assert_eq!(
            check(1, &claimed),
            Err(BadMessageReason::TrustedParamsFromRenderer)
        );
    }

    /// A worker's request goes through the loader the worker was made
    /// with; through another it is bad; of a worker the renderer has no
    /// more, refused without blame. An opaque worker's (a `data:` URL's)
    /// go as an opaque context's, whatever their initiator. A worker's go
    /// by its own embedder policy, once its script has it.
    #[test]
    fn a_workers_request_goes_through_its_loader() {
        let loaders = loaders();
        let owner = &loaders.params[&1];
        let w7 = worker_token(7);
        let w8 = worker_token(8);
        let w9 = worker_token(9);
        let workers = HashMap::from([
            (w7, Worker::for_child(w7, 1, owner, false, false, None)),
            (w9, Worker::for_child(w9, 1, owner, true, true, Some(w9))),
        ]);
        let ok = request(Some("https://a.example"));
        let embedding = |trusted: TrustedParams| TrustedParams {
            embedder_policy: protocol::network::CrossOriginEmbedderPolicy::RequireCorp,
            ..trusted
        };
        assert_eq!(
            check_request(7, &loaders, &workers, Some(w7), 1, &ok).map(|c| c.map(|c| c.trusted)),
            Ok(Some(embedding(loaders.params[&1].trusted.clone())))
        );
        assert_eq!(
            check_request(7, &loaders, &workers, Some(w9), 1, &ok)
                .map(|c| c.map(|c| (c.trusted, c.blob_partition))),
            Ok(Some((
                embedding(opaque_context(&loaders.params[&1].trusted)),
                BlobPartition::Opaque {
                    renderer: 7,
                    loader: 1,
                    worker: Some(w9),
                },
            )))
        );
        assert_eq!(
            check_request(7, &loaders, &workers, Some(w7), 2, &ok),
            Err(BadMessageReason::WorkerLoaderMismatch)
        );
        assert_eq!(
            check_request(7, &loaders, &workers, Some(w8), 1, &ok),
            Ok(None)
        );
        let own = protocol::network::CrossOriginEmbedderPolicy::Credentialless;
        let _ =
            workers[&w7]
                .embedder_policy
                .set(net::cross_origin_embedder_policy::EmbedderPolicy {
                    value: own,
                    ..Default::default()
                });
        assert_eq!(
            check_request(7, &loaders, &workers, Some(w7), 1, &ok)
                .map(|checked| checked.map(|checked| checked.trusted.embedder_policy)),
            Ok(Some(own))
        );
    }

    /// A blob URL a document registers is of its loader's origin, its
    /// documents to have the loader's policy container; a worker's, its
    /// own embedder policy once its script has it. Of another origin, bad.
    /// An opaque (`data:`) worker cannot register a tuple-origin blob URL.
    #[test]
    fn a_blob_urls_policy_container_is_its_makers() {
        use protocol::network::CrossOriginEmbedderPolicy as Coep;
        let loaders = loaders();
        let w7 = worker_token(7);
        let w_data = worker_token(10);
        let workers = HashMap::from([
            (
                w7,
                Worker::for_child(w7, 1, &loaders.params[&1], false, false, None),
            ),
            (
                w_data,
                Worker::for_child(w_data, 1, &loaders.params[&1], true, true, Some(w_data)),
            ),
        ]);
        let url = "blob:https://a.example/0f5c";
        let made = loaders.params[&1].policy_container.clone();
        assert_eq!(made.content_security_policies.len(), 1);
        let expected_part = a_example_partition();
        assert_eq!(
            check_blob_url(7, &loaders, &workers, None, 1, url),
            Ok(Some((made.clone(), expected_part.clone())))
        );
        assert_eq!(
            check_blob_url(7, &loaders, &workers, Some(w7), 1, url),
            Ok(Some((made.clone(), expected_part.clone()))),
            "a worker's, before its script has its own"
        );
        let _ =
            workers[&w7]
                .embedder_policy
                .set(net::cross_origin_embedder_policy::EmbedderPolicy {
                    value: Coep::Credentialless,
                    ..Default::default()
                });
        assert_eq!(
            check_blob_url(7, &loaders, &workers, Some(w7), 1, url),
            Ok(Some((
                net::policy_container::PolicyContainer {
                    embedder_policy: Coep::Credentialless,
                    ..made.clone()
                },
                expected_part.clone(),
            )))
        );
        // The URL a worker makes has the worker's own policies once its
        // script's response has said them, none here, not its owner's.
        let _ = workers[&w7].content_security_policies.set(Arc::default());
        assert_eq!(
            check_blob_url(7, &loaders, &workers, Some(w7), 1, url),
            Ok(Some((
                net::policy_container::PolicyContainer {
                    embedder_policy: Coep::Credentialless,
                    content_security_policies: Arc::default(),
                    ..made
                },
                expected_part,
            )))
        );
        assert_eq!(
            check_blob_url(
                7,
                &loaders,
                &workers,
                None,
                1,
                "blob:https://b.example/0f5c"
            ),
            Err(BadMessageReason::BlobUrlOriginMismatch)
        );
        assert_eq!(
            check_blob_url(7, &loaders, &workers, Some(w_data), 1, url),
            Err(BadMessageReason::BlobUrlOriginMismatch),
            "opaque data: worker may not mint tuple-origin blob URLs"
        );
    }

    /// A dedicated worker's main script, as its response comes: refused
    /// for a worker without the embedder policy its owner requires; else
    /// the worker's kept: its response's in a secure context, its owner's
    /// for a `data:` script, what made it's for a `blob:` one (not its
    /// owner's, either way), none in an insecure context.
    #[test]
    fn a_workers_script_is_checked_by_its_owners_embedder_policy() {
        use net::policy_container::PolicyContainer;
        use protocol::network::{CrossOriginEmbedderPolicy as Coep, ResponseHead};
        let response = |url: &str, coep: Option<&str>| -> LoadResult {
            Ok(protocol::network::ResourceResponse {
                head: ResponseHead {
                    url: url.to_owned(),
                    status: 200,
                    status_text: "OK".to_owned(),
                    redirected: false,
                    tainting: protocol::network::ResponseTainting::Basic,
                    mime_type: "text/javascript".to_owned(),
                    charset: None,
                    headers: coep
                        .map(|coep| ("cross-origin-embedder-policy".to_owned(), coep.to_owned()))
                        .into_iter()
                        .collect(),
                    timing: None,
                    remote_address: None,
                    protocol: String::new(),
                    encoded_headers_length: 0,
                    cache_state: protocol::network::CacheState::NotCached,
                    fresh_until: None,
                    timing_allow_passed: false,
                    effective_referrer: None,
                    permanent_redirect_url: None,
                    activate_storage_access_load: false,
                },
                encoded_body_length: 0,
                body: Vec::new().into(),
            })
        };
        let owner = |embedder_policy, is_web_secure_context| PolicyContainer {
            embedder_policy,
            is_web_secure_context,
            ..PolicyContainer::default()
        };
        // What the worker's policy is, or why its script is refused.
        let checked_by = |owner: PolicyContainer,
                          blob_maker: Option<PolicyContainer>,
                          url: &str,
                          coep: Option<&str>| {
            let check = WorkerScriptCheck {
                owner,
                blob_maker,
                embedder_policy: Arc::new(OnceLock::new()),
                referrer_policy: Arc::new(OnceLock::new()),
                content_security_policies: Arc::new(OnceLock::new()),
                is_web_secure_context: Arc::new(OnceLock::new()),
                prohibits_mixed_security_contexts: Arc::new(OnceLock::new()),
                insecure_requests_policy: Arc::new(OnceLock::new()),
                script_url: Arc::new(OnceLock::new()),
                reporting: None,
                owner_reporting: None,
            };
            let head = response(url, coep).expect("a response").head;
            check
                .check_head(&head)
                .map(|()| check.embedder_policy.get().expect("kept").value)
                .map_err(|error| error.blocked_by_response)
        };
        let checked = |owner, url: &str, coep| checked_by(owner, None, url, coep);
        let script = "https://a.example/worker.js";
        assert_eq!(
            checked(owner(Coep::RequireCorp, true), script, None),
            Err(Some(
                protocol::network::BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader
            ))
        );
        assert_eq!(
            checked(
                owner(Coep::RequireCorp, true),
                script,
                Some("credentialless")
            ),
            Ok(Coep::Credentialless)
        );
        assert_eq!(
            checked(owner(Coep::UnsafeNone, true), script, Some("require-corp")),
            Ok(Coep::RequireCorp),
            "a worker of its own policy"
        );
        assert_eq!(
            checked(owner(Coep::UnsafeNone, false), script, Some("require-corp")),
            Ok(Coep::UnsafeNone),
            "none in an insecure context"
        );
        assert_eq!(
            checked(
                owner(Coep::RequireCorp, true),
                "data:text/javascript,",
                None
            ),
            Ok(Coep::RequireCorp),
            "data: its owner's"
        );
        let blob = "blob:https://a.example/0f5c";
        assert_eq!(
            checked_by(
                owner(Coep::UnsafeNone, true),
                Some(owner(Coep::RequireCorp, true)),
                blob,
                None
            ),
            Ok(Coep::RequireCorp),
            "blob: its maker's, not its owner's"
        );
        assert_eq!(
            checked_by(
                owner(Coep::RequireCorp, true),
                Some(owner(Coep::UnsafeNone, true)),
                blob,
                None
            ),
            Err(Some(
                protocol::network::BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader
            )),
            "blob: a maker's of none, which its owner refuses"
        );
    }

    #[test]
    fn check_request_enforces_event_source_invariants() {
        use protocol::network::{EventSourceRequest, MAX_LAST_EVENT_ID_BYTES, RequestMode};
        let loaders = loaders();
        let workers = HashMap::new();

        let valid = || {
            let mut req =
                ResourceRequest::try_new("https://b.example/events", RequestDestination::Empty)
                    .unwrap();
            req.initiator = Some("https://a.example".to_owned());
            req.mode = RequestMode::Cors;
            req.stream_response = true;
            req.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
            req.event_source = Some(EventSourceRequest {
                last_event_id: Some("id-1-…".to_owned()),
            });
            req
        };
        assert!(check_request(7, &loaders, &workers, None, 1, &valid()).is_ok());

        let mut extra_header = valid();
        extra_header
            .headers
            .push(("X-Smuggled".to_owned(), "1".to_owned()));
        assert_eq!(
            check_request(7, &loaders, &workers, None, 1, &extra_header),
            Err(BadMessageReason::InvalidEventSourceRequest)
        );

        let mut bad_method = valid();
        bad_method.method = "POST".to_owned();
        assert_eq!(
            check_request(7, &loaders, &workers, None, 1, &bad_method),
            Err(BadMessageReason::InvalidEventSourceRequest)
        );

        let mut bad_id = valid();
        bad_id.event_source = Some(EventSourceRequest {
            last_event_id: Some("bad\r\nheader".to_owned()),
        });
        assert_eq!(
            check_request(7, &loaders, &workers, None, 1, &bad_id),
            Err(BadMessageReason::InvalidEventSourceRequest)
        );

        let mut oversized_id = valid();
        oversized_id.event_source = Some(EventSourceRequest {
            last_event_id: Some("x".repeat(MAX_LAST_EVENT_ID_BYTES + 1)),
        });
        assert_eq!(
            check_request(7, &loaders, &workers, None, 1, &oversized_id),
            Err(BadMessageReason::InvalidEventSourceRequest)
        );
    }

    #[test]
    fn check_request_validates_and_sanitizes_referrer_and_sets_trusted_policy() {
        use protocol::network::{BoundedReferrerUrl, MAX_REFERRER_URL, ReferrerPolicy};
        let mut loaders = loaders();
        loaders
            .params
            .get_mut(&1)
            .unwrap()
            .policy_container
            .referrer_policy = ReferrerPolicy::Origin;
        let workers = HashMap::new();

        let make = |dest: RequestDestination, initiator: &str, referrer: Option<String>| {
            let mut req = ResourceRequest::try_new("https://b.example/x", dest).unwrap();
            req.initiator = Some(initiator.to_owned());
            req.referrer = referrer.map(|raw| {
                protocol::Unverified::new(
                    BoundedReferrerUrl::try_new(raw)
                        .expect("test referrer fits BoundedReferrerUrl"),
                )
            });
            req
        };

        // Raw `Referer` header in `request.headers` is a bad message (case-insensitive).
        let mut raw_header = make(RequestDestination::Empty, "https://a.example", None);
        raw_header
            .headers
            .push(("ReFeReR".to_owned(), "https://a.example/".to_owned()));
        assert_eq!(
            check_request(7, &loaders, &workers, None, 1, &raw_header),
            Err(BadMessageReason::ReferrerHeaderFromRenderer)
        );

        // `MAX_REFERRER_URL` (4096 bytes) accepted; `MAX_REFERRER_URL + 1` rejected at type/wire layer.
        let prefix = "https://a.example/";
        let exact = format!("{prefix}{}", "p".repeat(MAX_REFERRER_URL - prefix.len()));
        assert_eq!(exact.len(), MAX_REFERRER_URL);
        let ok = check_request(
            7,
            &loaders,
            &workers,
            None,
            1,
            &make(
                RequestDestination::Empty,
                "https://a.example",
                Some(exact.clone()),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(ok.trusted.referrer.as_deref(), Some(exact.as_str()));
        assert_eq!(ok.trusted.referrer_policy, ReferrerPolicy::Origin);

        let too_long = format!("{exact}x");
        assert!(BoundedReferrerUrl::try_new(too_long).is_err());

        // Non-HTTP(S) candidate referrer URLs sanitize to `None`.
        for local in [
            "about:blank",
            "data:text/html,hi",
            "blob:https://a.example/uuid",
            "file:///tmp/a.html",
            "not a url",
        ] {
            let checked = check_request(
                7,
                &loaders,
                &workers,
                None,
                1,
                &make(
                    RequestDestination::Empty,
                    "https://a.example",
                    Some(local.to_owned()),
                ),
            )
            .unwrap()
            .unwrap();
            assert_eq!(checked.trusted.referrer, None, "{local}");
        }

        // `fetch()` (`Empty`): same-origin passes and strips credentials/fragment.
        let creds = check_request(
            7,
            &loaders,
            &workers,
            None,
            1,
            &make(
                RequestDestination::Empty,
                "https://a.example",
                Some("https://user:pass@a.example/path?k=v#frag".to_owned()),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            creds.trusted.referrer.as_deref(),
            Some("https://a.example/path?k=v")
        );

        // `fetch()` (`Empty`): cross-origin tuple is rejected as a bad message.
        assert_eq!(
            check_request(
                7,
                &loaders,
                &workers,
                None,
                1,
                &make(
                    RequestDestination::Empty,
                    "https://a.example",
                    Some("https://evil.example/spoof".to_owned()),
                ),
            ),
            Err(BadMessageReason::InvalidReferrer)
        );

        // `fetch()` (`Empty`) in an opaque context clears referrer to `None`.
        let opaque_loader = check_request(
            7,
            &loaders,
            &workers,
            None,
            2,
            &make(
                RequestDestination::Empty,
                "null",
                Some("https://a.example/page".to_owned()),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(opaque_loader.trusted.referrer, None);

        // `Worker` and `SharedWorker` also enforce the origin lock.
        for locked in [RequestDestination::Worker, RequestDestination::SharedWorker] {
            assert_eq!(
                check_request(
                    7,
                    &loaders,
                    &workers,
                    None,
                    1,
                    &make(
                        locked,
                        "https://a.example",
                        Some("https://evil.example/spoof".to_owned()),
                    ),
                ),
                Err(BadMessageReason::InvalidReferrer)
            );
            let opaque_worker = check_request(
                7,
                &loaders,
                &workers,
                None,
                2,
                &make(locked, "null", Some("https://a.example/page".to_owned())),
            )
            .unwrap()
            .unwrap();
            assert_eq!(opaque_worker.trusted.referrer, None);
        }

        // Cross-origin-allowed subresources (`Script`/`Style`/`Image`/`Font`)
        // allow cross-origin HTTP(S) (e.g. module/stylesheet) while stripping
        // credentials and fragment.
        let script = check_request(
            7,
            &loaders,
            &workers,
            None,
            1,
            &make(
                RequestDestination::Script,
                "https://a.example",
                Some("https://u:p@cdn.example/mod.js#top".to_owned()),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            script.trusted.referrer.as_deref(),
            Some("https://cdn.example/mod.js")
        );
    }

    /// A worker's Content Security Policies: its script's response's, with
    /// the response's `'self'` and without what parsing said; its owner's
    /// for a `data:` or an `about:` script; what made the URL's for a
    /// `blob:` one, its owner's without that. A response with more than a
    /// worker carries is an error, and the script's load fails by it.
    #[test]
    fn a_workers_policies_are_its_scripts_responses_or_what_it_inherits() {
        use net::policy_container::PolicyContainer;
        use site::csp::{Disposition, MAX_POLICIES, MAX_POLICY_TEXT_BYTES, OverLimit, SelfSource};

        let of = |host: &str, value: &str| -> PolicyContainer {
            PolicyContainer {
                content_security_policies: site::csp::of_headers(
                    &SelfSource::new("https", host, Some(443)),
                    &[("content-security-policy".to_owned(), value.to_owned())],
                )
                .into(),
                ..PolicyContainer::default()
            }
        };
        let owner = of("owner.example", "img-src 'self'");
        let maker = of("maker.example", "img-src 'none'");
        let texts = |policies: &Arc<[site::csp::Policy]>| -> Vec<(String, String)> {
            policies
                .iter()
                .map(|policy| {
                    (
                        policy.text().to_owned(),
                        policy.self_source().host().to_owned(),
                    )
                })
                .collect()
        };
        let resolved = |url: &str, headers: &[(&str, &str)], maker: Option<&PolicyContainer>| {
            let headers: Vec<(String, String)> = headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            resolve_worker_content_security_policies(url, &headers, &owner, maker)
        };
        let pair = |text: &str, host: &str| (text.to_owned(), host.to_owned());
        let blob = "blob:https://owner.example/0f5c";
        assert_eq!(
            texts(&resolved(blob, &[], Some(&maker)).unwrap()),
            [pair("img-src 'none'", "maker.example")]
        );
        assert_eq!(
            texts(&resolved(blob, &[], None).unwrap()),
            [pair("img-src 'self'", "owner.example")]
        );
        for local in ["data:text/javascript,", "about:blank"] {
            assert_eq!(
                texts(&resolved(local, &[], Some(&maker)).unwrap()),
                [pair("img-src 'self'", "owner.example")],
                "{local}"
            );
        }
        // A local scheme's response has no headers to say otherwise.
        let csp = "content-security-policy";
        assert_eq!(
            texts(&resolved(blob, &[(csp, "font-src *")], Some(&maker)).unwrap()),
            [pair("img-src 'none'", "maker.example")]
        );
        let script = "https://script.example:8443/worker.js";
        let own = resolved(
            script,
            &[
                ("content-security-policy-report-only", "font-src 'none'"),
                (csp, "script-src 'self'; nonsense"),
            ],
            Some(&maker),
        )
        .unwrap();
        assert_eq!(
            texts(&own),
            [
                pair("script-src 'self'; nonsense", "script.example"),
                pair("font-src 'none'", "script.example")
            ]
        );
        assert_eq!(own[0].self_source().port(), Some(8443));
        assert_eq!(own[1].disposition(), Disposition::Report);
        assert!(own[0].errors().is_empty(), "the renderer's to tell");
        assert_eq!(texts(&resolved(script, &[], Some(&maker)).unwrap()), []);

        let too_long = format!("img-src {}", "a".repeat(MAX_POLICY_TEXT_BYTES));
        assert_eq!(
            resolved(script, &[(csp, &too_long)], None).map(|_| ()),
            Err(OverLimit::PolicyTooLong)
        );
        let too_many = vec!["img-src *"; MAX_POLICIES + 1].join(",");
        assert_eq!(
            resolved(script, &[(csp, &too_many)], None).map(|_| ()),
            Err(OverLimit::TooManyPolicies)
        );

        // As the script's response comes: kept for the worker, or the
        // load failed.
        let head = |value: &str| protocol::network::ResponseHead {
            url: script.to_owned(),
            status: 200,
            status_text: "OK".to_owned(),
            redirected: false,
            tainting: protocol::network::ResponseTainting::Basic,
            mime_type: "text/javascript".to_owned(),
            charset: None,
            headers: vec![(csp.to_owned(), value.to_owned())],
            timing: None,
            remote_address: None,
            protocol: String::new(),
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            fresh_until: None,
            timing_allow_passed: false,
            effective_referrer: None,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        };
        let check = || WorkerScriptCheck {
            owner: owner.clone(),
            blob_maker: None,
            embedder_policy: Arc::new(OnceLock::new()),
            referrer_policy: Arc::new(OnceLock::new()),
            content_security_policies: Arc::new(OnceLock::new()),
            is_web_secure_context: Arc::new(OnceLock::new()),
            prohibits_mixed_security_contexts: Arc::new(OnceLock::new()),
            insecure_requests_policy: Arc::new(OnceLock::new()),
            script_url: Arc::new(OnceLock::new()),
            reporting: None,
            owner_reporting: None,
        };
        let kept = check();
        assert_eq!(kept.check_head(&head("script-src 'self'")), Ok(()));
        assert_eq!(
            texts(kept.content_security_policies.get().expect("kept")),
            [pair("script-src 'self'", "script.example")]
        );
        let refused = check();
        let error = refused.check_head(&head(&too_long)).unwrap_err();
        assert_eq!(error.code, NetErrorCode::BlockedByResponse);
        assert_eq!(
            error.detail,
            format!(
                "{script}: its Content Security Policy is more than a worker carries (PolicyTooLong)"
            )
        );
        assert!(refused.content_security_policies.get().is_none());
        assert!(refused.embedder_policy.get().is_none(), "nothing kept");
    }

    #[test]
    fn worker_referrer_policy_inheritance() {
        use net::policy_container::PolicyContainer;
        use protocol::network::ReferrerPolicy;

        let owner = PolicyContainer {
            referrer_policy: ReferrerPolicy::Origin,
            is_web_secure_context: false,
            ..PolicyContainer::default()
        };
        let maker = PolicyContainer {
            referrer_policy: ReferrerPolicy::NoReferrer,
            ..PolicyContainer::default()
        };

        // `blob:` uses maker's policy container (or owner's when absent).
        assert_eq!(
            resolve_worker_referrer_policy("blob:http://a.example/1", &[], &owner, Some(&maker)),
            ReferrerPolicy::NoReferrer
        );
        assert_eq!(
            resolve_worker_referrer_policy("blob:http://a.example/1", &[], &owner, None),
            ReferrerPolicy::Origin
        );
        // `data:` and `about:` inherit owner's policy.
        assert_eq!(
            resolve_worker_referrer_policy("data:text/javascript,", &[], &owner, None),
            ReferrerPolicy::Origin
        );
        assert_eq!(
            resolve_worker_referrer_policy("about:blank", &[], &owner, None),
            ReferrerPolicy::Origin
        );
        // HTTP(S) uses main script response header even in insecure contexts.
        let headers = vec![("referrer-policy".to_owned(), "same-origin".to_owned())];
        assert_eq!(
            resolve_worker_referrer_policy("http://a.example/w.js", &headers, &owner, None),
            ReferrerPolicy::SameOrigin
        );
        assert_eq!(
            resolve_worker_referrer_policy("http://a.example/w.js", &[], &owner, None),
            ReferrerPolicy::Default
        );
    }

    /// Script's cookies through a loader: of a URL of the loader's origin,
    /// by its trusted params; of another origin (another port too), a URL
    /// that isn't one, an opaque origin's loader or one not given are bad.
    #[test]
    fn script_cookies_are_of_the_loaders_origin() {
        let loaders = loaders();
        let checked = check_cookie_access(&loaders, 1, "https://a.example/p?q");
        assert_eq!(
            checked,
            Ok((
                url::Url::parse("https://a.example/p?q").unwrap(),
                loaders.params[&1].trusted.clone()
            ))
        );
        for url in [
            "https://b.example/",
            "https://a.example:444/",
            "http://a.example/",
            "a",
        ] {
            assert_eq!(
                check_cookie_access(&loaders, 1, url),
                Err(BadMessageReason::CookieUrlMismatch),
                "{url}"
            );
        }
        assert_eq!(
            check_cookie_access(&loaders, 2, "https://a.example/"),
            Err(BadMessageReason::CookiesOfOpaqueOrigin)
        );
        assert_eq!(
            check_cookie_access(&loaders, 3, "https://a.example/"),
            Err(BadMessageReason::UnknownLoader)
        );
    }

    /// A `versionchange` the renderer fails reaches IndexedDB by the IO
    /// thread, which keeps it: the connection counts as closed, and the
    /// `open` that waited on it goes on to its upgrade.
    #[test]
    fn the_io_thread_gives_indexed_db_its_failures() {
        use protocol::indexed_db::{IdbClientEvent, IdbHostRequest, IdbSource, IdbString};
        use protocol::request::{RequestFailure, RequestOwner};

        let (mut host, forwarded, renderer) = io_thread_host();
        let wait_event = |want: &dyn Fn(&IdbClientEvent) -> bool| -> IdbClientEvent {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                for (_, msg) in renderer.drain_browser_messages_for_testing() {
                    if let RendererMsg::IndexedDb { event, .. } = msg
                        && want(&event)
                    {
                        return event;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for an IndexedDB event"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let source = IdbSource::Document {
            loader: 1,
            scope_id: 9,
        };
        let open = |request_id, version| {
            routed(RendererHostMsg::IndexedDb(IdbHostRequest::Open {
                source,
                request_id,
                name: protocol::indexed_db::BoundedIdbName::try_new(IdbString::from_utf8("held").0)
                    .unwrap(),
                version: Some(version),
            }))
        };
        host.on_message(open(1, 1));
        let IdbClientEvent::UpgradeNeeded { transaction_id, .. } =
            wait_event(&|event| matches!(event, IdbClientEvent::UpgradeNeeded { .. }))
        else {
            unreachable!()
        };
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::CommitTransaction {
                source,
                transaction_id,
            },
        )));
        wait_event(&|event| matches!(event, IdbClientEvent::OpenSuccess { .. }));

        host.on_message(open(2, 2));
        let IdbClientEvent::VersionChange {
            browser_request_id, ..
        } = wait_event(&|event| matches!(event, IdbClientEvent::VersionChange { .. }))
        else {
            unreachable!()
        };
        host.on_message(routed(RendererHostMsg::RequestFailed {
            id: browser_request_id,
            owner: RequestOwner::IndexedDb,
            reason: RequestFailure::Dropped,
        }));
        wait_event(&|event| matches!(event, IdbClientEvent::UpgradeNeeded { request_id: 2, .. }));
        assert!(forwarded.try_recv().is_err());
        host.indexed_db.close();
    }

    /// A document's or a worker's estimate is of its own site, by the
    /// loader the browser gave it: what another site stores isn't in it; a
    /// loader that isn't there or isn't the worker's is bad, and a worker
    /// that has gone is told its request failed.
    #[test]
    fn an_estimate_is_of_the_loaders_site() {
        use protocol::StorageEstimate;
        use protocol::indexed_db::{IdbHostRequest, IdbSource, IdbString};
        use protocol::request::RequestFailure;

        const TEN_GIB: u64 = 10 << 30;
        let (mut host, forwarded, renderer) = io_thread_host();
        // One the browser is told of below, and one it no longer knows.
        let worker = dedicated(5);
        let (token, gone) = (WorkerToken::Dedicated(worker), worker_token(6));
        for worker in [token, gone] {
            renderer.add_worker_for_testing(worker);
        }
        let answer = |want: u64| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let mut heard: Vec<RendererMsg> = renderer
                    .drain_browser_messages_for_testing()
                    .into_iter()
                    .map(|(_, msg)| msg)
                    .collect();
                for worker in [token, gone] {
                    heard.extend(renderer.drain_worker_messages_for_testing(worker));
                }
                for msg in heard {
                    match msg {
                        RendererMsg::StorageEstimate {
                            request_id,
                            worker,
                            estimate,
                        } if request_id == want => {
                            return (worker, Ok(estimate.expect("what it stores")));
                        }
                        RendererMsg::RequestFailed { id, worker, reason } if id == want => {
                            return (worker, Err(reason));
                        }
                        _ => {}
                    }
                }
                assert!(std::time::Instant::now() < deadline, "no answer to {want}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let ask = |request_id, loader, worker| {
            routed(RendererHostMsg::EstimateStorage {
                request_id,
                loader,
                worker,
            })
        };
        let nothing = StorageEstimate {
            indexed_db: 0,
            quota: TEN_GIB,
        };
        host.on_message(ask(1, 1, None));
        assert_eq!(answer(1), (None, Ok(nothing)));

        // Databases of `https://a.example`'s, all made before it is told: so
        // many that asked out of turn it is told of some (the worker, below,
        // is told of all).
        for n in 0..32 {
            let name = IdbString::from_utf8(&format!("db{n}")).0;
            host.on_message(routed(RendererHostMsg::IndexedDb(IdbHostRequest::Open {
                source: IdbSource::Document {
                    loader: 1,
                    scope_id: 9,
                },
                request_id: 100 + n,
                name: protocol::indexed_db::BoundedIdbName::try_new(name).unwrap(),
                version: Some(1),
            })));
        }
        host.on_message(ask(3, 1, None));
        let (_, Ok(stored)) = answer(3) else {
            panic!("an estimate");
        };
        assert!(stored.indexed_db > 0);
        assert_eq!(stored.quota, TEN_GIB + stored.indexed_db);

        // A worker of that site's is told the same, the opaque document not.
        let mut script =
            ResourceRequest::try_new("https://a.example/worker.js", RequestDestination::Worker)
                .unwrap();
        script.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 4,
            worker,
            parent_worker: None,
            loader: 1,
            request: script,
        }));
        host.on_message(ask(5, 1, Some(token)));
        assert_eq!(answer(5), (Some(token), Ok(stored)));
        host.on_message(ask(6, 2, None));
        assert_eq!(answer(6), (None, Ok(nothing)));
        host.on_message(ask(7, 1, Some(gone)));
        assert_eq!(answer(7), (Some(gone), Err(RequestFailure::Dropped)));
        assert!(forwarded.try_recv().is_err());

        for (request_id, loader, worker, bad) in [
            (8, 99, None, BadMessageReason::UnknownLoader),
            (9, 2, Some(token), BadMessageReason::WorkerLoaderMismatch),
        ] {
            host.on_message(ask(request_id, loader, worker));
            assert_eq!(forwarded.try_recv().ok().and_then(Result::err), Some(bad));
            assert_eq!(answer(request_id), (worker, Err(RequestFailure::Dropped)));
        }
        host.indexed_db.close();
    }

    #[test]
    fn indexed_db_scope_loader_mismatch_opaque_and_stale_loader() {
        use protocol::indexed_db::{IdbClientEvent, IdbHostRequest, IdbSource, IdbWireError};

        let (mut host, forwarded, renderer) = io_thread_host();
        let wait_event = |want_scope: u64, want_req: u64| -> IdbClientEvent {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                for (_, msg) in renderer.drain_browser_messages_for_testing() {
                    if let RendererMsg::IndexedDb {
                        worker: None,
                        scope_id,
                        event,
                    } = msg
                        && scope_id == want_scope
                    {
                        let matches_req = match &event {
                            IdbClientEvent::DatabasesResult { request_id, .. } => {
                                *request_id == want_req
                            }
                            _ => false,
                        };
                        if matches_req {
                            return event;
                        }
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for IndexedDB reply (scope={want_scope}, req={want_req})"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // Loader 1 (https://a.example) binds scope 9 and lists empty databases.
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::Databases {
                source: IdbSource::Document {
                    loader: 1,
                    scope_id: 9,
                },
                request_id: 1,
            },
        )));
        assert_eq!(
            wait_event(9, 1),
            IdbClientEvent::DatabasesResult {
                request_id: 1,
                result: Ok(
                    protocol::indexed_db::BoundedIdbDatabases::try_encode(&Vec::new()).unwrap()
                ),
            }
        );
        assert!(forwarded.try_recv().is_err());

        // Unknown loader 99 yields an immediate Abort reply without terminating.
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::Databases {
                source: IdbSource::Document {
                    loader: 99,
                    scope_id: 11,
                },
                request_id: 2,
            },
        )));
        assert_eq!(
            wait_event(11, 2),
            IdbClientEvent::DatabasesResult {
                request_id: 2,
                result: Err(IdbWireError::Abort),
            }
        );
        assert!(forwarded.try_recv().is_err());

        // Reusing scope 9 with a different loader flags a bad message.
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::Databases {
                source: IdbSource::Document {
                    loader: 2,
                    scope_id: 9,
                },
                request_id: 3,
            },
        )));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::IndexedDbLoaderMismatch)
        );

        // Opaque loader 2 on a fresh scope is rejected browser-side with Security.
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::Databases {
                source: IdbSource::Document {
                    loader: 2,
                    scope_id: 10,
                },
                request_id: 4,
            },
        )));
        assert_eq!(
            wait_event(10, 4),
            IdbClientEvent::DatabasesResult {
                request_id: 4,
                result: Err(IdbWireError::Security),
            }
        );

        // Corrupt BoundedIdbOp bytes inside SubmitOp trigger InvalidIndexedDbRequest.
        let mut raw = Vec::new();
        ipc::codec::encode(
            &protocol::BigBuffer::from(vec![0xFF_u8; 16]),
            &mut ipc::codec::NoRegions,
            &mut raw,
        )
        .unwrap();
        let corrupt_op: protocol::indexed_db::BoundedIdbOp =
            ipc::codec::decode(&raw, &mut ipc::codec::NoRegions).unwrap();
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::SubmitOp {
                source: IdbSource::Document {
                    loader: 1,
                    scope_id: 9,
                },
                transaction_id: 1,
                request_id: 5,
                op: corrupt_op,
            },
        )));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidIndexedDbRequest)
        );

        // Forgetting scope 9 clears the loader binding cleanly.
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::ForgetScope { scope_id: 9 },
        )));
        assert!(!host.idb_scopes.contains_key(&IdbScopeKey::Document(9)));

        // AckResults (even after scope teardown or with large credit) never triggers BadMessage
        // and does not alter scope bindings.
        let scopes_before = host.idb_scopes.len();
        host.on_message(routed(RendererHostMsg::IndexedDb(
            IdbHostRequest::AckResults { bytes: 1_048_576 },
        )));
        assert!(forwarded.try_recv().is_err());
        assert_eq!(host.idb_scopes.len(), scopes_before);
        host.indexed_db.close();
    }

    /// What the renderer has the browser keep is charged to it: a blob it
    /// registers, one it sends whole in a message. (A body comes by its
    /// pipe, a `blob:` URL's too: the browser keeps none of it.)
    #[test]
    fn what_a_renderer_has_kept_is_charged_to_it() {
        use protocol::blob::{BlobDataWire, BlobHostRequest, BlobPartWire, SerializedBlob};

        let (mut host, forwarded, _renderer) = io_thread_host();
        let budget = host.budget.clone();
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Register {
            client_id: 1,
            parts: vec![BlobPartWire::Data(protocol::BigBuffer::from(
                b"hello".to_vec(),
            ))],
        })));
        assert_eq!(budget.blobs.used(), 5);

        let size = crate::storage_partition::MAX_INLINE_RESOLVED_BLOB_BYTES + 1;
        let mut sent = vec![SerializedBlob {
            size: size as u64,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Data(protocol::BigBuffer::from(vec![0; size])),
        }];
        let resolved = host.resolve_wire_blobs(&mut sent, None).unwrap();
        assert_eq!(budget.blobs.used(), 5 + size as u64);
        drop(resolved);
        assert_eq!(budget.blobs.used(), 5);
        assert!(forwarded.try_recv().is_err());
    }

    /// A `blob:` URL's blob the renderer keeps is pulled into the blob
    /// storage as the URL is registered, charged to the renderer first:
    /// its loads read what was pulled, and the charge is given back once
    /// no URL stands for it. One past what the renderer has left is broken
    /// and charges nothing; one of no bytes is pulled from no one.
    #[test]
    fn a_blob_urls_blob_is_pulled_charged_to_its_renderer() {
        let (mut host, forwarded, _renderer) = io_thread_host();
        let blobs = host.budget.blobs.clone();
        let read = |host: &IoThreadHost, url: &str| {
            let request = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
            host.network
                .read_blob_url(&request, Some(&a_example_partition()))
        };
        let kept = "blob:https://a.example/kept";
        host.on_message(routed(register_blob(None, kept)));
        assert_eq!(read(&host, kept).unwrap().body.as_bytes(), &b"blob"[..]);
        assert_eq!(blobs.used(), 4);
        host.on_message(routed(RendererHostMsg::RevokeBlobUrl {
            worker: None,
            loader: 1,
            url: protocol::BoundedUrl::try_new(kept).unwrap(),
        }));
        assert!(matches!(forwarded.try_recv(), Ok(Ok(_))), "to forget it");
        assert_eq!(blobs.used(), 4, "navigations may still load it");
        host.network.forget_blob_url(&a_example_partition(), kept);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while blobs.used() != 0 {
            assert!(std::time::Instant::now() < deadline, "given back");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        let left = blobs.try_charge(blobs.limit() - 3).unwrap();
        let past = "blob:https://a.example/past";
        host.on_message(routed(register_blob(None, past)));
        assert_eq!(
            read(&host, past).unwrap_err().code,
            protocol::network::NetErrorCode::Failed
        );
        assert_eq!(blobs.used(), blobs.limit() - 3);
        drop(left);

        let empty = "blob:https://a.example/empty";
        host.on_message(routed(RendererHostMsg::RegisterBlobUrl {
            worker: None,
            loader: 1,
            url: protocol::BoundedUrl::try_new(empty).unwrap(),
            mime_type: String::new(),
            data: protocol::blob::BlobUrlData::Getter(
                ipc::getter::Getter::new(bytes::Bytes::new()),
            ),
        }));
        assert!(read(&host, empty).unwrap().body.is_empty());
        assert_eq!(blobs.used(), 0);
        assert!(forwarded.try_recv().is_err());
    }

    #[test]
    fn blob_registry_register_read_stale_worker_bad_message_and_disconnect() {
        use ::blob_storage::RendererId as BlobRendererId;
        use protocol::blob::{BlobClientEvent, BlobHostRequest, BlobPartWire, WireBlobId};
        use protocol::{DedicatedWorkerToken, WorkerToken};

        let (mut host, forwarded, renderer) = io_thread_host();
        let rid = BlobRendererId(host.renderer_id);
        let lease = host
            .blobs
            .register_bytes(bytes::Bytes::from_static(b"hello-blob"))
            .unwrap();
        let host_id = host.blobs.export_to_renderer(rid, &lease).unwrap();
        drop(lease);

        // Register a composite client alias, read a slice, and drain the returned data pipe.
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Register {
            client_id: 1,
            parts: vec![
                BlobPartWire::Blob {
                    id: host_id,
                    offset: 6,
                    len: 4,
                },
                BlobPartWire::Data(protocol::BigBuffer::from(b"!".to_vec())),
            ],
        })));
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Read {
            request_id: 11,
            worker: None,
            id: WireBlobId::Client(1),
            offset: 0,
            len: 5,
        })));
        let msgs = renderer.drain_browser_messages_for_testing();
        assert_eq!(msgs.len(), 1);
        let (_, msg) = msgs.into_iter().next().expect("blob read reply");
        let RendererMsg::Blob {
            worker: None,
            event:
                BlobClientEvent::ReadStarted {
                    request_id: 11,
                    result: Ok(5),
                    pipe: Some(mut consumer),
                },
        } = msg
        else {
            panic!("unexpected blob reply: {msg:?}");
        };
        let mut received = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while received.len() < 5 && std::time::Instant::now() < deadline {
            match consumer.read(64) {
                ipc::data_pipe::Read::Data(chunk) => received.extend_from_slice(&chunk),
                ipc::data_pipe::Read::Empty => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                ipc::data_pipe::Read::Done => break,
            }
        }
        assert_eq!(received, b"blob!");
        assert!(forwarded.try_recv().is_err());

        // Reading on behalf of an unknown/terminated worker short-circuits
        // before touching `BlobStorageContext` (so it neither spawns a reader
        // task nor reports a bad message).
        let stale_worker = WorkerToken::Dedicated(DedicatedWorkerToken([99; 16]));
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Read {
            request_id: 12,
            worker: Some(stale_worker),
            id: WireBlobId::Host(777_777),
            offset: 0,
            len: 5,
        })));
        assert!(renderer.drain_browser_messages_for_testing().is_empty());
        assert!(forwarded.try_recv().is_err());

        // Reading or dropping an ungranted blob reports `BadMessageReason::InvalidBlobRequest`;
        // the read, let go of unanswered, is told it failed.
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Read {
            request_id: 13,
            worker: None,
            id: WireBlobId::Host(777_777),
            offset: 0,
            len: 5,
        })));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidBlobRequest)
        );
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [(
                    None,
                    RendererMsg::RequestFailed {
                        id: 13,
                        worker: None,
                        reason: protocol::request::RequestFailure::Dropped,
                    }
                )]
            ),
            "{sent:?}"
        );
        // A known worker's is told on that worker's thread: none of it
        // reaches the main thread, where nothing waits for it.
        let owner = host.loaders.lock().unwrap().params[&1].clone();
        let known = WorkerToken::Dedicated(DedicatedWorkerToken([14; 16]));
        host.workers.insert(
            known,
            Worker::for_child(known, 1, &owner, false, false, None),
        );
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Read {
            request_id: 14,
            worker: Some(known),
            id: WireBlobId::Host(777_777),
            offset: 0,
            len: 5,
        })));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidBlobRequest)
        );
        assert!(renderer.drain_browser_messages_for_testing().is_empty());
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Drop {
            id: WireBlobId::Host(777_777),
        })));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidBlobRequest)
        );

        // `ForgetStorageAreas` keeps process-level blob grants alive until channel close.
        let blobs = host.blobs.clone();
        host.on_message(routed(RendererHostMsg::ForgetStorageAreas));
        assert_eq!(blobs.entry_count(), 2);

        host.on_channel_closed();
        assert_eq!(blobs.entry_count(), 0);
        blobs.close();
        assert!(blobs.closed_by(std::time::Instant::now() + std::time::Duration::from_secs(2)));
    }

    #[test]
    fn blob_test_fixture_rejected_outside_web_tests_and_nav_post_resolved_before_drop() {
        use ::blob_storage::RendererId as BlobRendererId;
        use protocol::blob::{BlobHostRequest, WireBlobId};
        use protocol::network::{PostData, RequestBodyPart};
        use protocol::renderer::BeginNavigationKind;
        use protocol::{FrameToken, LocalFrameToken};

        let (mut host, forwarded, renderer) = io_thread_host();
        // `web_tests` defaults to false: `AcquireTestBlob` is a bad message,
        // and the request is told it failed.
        host.on_message(routed(RendererHostMsg::Blob(
            BlobHostRequest::AcquireTestBlob {
                request_id: 1,
                worker: None,
                name: "secret".to_owned(),
            },
        )));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidBlobRequest)
        );
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [(
                    None,
                    RendererMsg::RequestFailed {
                        id: 1,
                        worker: None,
                        ..
                    }
                )]
            ),
            "{sent:?}"
        );

        // Forged `resolved_token` on navigation `PostData` is rejected on the IO thread.
        let mut forged = PostData::inline("text/plain".to_owned(), protocol::BigBuffer::default());
        forged.resolved_token = Some(42);
        let frame = LocalFrameToken([1; 16]);
        host.on_message(routed(RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(frame),
            initiator: frame,
            id: 1,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new("https://example.test/upload").unwrap(),
                replace: false,
                post_data: Some(forged),
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: true,
            referrer_policy: Default::default(),
        }));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidPostData)
        );

        // `BeginNavigation` with structured blob parts pins the `BlobLease` in
        // FIFO order on the IO thread even when `Drop` immediately follows.
        let rid = BlobRendererId(host.renderer_id);
        let lease = host
            .blobs
            .register_bytes(bytes::Bytes::from_static(b"payload"))
            .unwrap();
        let host_id = host.blobs.export_to_renderer(rid, &lease).unwrap();
        drop(lease);
        let post = PostData {
            content_type: "multipart/form-data; boundary=abc".to_owned(),
            body: protocol::BigBuffer::default(),
            parts: vec![
                RequestBodyPart::Data(protocol::BigBuffer::from(b"pre-".to_vec())),
                RequestBodyPart::Blob {
                    id: host_id,
                    offset: 0,
                    len: 7,
                },
            ],
            resolved_token: None,
        };
        host.on_message(routed(RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(frame),
            initiator: frame,
            id: 2,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new("https://example.test/upload").unwrap(),
                replace: false,
                post_data: Some(post),
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: true,
            referrer_policy: Default::default(),
        }));
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Drop {
            id: host_id,
        })));
        let forwarded_msg = forwarded.try_recv().unwrap().unwrap();
        let token = match forwarded_msg.msg {
            RendererHostMsg::BeginNavigation {
                kind:
                    BeginNavigationKind::To {
                        post_data: Some(post),
                        ..
                    },
                ..
            } => post.resolved_token.expect("resolved token assigned"),
            other => panic!("unexpected forwarded msg: {other:?}"),
        };
        assert_eq!(host.blobs.entry_count(), 1);
        let upload = host
            .resolved_post_bodies
            .take(token)
            .expect("resolved post body present")
            .expect("non-broken upload");
        assert_eq!(upload.len(), 11);
        drop(upload);
        assert_eq!(host.blobs.entry_count(), 0);
        // Unknown wire blob ID in `BeginNavigation.post_data.parts` reports `InvalidBlobRequest`.
        let bad_post = PostData {
            content_type: "multipart/form-data; boundary=abc".to_owned(),
            body: protocol::BigBuffer::default(),
            parts: vec![RequestBodyPart::Blob {
                id: WireBlobId::Host(999_999),
                offset: 0,
                len: 1,
            }],
            resolved_token: None,
        };
        host.on_message(routed(RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(frame),
            initiator: frame,
            id: 3,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new("https://example.test/upload").unwrap(),
                replace: false,
                post_data: Some(bad_post),
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: true,
            referrer_policy: Default::default(),
        }));
        assert_eq!(
            forwarded.try_recv().ok().and_then(Result::err),
            Some(BadMessageReason::InvalidBlobRequest)
        );
        host.blobs.close();
    }

    #[test]
    fn websocket_host_enforces_loader_authority_limits_utf8_and_bad_messages() {
        use protocol::websocket::{
            BoundedWebSocketChunk, BoundedWebSocketCloseReason, BoundedWebSocketProtocols,
            MAX_WEBSOCKETS_PER_RENDERER, WebSocketClientEvent, WebSocketHostRequest,
            WebSocketMessageKind,
        };
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::time::Duration;

        let empty_protocols = || BoundedWebSocketProtocols::try_encode(&Vec::new()).unwrap();
        let empty_reason = BoundedWebSocketCloseReason::default;
        let bounded_chunk = |bytes: Vec<u8>| BoundedWebSocketChunk::try_new(bytes).unwrap();

        let (mut host, forwarded, to_renderer) = io_thread_host();
        let next_bad = || {
            forwarded
                .recv_timeout(Duration::from_secs(1))
                .ok()
                .and_then(Result::err)
        };
        let mut pending_ws = std::collections::VecDeque::new();
        let mut recv_ws = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(item) = pending_ws.pop_front() {
                    return item;
                }
                for (_, msg) in to_renderer.drain_browser_messages_for_testing() {
                    if let RendererMsg::WebSocket { worker, event } = msg {
                        pending_ws.push_back((worker, event));
                    }
                }
                if let Some(item) = pending_ws.pop_front() {
                    return item;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for WebSocket event"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // Unknown loader is rejected with UnknownLoader.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: 1,
                loader: 999,
                worker: None,
                url: protocol::BoundedUrl::try_new("ws://127.0.0.1:9999/").unwrap(),
                protocols: empty_protocols(),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::UnknownLoader));

        // Malformed scheme, fragment, and duplicate subprotocol report InvalidWebSocketRequest.
        for (url, protocols) in [
            ("http://127.0.0.1:9999/", vec![]),
            ("ws://127.0.0.1:9999/#frag", vec![]),
            (
                "ws://127.0.0.1:9999/",
                vec!["dup".to_owned(), "dup".to_owned()],
            ),
        ] {
            host.on_message(routed(RendererHostMsg::WebSocket(
                WebSocketHostRequest::Open {
                    socket_id: 2,
                    loader: 1,
                    worker: None,
                    url: protocol::BoundedUrl::try_new(url).unwrap(),
                    protocols: BoundedWebSocketProtocols::try_encode(&protocols).unwrap(),
                },
            )));
            assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        }

        // Operations targeting an unknown socket ID report InvalidWebSocketRequest.
        for req in [
            WebSocketHostRequest::SendChunk {
                socket_id: 404,
                kind: WebSocketMessageKind::Text,
                fin: true,
                data: BoundedWebSocketChunk::new(),
            },
            WebSocketHostRequest::Close {
                socket_id: 404,
                code: Some(1000),
                reason: empty_reason(),
            },
            WebSocketHostRequest::Abort { socket_id: 404 },
        ] {
            host.on_message(routed(RendererHostMsg::WebSocket(req)));
            assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        }

        // Spin up a raw RFC 6455 loopback server that records the Origin header
        // injected by the browser and keeps the socket open.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (origin_tx, origin_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 4096];
            let n = stream.read(&mut req_buf).unwrap();
            let req = String::from_utf8_lossy(&req_buf[..n]).into_owned();
            let mut key = String::new();
            let mut origin = String::new();
            for line in req.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("sec-websocket-key") {
                        key = v.trim().to_owned();
                    } else if k.eq_ignore_ascii_case("origin") {
                        origin = v.trim().to_owned();
                    }
                }
            }
            let _ = origin_tx.send(origin);
            let accept = tungstenite_accept_for_test(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        // Open socket 10 on loader 1 (`https://a.example/`) targeting loopback `ws://127.0.0.1`.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: 10,
                loader: 1,
                worker: None,
                url: protocol::BoundedUrl::try_new(format!("ws://{addr}/chat")).unwrap(),
                protocols: empty_protocols(),
            },
        )));
        assert_eq!(
            origin_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "https://a.example"
        );
        match recv_ws() {
            (None, WebSocketClientEvent::Opened { socket_id: 10, .. }) => {}
            other => panic!("expected Opened for socket 10, got {other:?}"),
        }

        // Duplicate live socket ID and invalid close arguments trigger InvalidWebSocketRequest
        // (oversized chunks > 256 KiB and reasons > 123 B are now statically
        // rejected at wire decode by `BoundedWebSocketChunk` / `BoundedWebSocketCloseReason`).
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: 10,
                loader: 1,
                worker: None,
                url: protocol::BoundedUrl::try_new(format!("ws://{addr}/dup")).unwrap(),
                protocols: empty_protocols(),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        for (code, reason) in [
            (Some(1001), empty_reason()),
            (
                None,
                BoundedWebSocketCloseReason::try_new("no-code".to_owned()).unwrap(),
            ),
        ] {
            host.on_message(routed(RendererHostMsg::WebSocket(
                WebSocketHostRequest::Close {
                    socket_id: 10,
                    code,
                    reason,
                },
            )));
            assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        }

        // Start a fragmented Text frame, then verify opcode switch, invalid UTF-8,
        // and Close before `fin` all report InvalidWebSocketRequest.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id: 10,
                kind: WebSocketMessageKind::Text,
                fin: false,
                data: bounded_chunk(vec![0xE2]),
            },
        )));
        assert!(forwarded.try_recv().is_err());
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id: 10,
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data: BoundedWebSocketChunk::new(),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id: 10,
                kind: WebSocketMessageKind::Text,
                fin: true,
                data: bounded_chunk(vec![0xFF]),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Close {
                socket_id: 10,
                code: Some(1000),
                reason: empty_reason(),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        // Renderer-initiated Abort removes socket 10 immediately without
        // leaking a retirement entry; a subsequent SendChunk after client Abort
        // is rejected as InvalidWebSocketRequest.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Abort { socket_id: 10 },
        )));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id: 10,
                kind: WebSocketMessageKind::Text,
                fin: true,
                data: bounded_chunk(b"late".to_vec()),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        // Enforce `MAX_WEBSOCKETS_PER_RENDERER`: the 256th socket receives a
        // failed Closed event instead of terminating the renderer.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_addr = silent.local_addr().unwrap();
        // Sending before `Opened` on socket 100 triggers InvalidWebSocketRequest.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: 100,
                loader: 1,
                worker: None,
                url: protocol::BoundedUrl::try_new(format!("ws://{silent_addr}/hold")).unwrap(),
                protocols: empty_protocols(),
            },
        )));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id: 100,
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data: bounded_chunk(vec![1u8; 4]),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        let mut _guards = Vec::new();
        for offset in 1..MAX_WEBSOCKETS_PER_RENDERER {
            let (pending, guard) = net::WebSocketHandle::pending_for_test();
            let worker = (offset == 1).then_some(WorkerToken::Dedicated(dedicated(77)));
            host.websockets
                .insert_pending_for_test(100 + offset as u64, worker, pending);
            _guards.push(guard);
        }
        assert_eq!(host.websockets.active_count(), MAX_WEBSOCKETS_PER_RENDERER);
        let overflow_id = 100 + MAX_WEBSOCKETS_PER_RENDERER as u64;
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: overflow_id,
                loader: 1,
                worker: None,
                url: protocol::BoundedUrl::try_new(format!("ws://{silent_addr}/overflow")).unwrap(),
                protocols: empty_protocols(),
            },
        )));
        let overflow_epoch = loop {
            if let (
                None,
                WebSocketClientEvent::Closed {
                    socket_id,
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    retire_epoch,
                    ..
                },
            ) = recv_ws()
                && socket_id == overflow_id
            {
                break retire_epoch;
            }
        };
        assert!(overflow_epoch > 0);
        assert!(forwarded.try_recv().is_err());

        // `DedicatedWorkerGone` drops sockets owned by that worker alone and
        // retires their IDs so a racing Close from the worker is absorbed.
        let worker_token = WorkerToken::Dedicated(dedicated(77));
        host.on_message(routed(RendererHostMsg::DedicatedWorkerGone {
            worker: dedicated(77),
        }));
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                msg: RendererHostMsg::DedicatedWorkerGone { .. },
                ..
            }))
        ));
        assert_eq!(
            host.websockets.active_count(),
            MAX_WEBSOCKETS_PER_RENDERER - 1
        );
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Close {
                socket_id: 101,
                code: Some(1000),
                reason: empty_reason(),
            },
        )));
        assert!(forwarded.try_recv().is_err());

        // A worker `Open` racing after `DedicatedWorkerGone` receives a failed
        // `Closed` (dropped by the renderer router if the worker route is gone)
        // and enters the retirement set so its subsequent `Close` / `Abort` is
        // absorbed until `WorkerDone` reclaims it.
        let racing_worker_socket = overflow_id + 1;
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Open {
                socket_id: racing_worker_socket,
                loader: 1,
                worker: Some(worker_token),
                url: protocol::BoundedUrl::try_new(format!("ws://{silent_addr}/raced")).unwrap(),
                protocols: empty_protocols(),
            },
        )));
        assert!(forwarded.try_recv().is_err());
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Close {
                socket_id: racing_worker_socket,
                code: Some(1000),
                reason: empty_reason(),
            },
        )));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Abort {
                socket_id: racing_worker_socket,
            },
        )));
        assert!(forwarded.try_recv().is_err());

        // Sending a racing Close for the rejected overflow socket does not report BadMessage.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Close {
                socket_id: overflow_id,
                code: Some(1000),
                reason: empty_reason(),
            },
        )));
        assert!(forwarded.try_recv().is_err());

        // Main-thread `AckEpoch` reclaims only main-thread retired sockets;
        // worker retired sockets stay protected until `WorkerDone`.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: overflow_epoch,
            },
        )));
        assert!(forwarded.try_recv().is_err());
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Close {
                socket_id: overflow_id,
                code: Some(1000),
                reason: empty_reason(),
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Abort {
                socket_id: racing_worker_socket,
            },
        )));
        assert!(forwarded.try_recv().is_err());

        // `WorkerDone` reclaims the worker's retired bucket; subsequent use is
        // rejected as InvalidWebSocketRequest.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::WorkerDone {
                worker: worker_token,
            },
        )));
        assert!(forwarded.try_recv().is_err());
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::Abort {
                socket_id: racing_worker_socket,
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        // Forged future `AckEpoch` is rejected.
        host.on_message(routed(RendererHostMsg::WebSocket(
            WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: overflow_epoch + 1,
            },
        )));
        assert_eq!(next_bad(), Some(BadMessageReason::InvalidWebSocketRequest));

        // Dropping `IoThreadHost` aborts every remaining socket immediately.
        let shared_ws = host.websockets.clone();
        drop(host);
        assert_eq!(shared_ws.active_count(), 0);
        let _ = release_tx.send(());
        let _ = server.join();
    }

    #[test]
    fn broadcast_channel_host_authorizes_loaders_workers_and_opaque_worker_inheritance() {
        use protocol::broadcast_channel::{BroadcastChannelHostRequest, ChannelName};

        let (mut host, forwarded, _renderer) = io_thread_host();
        let opaque_origin = url::Origin::new_opaque();
        let opaque_loader = LoaderParams {
            top_frame: net::TopFrameId::unique(),
            reporting_source: None,
            document_url: String::new(),
            reporting_target: None,
            permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                None,
                &[],
                Vec::new(),
                opaque_origin.clone(),
            )),
            top_level_origin: None,
            top_level_credentials: None,
            origin: opaque_origin.clone(),
            storage_key: site::StorageKey::first_party(&opaque_origin),
            trusted: opaque_context(&host.loaders.lock().unwrap().params[&1].trusted),
            policy_container: net::policy_container::PolicyContainer::default(),
            isolation: None,
        };
        host.loaders
            .lock()
            .unwrap()
            .params
            .insert(50, opaque_loader.clone());

        // Non-data (`blob:`) child worker created by an opaque document
        // inherits the exact same `Origin::Opaque` and `StorageKey`.
        let w_blob = worker_token(80);
        let blob_worker = Worker::for_child(w_blob, 50, &opaque_loader, true, false, None);
        assert_eq!(blob_worker.params.storage_key, opaque_loader.storage_key);
        assert_eq!(blob_worker.params.origin, opaque_loader.origin);
        assert!(blob_worker.opaque);

        // A `data:` child worker gets a fresh distinct `Origin::Opaque`.
        let w_data = worker_token(81);
        let data_worker = Worker::for_child(w_data, 50, &opaque_loader, true, true, Some(w_data));
        assert_ne!(data_worker.params.storage_key, opaque_loader.storage_key);
        assert_ne!(data_worker.params.origin, opaque_loader.origin);
        assert!(data_worker.opaque);

        // An opaque child worker whose owner has a tuple loader (e.g. a
        // sandboxed initial `about:blank` borrowing its parent's tuple loader)
        // must never inherit the tuple origin even when `fresh_opaque == false`.
        let tuple_owner = host.loaders.lock().unwrap().params[&1].clone();
        let sandboxed_child =
            Worker::for_child(worker_token(82), 1, &tuple_owner, true, false, None);
        assert!(!sandboxed_child.params.origin.is_tuple());
        assert_ne!(sandboxed_child.params.storage_key, tuple_owner.storage_key);

        host.workers.insert(w_blob, blob_worker);

        // Invalid wire check (`channel_id == 0`) reports InvalidBroadcastChannelRequest.
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Register {
                channel_id: 0,
                loader: 1,
                worker: None,
                opaque_scope: None,
                name: ChannelName::try_new("x").unwrap(),
            },
        )));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::InvalidBroadcastChannelRequest)
        );

        // Unknown loader reports UnknownLoader.
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Register {
                channel_id: 1,
                loader: 999,
                worker: None,
                opaque_scope: None,
                name: ChannelName::try_new("x").unwrap(),
            },
        )));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::UnknownLoader)
        );

        // Worker with mismatched creator_loader reports WorkerLoaderMismatch.
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Register {
                channel_id: 2,
                loader: 1,
                worker: Some(w_blob),
                opaque_scope: None,
                name: ChannelName::try_new("x").unwrap(),
            },
        )));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::WorkerLoaderMismatch)
        );

        // Authorized register + post + unregister succeeds cleanly with no BadMessage.
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Register {
                channel_id: 10,
                loader: 50,
                worker: None,
                opaque_scope: None,
                name: ChannelName::try_new("opaque-room").unwrap(),
            },
        )));
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Register {
                channel_id: 11,
                loader: 50,
                worker: Some(w_blob),
                opaque_scope: None,
                name: ChannelName::try_new("opaque-room").unwrap(),
            },
        )));
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::PostMessage {
                channel_id: 10,
                local_token: Some(1),
                message: protocol::renderer::CloneableMessage::default(),
            },
        )));
        host.on_message(routed(RendererHostMsg::BroadcastChannel(
            BroadcastChannelHostRequest::Unregister { channel_id: 10 },
        )));
        assert!(forwarded.try_recv().is_err());
    }

    fn tungstenite_accept_for_test(key: &str) -> String {
        // RFC 6455 §4.2.2 test-only SHA-1 + base64 computation without pulling extra crates.
        let mut msg = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").into_bytes();
        let bit_len = (msg.len() as u64) * 8;
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());
        let mut h = [
            0x6745_2301u32,
            0xEFCD_AB89,
            0x98BA_DCFE,
            0x1032_5476,
            0xC3D2_E1F0,
        ];
        let (blocks, _) = msg.as_chunks::<64>();
        for chunk in blocks {
            let mut w = [0u32; 80];
            let (words, _) = chunk.as_chunks::<4>();
            for (i, &word) in words.iter().enumerate() {
                w[i] = u32::from_be_bytes(word);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let [mut a, mut b, mut c, mut d, mut e] = h;
            for (i, &wi) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                    20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                    _ => (b ^ c ^ d, 0xCA62_C1D6),
                };
                let temp = a
                    .rotate_left(5)
                    .wrapping_add(f)
                    .wrapping_add(e)
                    .wrapping_add(k)
                    .wrapping_add(wi);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = temp;
            }
            for (slot, delta) in h.iter_mut().zip([a, b, c, d, e]) {
                *slot = slot.wrapping_add(delta);
            }
        }
        let mut digest = [0u8; 20];
        for (i, word) in h.iter().enumerate() {
            digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(28);
        for chunk in digest.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
            let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    /// An `IoThreadHost` with no renderer and no thread: what it passes
    /// on, and the renderer's end of its queue (kept, so sends reach it).
    fn io_thread_host() -> (
        IoThreadHost,
        crossbeam_channel::Receiver<Result<Routed<RendererHostMsg>, BadMessageReason>>,
        renderer::RendererReceiver,
    ) {
        io_thread_host_of(7, crate::port_router::PortRouting::default())
    }

    /// The IO-side host of renderer `renderer_id`, its ports `ports`'s.
    fn io_thread_host_of(
        renderer_id: u64,
        ports: crate::port_router::PortRouting,
    ) -> (
        IoThreadHost,
        crossbeam_channel::Receiver<Result<Routed<RendererHostMsg>, BadMessageReason>>,
        renderer::RendererReceiver,
    ) {
        let (to_renderer, _to_compositor, from_browser) = renderer::channel();
        let (forward, forwarded) = crossbeam_channel::unbounded();
        let request_ids = Arc::new(RequestIds::default());
        ports.renderer_started(
            RendererId(renderer_id),
            to_renderer.clone(),
            request_ids.clone(),
        );
        let network = NetworkContext::start(net::NetworkContextParams::default()).unwrap();
        let blobs = ::blob_storage::BlobStorageContext::new(network.runtime_handle());
        let live_renderers = crate::storage_partition::LiveRendererGate::default();
        live_renderers.register(renderer_id, to_renderer.clone());
        let broadcast_channels = crate::broadcast_channel::BroadcastChannelService::new(
            blobs.clone(),
            live_renderers.clone(),
        );
        broadcast_channels.renderer_started(renderer_id, to_renderer.clone());
        let indexed_db = crate::indexed_db::IndexedDbHost::new(
            &crate::Profile::in_memory(),
            blobs.clone(),
            live_renderers.clone(),
        );
        let host = IoThreadHost {
            ports,
            broadcast_channels,
            renderer_id,
            relays: crate::relay_contents::RelayContents::new(network.runtime_handle()),
            network,
            blobs,
            live_renderers,
            test_blobs: crate::storage_partition::TestBlobRegistry::default(),
            resolved_post_bodies: crate::storage_partition::ResolvedPostBodies::default(),
            resolved_blobs: crate::storage_partition::ResolvedBlobStore::default(),
            web_tests: false,
            dom_storage: crate::dom_storage::DomStorageContext::new(&crate::Profile::in_memory())
                .unwrap(),
            indexed_db,
            idb_scopes: HashMap::new(),
            to_renderer,
            request_ids,
            fonts: None,
            file_access: Arc::new(AtomicBool::new(false)),
            queue_full: Arc::new(AtomicBool::new(false)),
            budget: RendererBudget::new(),
            loaders: Arc::new(Mutex::new(loaders())),
            names: crate::name_changes::NameChanges::default(),
            audio: crate::AudioService::silent(),
            audio_asked: false,
            forward: Arc::new(move |msg| {
                let _ = forward.send(msg);
            }),
            loads: Loads::default(),
            websockets: crate::websocket::WebSockets::default(),
            workers: HashMap::new(),
        };
        (host, forwarded, from_browser)
    }

    /// Sound that never ends, and what becomes of it.
    struct Steady(std::sync::mpsc::Sender<media::AudioEvent>);

    impl media::AudioSource for Steady {
        fn render(&self, _: u32, frames: u32, samples: &mut Vec<f32>) -> media::Rendered {
            samples.resize(frames as usize, 0.5);
            media::Rendered::All
        }

        fn event(&self, event: media::AudioEvent) {
            let _ = self.0.send(event);
        }
    }

    /// A renderer in the browser's process has the channel one in its own has.
    #[test]
    fn a_renderer_in_this_process_plays_over_a_channel_it_asks_for_once() {
        let (mut host, forwarded, from_browser) = io_thread_host();
        let (heard_sender, heard) = std::sync::mpsc::sync_channel(1);
        let listener = move |frames: &[audio::StereoFrame]| {
            if frames.contains(&[0.5; 2]) {
                let _ = heard_sender.try_send(());
            }
        };
        host.audio =
            crate::AudioService::new(Box::new(audio::FakeAudioManager::new(48_000, listener)));

        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let output = renderer::AudioOutput::new(to_browser.into());
        from_browser.set_audio_output_for_testing(output.clone());
        let (events, becomes) = std::sync::mpsc::channel();
        let format = protocol::audio::AudioFormat {
            sample_rate: 48_000,
            channels: 1,
        };
        let stream = output.open(format, Arc::new(Steady(events))).unwrap();
        assert!(media::AudioSink::play(&stream));
        host.on_message(from_renderer.try_recv().unwrap());
        heard.recv().unwrap();
        assert!(matches!(
            becomes.recv(),
            Ok(media::AudioEvent::Playing { frame: 0, .. })
        ));
        assert_eq!(host.budget.playing_sounds.used(), 1);
        // It isn't the main thread's, nor the UI thread's.
        assert!(from_browser.drain_browser_messages_for_testing().is_empty());
        assert!(forwarded.try_recv().is_err());

        host.on_message(routed(RendererHostMsg::RequestAudioChannel));
        assert_eq!(
            forwarded.try_recv().unwrap().unwrap_err(),
            BadMessageReason::SecondAudioChannel
        );
    }

    #[test]
    fn a_renderer_there_is_no_channel_for_is_told() {
        let (mut host, forwarded, from_browser) = io_thread_host();
        host.audio = crate::AudioService::failed();
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let output = renderer::AudioOutput::new(to_browser.into());
        from_browser.set_audio_output_for_testing(output.clone());
        let (events, becomes) = std::sync::mpsc::channel();
        let format = protocol::audio::AudioFormat {
            sample_rate: 48_000,
            channels: 1,
        };
        let stream = output.open(format, Arc::new(Steady(events))).unwrap();
        assert!(media::AudioSink::play(&stream));
        host.on_message(from_renderer.try_recv().unwrap());
        assert_eq!(becomes.try_recv(), Ok(media::AudioEvent::NoRoom));
        assert!(forwarded.try_recv().is_err());
    }

    /// What is wrong with its sound is told as what is wrong with any message,
    /// from the thread that reads that.
    #[test]
    fn a_renderers_sound_that_is_wrong_is_a_bad_message() {
        let (mut host, forwarded, from_browser) = io_thread_host();
        let (to_browser, _from_renderer) = crossbeam_channel::unbounded();
        from_browser.set_audio_output_for_testing(renderer::AudioOutput::new(to_browser.into()));
        host.on_message(routed(RendererHostMsg::RequestAudioChannel));
        assert!(forwarded.try_recv().is_err());
        // The output hadn't asked, so it let go of its end, which is no
        // renderer's fault.
        host.on_message(routed(RendererHostMsg::RequestAudioChannel));
        assert_eq!(
            forwarded.try_recv().unwrap().unwrap_err(),
            BadMessageReason::SecondAudioChannel
        );

        let (host, forwarded, _from_browser) = io_thread_host();
        assert!(host.audio.start());
        let (ours, theirs) = ipc::platform::channel_to_self().unwrap();
        let forward = Arc::clone(&host.forward);
        let playing = Arc::clone(&host.budget.playing_sounds);
        host.audio
            .connect(RendererId(7), ours, playing, move |reason| {
                forward(Err(reason))
            });
        let end = crate::audio_service::tests::End::new(theirs);
        let play = protocol::audio::AudioHostRequest::Play {
            stream: protocol::audio::AudioStreamId(1),
        };
        end.link.send(protocol::audio::TO_BROWSER, &play).unwrap();
        assert_eq!(
            forwarded.recv().unwrap().unwrap_err(),
            BadMessageReason::AudioRequest(audio::BadAudioRequest::NoStream)
        );
    }

    fn blob_loads(host: &IoThreadHost, url: &str) -> bool {
        blob_loads_in(host, &a_example_partition(), url)
    }

    fn blob_loads_in(host: &IoThreadHost, partition: &BlobPartition, url: &str) -> bool {
        let request = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
        host.network
            .read_blob_url(&request, Some(partition))
            .is_ok()
    }

    fn register_blob(worker: Option<WorkerToken>, url: &str) -> RendererHostMsg {
        register_blob_through(worker, 1, url)
    }

    fn register_blob_through(
        worker: Option<WorkerToken>,
        loader: u64,
        url: &str,
    ) -> RendererHostMsg {
        RendererHostMsg::RegisterBlobUrl {
            worker,
            loader,
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            mime_type: "text/plain".to_owned(),
            data: protocol::blob::BlobUrlData::Getter(ipc::getter::Getter::new(
                bytes::Bytes::from_static(b"blob"),
            )),
        }
    }

    /// A keepalive request goes on when its client goes (its document, as
    /// the renderer says of each load it lets go of, or its renderer): the
    /// browser follows the redirects the renderer would have. One script
    /// aborts stops, as one that isn't keepalive does with its client.
    #[test]
    fn a_keepalive_request_outlives_its_client() {
        use net::test_server::{Route, TestServer};
        let hop = |n: u8| {
            [
                (format!("/a{n}"), Route::redirect(302, &format!("/b{n}"))),
                (format!("/b{n}"), Route::ok("text/plain", "b")),
            ]
        };
        let server =
            TestServer::start((1..=4).flat_map(hop).collect()).expect("test server starts");
        let asked = |path: &str| server.requests().iter().any(|r| r.target == path);
        let until = |path: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !asked(path) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{path} wasn't asked for"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let (mut host, _forwarded, _renderer) = io_thread_host();
        let start = |host: &IoThreadHost, n: u8, keepalive: bool| {
            let mut request =
                ResourceRequest::try_new(server.url(&format!("/a{n}")), RequestDestination::Empty)
                    .unwrap();
            request.keepalive = keepalive;
            let partition = a_example_partition();
            fetch_for_renderer(
                &host.network,
                &partition,
                &host.file_access,
                &host.to_renderer,
                &host.loads,
                LoadKey::Resource {
                    worker: None,
                    request_id: u64::from(n),
                },
                request,
                net::LoadOptions::default(),
                None,
                Arc::default(),
            );
        };
        let cancel = |n: u8, client_gone| {
            routed(RendererHostMsg::CancelResource {
                request_id: u64::from(n),
                worker: None,
                client_gone,
            })
        };
        // Each waits at its redirect, which no renderer follows.
        start(&host, 1, true);
        start(&host, 2, false);
        start(&host, 3, true);
        start(&host, 4, true);
        for n in 1..=4 {
            until(&format!("/a{n}"));
        }
        // Script aborted the first; the second's document went, and it
        // isn't keepalive: both stop where they are.
        host.on_message(cancel(1, false));
        host.on_message(cancel(2, true));
        // The third's document went: it goes on.
        host.on_message(cancel(3, true));
        until("/b3");
        // The fourth's renderer went: its partition's network service
        // stays (here, held as the partition holds it).
        let _network = host.network.clone();
        host.on_channel_closed();
        until("/b4");
        assert!(!asked("/b1") && !asked("/b2"));
    }

    /// A sync load's violations past the bound keep the latest: its last
    /// redirect's, which say why it ended.
    #[test]
    fn a_sync_loads_violations_past_the_bound_keep_the_latest() {
        let violation = |n: usize| WireCspViolation {
            effective_directive: protocol::BoundedString::try_new("connect-src").unwrap(),
            original_policy: protocol::BoundedString::try_new(n.to_string()).unwrap(),
            report_only: false,
            blocked_url: protocol::BoundedString::try_new("https://a.example/").unwrap(),
            message: protocol::BoundedString::default(),
            allow_report_uri: false,
        };
        let most = site::csp::MAX_POLICIES;
        for count in [0, 1, most, most + 1, most * 2] {
            let kept = wire_violations((0..count).map(violation).collect());
            let texts: Vec<&str> = kept
                .iter()
                .map(|violation| violation.original_policy.as_str())
                .collect();
            let expected: Vec<String> = (count.saturating_sub(most)..count)
                .map(|n| n.to_string())
                .collect();
            assert_eq!(texts, expected, "{count}");
        }
    }

    /// The messages the renderer is sent, until one `done` says is the
    /// last to wait for.
    fn sent_until(
        renderer: &renderer::RendererReceiver,
        done: impl Fn(&RendererMsg) -> bool,
    ) -> Vec<RendererMsg> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut sent = Vec::new();
        loop {
            sent.extend(
                renderer
                    .drain_browser_messages_for_testing()
                    .into_iter()
                    .map(|(_, msg)| msg),
            );
            if sent.iter().any(&done) {
                return sent;
            }
            assert!(std::time::Instant::now() < deadline, "{sent:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The redirects the browser follows itself are asked of the document's
    /// policies, as the renderer asks of the others': a sync load's, whose
    /// answer tells what they found (one refused ends it as a network
    /// error; one only reported goes on; a source's path doesn't count
    /// once redirected); an `EventSource`'s, told as a
    /// part of its load before how it ended; a keepalive request's once its
    /// client has gone, told to no one. One whose redirects the renderer
    /// follows is asked nothing here.
    #[test]
    fn the_redirects_the_browser_follows_are_asked_of_the_documents_policies() {
        use net::test_server::{Route, TestServer};
        use protocol::network::{EventSourceRequest, RequestMode};

        // A script, which ORB lets the no-cors loads below have: what they
        // find past the redirect is CSP's to say, not ORB's.
        let other = TestServer::start(HashMap::from([(
            "/x".to_owned(),
            Route::ok("text/javascript", "x;"),
        )]))
        .expect("test server starts");
        let away = other.url("/x");
        let server = TestServer::start(HashMap::from([
            ("/away".to_owned(), Route::redirect(302, &away)),
            ("/home".to_owned(), Route::redirect(302, "/here")),
            ("/here".to_owned(), Route::ok("text/plain", "here")),
        ]))
        .expect("test server starts");
        let others_asked = || other.requests().len();
        let document = url::Url::parse(&server.url("/")).unwrap();
        let origin = document.origin();
        let origin_str = origin.ascii_serialization();
        let (mut host, forwarded, renderer) = io_thread_host();
        // Loader 10's document enforces `connect-src 'self'`; 11's only
        // reports it; 12's also allows a path of the other origin's, which
        // a redirect's URL matches whatever its path (CSP3's "does url
        // match expression in origin with redirect count").
        let elsewhere = format!("connect-src 'self' {}", other.url("/elsewhere"));
        for (loader, header, policy) in [
            (10, "content-security-policy", "connect-src 'self'"),
            (
                11,
                "content-security-policy-report-only",
                "connect-src 'self'",
            ),
            (12, "content-security-policy", elsewhere.as_str()),
        ] {
            host.loaders.lock().unwrap().params.insert(
                loader,
                LoaderParams {
                    top_frame: net::TopFrameId::unique(),
                    reporting_source: None,
                    document_url: document.as_str().to_owned(),
                    reporting_target: None,
                    isolation: None,
                    permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                        None,
                        &[],
                        Vec::new(),
                        origin.clone(),
                    )),
                    top_level_origin: Some(origin.clone()),
                    top_level_credentials: None,
                    storage_key: site::StorageKey::first_party(&origin),
                    origin: origin.clone(),
                    trusted: TrustedParams {
                        site_for_cookies: Some(origin_str.clone()),
                        top_frame_site: Some(origin_str.clone()),
                        frame_site: Some(origin_str.clone()),
                        initiator: Some(origin_str.clone()),
                        ..TrustedParams::default()
                    },
                    policy_container: net::policy_container::PolicyContainer {
                        content_security_policies: site::csp::of_headers(
                            &site::csp::SelfSource::of_url(&document),
                            &[(header.to_owned(), policy.to_owned())],
                        )
                        .into(),
                        ..net::policy_container::PolicyContainer::default()
                    },
                },
            );
        }
        let request = |path: &str| {
            let mut request =
                ResourceRequest::try_new(server.url(path), RequestDestination::Empty).unwrap();
            request.initiator = Some(origin_str.clone());
            request
        };
        let blocked = |status: &Option<NetError>| matches!(status, Some(error) if error.code == NetErrorCode::BlockedByCsp);
        let the_one = |violations: &WireCspViolations, report_only: bool| {
            let [violation] = violations.as_slice() else {
                panic!("{violations:?}");
            };
            assert_eq!(violation.effective_directive.as_str(), "connect-src");
            assert_eq!(violation.report_only, report_only);
            assert_eq!(violation.blocked_url.as_str(), server.url("/away"));
            assert!(violation.message.contains(&away), "{}", violation.message);
        };

        // Sync loads.
        let mut sync = |request_id, loader, path: &str| {
            renderer.expect_reply_for_testing(request_id);
            host.on_message(routed(RendererHostMsg::FetchResourceSync {
                request_id,
                loader,
                request: request(path),
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let replies = renderer.take_replies_for_testing();
                if let [
                    RendererMsg::SyncResourceResponse {
                        redirects,
                        violations,
                        result,
                        ..
                    },
                ] = replies.as_slice()
                {
                    let result = result
                        .as_ref()
                        .map(|response| response.body.to_vec())
                        .map_err(|error| Some(error.clone()));
                    return (redirects.len(), violations.clone(), result);
                }
                assert!(replies.is_empty(), "{replies:?}");
                assert!(
                    std::time::Instant::now() < deadline,
                    "{path} wasn't answered"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let (hops, violations, result) = sync(1, 10, "/away");
        assert_eq!(hops, 0);
        the_one(&violations, false);
        assert!(blocked(&result.err().unwrap()));
        assert_eq!(others_asked(), 0, "refused, not asked for");
        let (hops, violations, result) = sync(2, 11, "/away");
        assert_eq!(hops, 1);
        the_one(&violations, true);
        assert!(result.is_ok(), "went on: {result:?}");
        assert_eq!(others_asked(), 1);
        let (hops, violations, result) = sync(3, 10, "/home");
        assert_eq!((hops, violations.len()), (1, 0));
        assert_eq!(result.unwrap(), b"here");
        let (hops, violations, result) = sync(8, 12, "/away");
        assert_eq!((hops, violations.len()), (1, 0));
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(others_asked(), 2);

        // An `EventSource`'s: what it found, then how it ended.
        let mut events = request("/away");
        events.mode = RequestMode::Cors;
        events.stream_response = true;
        events.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
        events.event_source = Some(EventSourceRequest {
            last_event_id: None,
        });
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 4,
            worker: None,
            loader: 10,
            request: events,
        }));
        let sent = sent_until(&renderer, |msg| {
            matches!(msg, RendererMsg::ResourceComplete { request_id: 4, .. })
        });
        let [
            RendererMsg::ContentSecurityPolicyViolations {
                request_id: 4,
                worker: None,
                violations,
            },
            RendererMsg::ResourceComplete {
                request_id: 4,
                status,
                ..
            },
        ] = sent.as_slice()
        else {
            panic!("{sent:?}");
        };
        the_one(violations, false);
        assert!(blocked(&status.error));
        assert_eq!(others_asked(), 2);

        // A fetch's the renderer follows: told of, asked nothing here.
        let mut streamed = request("/away");
        streamed.stream_response = true;
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 5,
            worker: None,
            loader: 10,
            request: streamed,
        }));
        let sent = sent_until(&renderer, |msg| {
            matches!(msg, RendererMsg::ReceivedRedirect { request_id: 5, .. })
        });
        assert!(
            matches!(sent.as_slice(), [RendererMsg::ReceivedRedirect { .. }]),
            "{sent:?}"
        );
        host.on_message(routed(RendererHostMsg::CancelResource {
            request_id: 5,
            worker: None,
            client_gone: false,
        }));

        // Keepalive ones, whose client goes as they wait at the redirect:
        // the one refused isn't asked for, the one only reported is, and
        // neither is told of.
        for (request_id, loader, asked) in [(6, 10, 2), (7, 11, 3)] {
            let mut keepalive = request("/away");
            keepalive.keepalive = true;
            host.on_message(routed(RendererHostMsg::FetchResource {
                request_id,
                worker: None,
                loader,
                request: keepalive,
            }));
            sent_until(
                &renderer,
                |msg| matches!(msg, RendererMsg::ReceivedRedirect { request_id: id, .. } if *id == request_id),
            );
            host.on_message(routed(RendererHostMsg::CancelResource {
                request_id,
                worker: None,
                client_gone: true,
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while host.network.keepalive_loads_for_test() != 0 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{request_id} didn't end"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(others_asked(), asked, "{request_id}");
        }
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(sent.is_empty(), "{sent:?}");
        assert!(forwarded.try_recv().is_err());
    }

    /// The middle of what one document played isn't another's to have, nor a
    /// worker's of its own.
    #[test]
    fn the_middle_of_a_file_is_for_the_document_that_saw_its_beginning() {
        use net::test_server::{Route, TestServer};
        use protocol::network::RequestMode;

        let server = TestServer::start(HashMap::from([(
            "/a".to_owned(),
            Route::new(200, b"OggS\0 and more".to_vec()).then(
                Route::new(206, b"more".to_vec()).with_header("Content-Range", "bytes 10-13/14"),
            ),
        )]))
        .expect("test server starts");
        let (mut host, _forwarded, renderer) = io_thread_host();
        let worker = dedicated(1);
        let worker = WorkerToken::Dedicated(worker);
        let document = LoaderParams {
            origin: url::Url::parse("https://a.example/").unwrap().origin(),
            ..loader_of(None)
        };
        for loader in [11, 12] {
            let mut loaders = host.loaders.lock().unwrap();
            loaders.params.insert(loader, document.clone());
            loaders.media_urls.insert(loader, net::MediaUrls::default());
        }
        host.workers.insert(
            worker,
            Worker::for_child(worker, 11, &document, false, false, None),
        );
        renderer.add_worker_for_testing(worker);
        let mut request_id = 0;
        let mut ask = |worker: Option<WorkerToken>, loader: u64| {
            request_id += 1;
            let mut request =
                ResourceRequest::try_new(server.url("/a"), RequestDestination::Audio).unwrap();
            request.initiator = Some("https://a.example".to_owned());
            request.mode = RequestMode::NoCors;
            request.load_flags.disable_cache = true;
            host.on_message(routed(RendererHostMsg::FetchResource {
                request_id,
                worker,
                loader,
                request,
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let sent = match worker {
                    Some(worker) => renderer.drain_worker_messages_for_testing(worker),
                    None => renderer
                        .drain_browser_messages_for_testing()
                        .into_iter()
                        .map(|(_, msg)| msg)
                        .collect(),
                };
                for msg in sent {
                    if let RendererMsg::ResourceResponse { result, .. } = msg {
                        return result.map(|_| ()).map_err(|error| error.code);
                    }
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let blocked = Err(NetErrorCode::BlockedByOrb);
        assert_eq!(ask(None, 11), Ok(()), "its beginning");
        assert_eq!(ask(None, 11), Ok(()));
        assert_eq!(ask(None, 12), blocked);
        assert_eq!(ask(Some(worker), 11), blocked);
    }

    /// A dedicated worker's script's redirects the browser follows are asked
    /// of its creator's policies (`worker-src`), what they find told to the
    /// worker's thread, which waits for its script, before how it ended;
    /// the redirects of an `EventSource` of the worker's, of the worker's
    /// own (its script's response's), told as its load's.
    #[test]
    fn a_workers_redirects_the_browser_follows_are_asked_of_whose_they_are() {
        use net::test_server::{Route, TestServer};
        use protocol::network::{EventSourceRequest, RequestMode};

        let other = TestServer::start(HashMap::from([
            ("/w.js".to_owned(), Route::ok("text/javascript", "")),
            (
                "/x".to_owned(),
                Route::ok("text/event-stream", "data: x\n\n"),
            ),
        ]))
        .expect("test server starts");
        let server = TestServer::start(HashMap::from([
            (
                "/away.js".to_owned(),
                Route::redirect(302, &other.url("/w.js")),
            ),
            ("/away".to_owned(), Route::redirect(302, &other.url("/x"))),
            (
                "/w.js".to_owned(),
                Route::ok("text/javascript", "")
                    .with_header("Content-Security-Policy", "connect-src 'self'"),
            ),
        ]))
        .expect("test server starts");
        let others_asked = || other.requests().len();
        let document = url::Url::parse(&server.url("/")).unwrap();
        let origin = document.origin();
        let origin_str = origin.ascii_serialization();
        let (mut host, forwarded, renderer) = io_thread_host();
        // Its document lets its workers' scripts come from its own origin
        // only, and its own connections go anywhere.
        host.loaders.lock().unwrap().params.insert(
            10,
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: document.as_str().to_owned(),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    origin.clone(),
                )),
                top_level_origin: Some(origin.clone()),
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&origin),
                origin: origin.clone(),
                trusted: TrustedParams {
                    site_for_cookies: Some(origin_str.clone()),
                    top_frame_site: Some(origin_str.clone()),
                    frame_site: Some(origin_str.clone()),
                    initiator: Some(origin_str.clone()),
                    ..TrustedParams::default()
                },
                policy_container: net::policy_container::PolicyContainer {
                    content_security_policies: site::csp::of_headers(
                        &site::csp::SelfSource::of_url(&document),
                        &[(
                            "content-security-policy".to_owned(),
                            "worker-src 'self'".to_owned(),
                        )],
                    )
                    .into(),
                    ..net::policy_container::PolicyContainer::default()
                },
            },
        );
        let script = |path: &str| {
            let mut request =
                ResourceRequest::try_new(server.url(path), RequestDestination::Worker).unwrap();
            request.initiator = Some(origin_str.clone());
            request
        };
        let blocked = |error: Option<&NetError>| matches!(error, Some(error) if error.code == NetErrorCode::BlockedByCsp);
        // What the worker's thread is sent, up to what `done` says ends it.
        let sent_until = |worker: WorkerToken, done: &dyn Fn(&RendererMsg) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let mut sent = Vec::new();
            loop {
                sent.extend(renderer.drain_worker_messages_for_testing(worker));
                if sent.iter().any(done) {
                    return sent;
                }
                assert!(std::time::Instant::now() < deadline, "{sent:?}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // Its script's: refused at the redirect, told first.
        let refused = dedicated(11);
        renderer.add_worker_for_testing(WorkerToken::Dedicated(refused));
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: refused,
            parent_worker: None,
            loader: 10,
            request: script("/away.js"),
        }));
        let sent = sent_until(WorkerToken::Dedicated(refused), &|msg| {
            matches!(
                msg,
                RendererMsg::DedicatedWorkerScript { request_id: 70, .. }
            )
        });
        let [
            RendererMsg::ContentSecurityPolicyViolations {
                request_id: 70,
                worker: Some(WorkerToken::Dedicated(told)),
                violations,
            },
            RendererMsg::DedicatedWorkerScript { result, .. },
        ] = sent.as_slice()
        else {
            panic!("{sent:?}");
        };
        assert_eq!(*told, refused);
        let [violation] = violations.as_slice() else {
            panic!("{violations:?}");
        };
        assert_eq!(violation.effective_directive.as_str(), "worker-src");
        assert_eq!(violation.blocked_url.as_str(), server.url("/away.js"));
        assert!(blocked(result.as_ref().err()), "{result:?}");
        assert_eq!(others_asked(), 0, "refused, not asked for");

        // A worker of its own origin's, its own policies its script's
        // response's: its `EventSource`'s redirect is asked of them.
        let worker = dedicated(12);
        renderer.add_worker_for_testing(WorkerToken::Dedicated(worker));
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 71,
            worker,
            parent_worker: None,
            loader: 10,
            request: script("/w.js"),
        }));
        let sent = sent_until(WorkerToken::Dedicated(worker), &|msg| {
            matches!(
                msg,
                RendererMsg::DedicatedWorkerScript { request_id: 71, .. }
            )
        });
        assert!(
            matches!(
                sent.as_slice(),
                [RendererMsg::DedicatedWorkerScript { result: Ok(_), .. }]
            ),
            "{sent:?}"
        );
        let mut events =
            ResourceRequest::try_new(server.url("/away"), RequestDestination::Empty).unwrap();
        events.initiator = Some(origin_str.clone());
        events.mode = RequestMode::Cors;
        events.stream_response = true;
        events.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
        events.event_source = Some(EventSourceRequest {
            last_event_id: None,
        });
        let worker = WorkerToken::Dedicated(worker);
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 4,
            worker: Some(worker),
            loader: 10,
            request: events,
        }));
        let sent = sent_until(worker, &|msg| {
            matches!(msg, RendererMsg::ResourceComplete { request_id: 4, .. })
        });
        let [
            RendererMsg::ContentSecurityPolicyViolations {
                request_id: 4,
                worker: Some(told),
                violations,
            },
            RendererMsg::ResourceComplete { status, .. },
        ] = sent.as_slice()
        else {
            panic!("{sent:?}");
        };
        assert_eq!(*told, worker);
        let [violation] = violations.as_slice() else {
            panic!("{violations:?}");
        };
        assert_eq!(violation.effective_directive.as_str(), "connect-src");
        assert_eq!(violation.blocked_url.as_str(), server.url("/away"));
        assert!(blocked(status.error.as_ref()));
        assert_eq!(others_asked(), 0);
        assert!(forwarded.try_recv().is_err());
    }

    /// A renderer with as many loads in flight as it may: one more fails at
    /// once, out of resources, and the renderer isn't ended; once one is
    /// over, the next goes in.
    #[test]
    fn a_load_past_the_most_a_renderer_may_have_fails_at_once() {
        use net::test_server::{Gate, Route, TestServer};
        let gate = Gate::new();
        let server = TestServer::start(
            [("/held".to_owned(), Route::ok("text/plain", "a").held(&gate))]
                .into_iter()
                .collect(),
        )
        .expect("test server starts");
        let (host, forwarded, renderer) = io_thread_host();
        let resource = |request_id| LoadKey::Resource {
            worker: None,
            request_id,
        };
        // Chromium's number, not the constant: it is what pages see.
        for request_id in 1..=2_700 {
            held_load(&host.loads, resource(request_id), &host.to_renderer);
        }
        let fetch = |request_id| {
            fetch_for_renderer(
                &host.network,
                &a_example_partition(),
                &host.file_access,
                &host.to_renderer,
                &host.loads,
                resource(request_id),
                ResourceRequest::try_new(server.url("/held"), RequestDestination::Empty).unwrap(),
                net::LoadOptions::default(),
                None,
                Arc::default(),
            );
        };
        let answered = |request_id| {
            renderer
                .drain_browser_messages_for_testing()
                .into_iter()
                .find_map(|(_, msg)| match msg {
                    RendererMsg::ResourceResponse {
                        request_id: id,
                        result,
                        ..
                    } if id == request_id => Some(result.map(|_| ()).map_err(|e| e.code)),
                    _ => None,
                })
        };

        fetch(9001);
        assert_eq!(
            answered(9001),
            Some(Err(NetErrorCode::InsufficientResources))
        );
        assert!(!lock_loads(&host.loads).contains_key(&resource(9001)));
        assert!(server.requests().is_empty(), "it wasn't sent");
        assert!(forwarded.try_recv().is_err(), "the renderer did no wrong");

        lock_loads(&host.loads).remove(&resource(1));
        fetch(9002);
        assert!(lock_loads(&host.loads).contains_key(&resource(9002)));
        assert_eq!(answered(9002), None);
        gate.open();
    }

    /// A load held in `loads` as `fetch_for_renderer` holds one, of the
    /// renderer `to_renderer` reaches, not started.
    fn held_load(loads: &Loads, load: LoadKey, to_renderer: &RendererSender) {
        lock_loads(loads).insert(
            load,
            HeldLoad {
                handle: None,
                outlives_client: false,
                responder: Some(load.responder(to_renderer)),
                follow_when_started: false,
                body_started: false,
                violations: Vec::new(),
                redirect_csp: None,
            },
        );
    }

    fn redirect_of(request_id: u64) -> RendererMsg {
        let response = ResponseHead {
            url: "https://a.example/from".to_owned(),
            status: 302,
            status_text: "Found".to_owned(),
            redirected: false,
            tainting: protocol::network::ResponseTainting::Basic,
            mime_type: String::new(),
            charset: None,
            headers: Vec::new(),
            timing: None,
            remote_address: None,
            protocol: "http/1.1".to_owned(),
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            fresh_until: None,
            timing_allow_passed: false,
            effective_referrer: None,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        };
        RendererMsg::ReceivedRedirect {
            request_id,
            worker: None,
            redirect: Box::new(RedirectInfo {
                new_url: "https://a.example/to".to_owned(),
                new_method: "GET".to_owned(),
                response,
                insecure_scheme_was_upgraded: false,
            }),
        }
    }

    /// A load's parts go as they come and its answer ends it, once: what
    /// comes after, of a load over, goes nowhere.
    #[test]
    fn a_loads_parts_go_before_its_answer_once() {
        let (to_renderer, _to_compositor, renderer) = renderer::channel();
        let loads = Loads::default();
        let load = LoadKey::Resource {
            worker: None,
            request_id: 5,
        };
        held_load(&loads, load, &to_renderer);
        send_load_part(&loads, load, redirect_of(5));
        let callbacks = LoadCallbacks {
            loads: loads.clone(),
            load,
        };
        callbacks.answer(
            Followed::default(),
            Err(NetError::new(NetErrorCode::Failed, "x")),
        );
        send_load_part(&loads, load, redirect_of(5));
        callbacks.answer(
            Followed::default(),
            Err(NetError::new(NetErrorCode::Failed, "y")),
        );
        drop(callbacks);
        let got = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                got.as_slice(),
                [
                    (None, RendererMsg::ReceivedRedirect { request_id: 5, .. }),
                    (None, RendererMsg::ResourceResponse { request_id: 5, result: Err(error), .. }),
                ] if error.detail == "x"
            ),
            "{got:?}"
        );
        assert!(lock_loads(&loads).is_empty());
    }

    /// A load `net` lets go of without telling how it ended tells the
    /// renderer it failed; one the renderer stopped waiting for, or whose
    /// renderer has gone, tells nothing.
    #[test]
    fn a_load_let_go_of_unanswered_tells_the_renderer_it_failed() {
        let (to_renderer, _to_compositor, renderer) = renderer::channel();
        let loads = Loads::default();
        let load = |request_id| LoadKey::Resource {
            worker: None,
            request_id,
        };
        held_load(&loads, load(1), &to_renderer);
        drop(LoadCallbacks {
            loads: loads.clone(),
            load: load(1),
        });
        let got = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                got.as_slice(),
                [(
                    None,
                    RendererMsg::RequestFailed {
                        id: 1,
                        worker: None,
                        reason: protocol::request::RequestFailure::Dropped,
                    }
                )]
            ),
            "{got:?}"
        );
        held_load(&loads, load(2), &to_renderer);
        held_load(&loads, load(3), &to_renderer);
        let cancelled = lock_loads(&loads).remove(&load(2));
        cancelled.unwrap().cancel();
        let gone = lock_loads(&loads).remove(&load(3));
        gone.unwrap().client_gone();
        for request_id in [2, 3] {
            drop(LoadCallbacks {
                loads: loads.clone(),
                load: load(request_id),
            });
        }
        assert!(renderer.drain_browser_messages_for_testing().is_empty());
    }

    /// A part sent as the renderer stops waiting for the load goes, and
    /// nothing after it.
    #[test]
    fn a_part_of_a_load_cancelled_as_it_goes_is_the_last() {
        let (to_renderer, _to_compositor, renderer) = renderer::channel();
        let loads = Loads::default();
        let load = LoadKey::Resource {
            worker: None,
            request_id: 4,
        };
        held_load(&loads, load, &to_renderer);
        // As `send_load_part` does, the entry going before the part is
        // back.
        let responder = lock_loads(&loads)
            .get_mut(&load)
            .and_then(|held| held.responder.take())
            .unwrap();
        lock_loads(&loads).remove(&load).unwrap().cancel();
        let sent = responder.send_part(|_| redirect_of(4));
        part_sent(&loads, load, sent, false);
        assert!(lock_loads(&loads).is_empty());
        drop(LoadCallbacks { loads, load });
        let got = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                got.as_slice(),
                [(None, RendererMsg::ReceivedRedirect { .. })]
            ),
            "{got:?}"
        );
    }

    fn body_started(request_id: u64, body_pipe: ipc::data_pipe::Consumer) -> RendererMsg {
        let RendererMsg::ReceivedRedirect { redirect, .. } = redirect_of(request_id) else {
            unreachable!()
        };
        RendererMsg::ResourceResponseHead {
            request_id,
            worker: None,
            head: Box::new(redirect.response),
            body_pipe,
            collect: true,
        }
    }

    /// A load whose body started stops telling the renderer it failed,
    /// cancelled or its client gone, and as its start goes too: the
    /// renderer's IO thread collects its body, which the pipe's end alone
    /// doesn't say is whole. Its collector then lets the failure go on, as
    /// for a load whose body came whole; a sync load's, to its wait.
    #[test]
    fn a_load_whose_body_started_tells_the_renderer_it_failed_as_it_stops() {
        let (to_renderer, _to_compositor, renderer) = renderer::channel();
        let loads = Loads::default();
        let load = |request_id| LoadKey::Resource {
            worker: None,
            request_id,
        };
        let failed = |request_id| {
            let got = renderer.drain_browser_messages_for_testing();
            assert!(
                matches!(
                    got.as_slice(),
                    [(None, RendererMsg::RequestFailed { id, worker: None, .. })] if *id == request_id
                ),
                "{got:?}"
            );
        };
        for (request_id, client_gone) in [(1, false), (2, true)] {
            held_load(&loads, load(request_id), &to_renderer);
            let (_producer, consumer) = ipc::data_pipe::create(64);
            send_load_part(&loads, load(request_id), body_started(request_id, consumer));
            let held = lock_loads(&loads).remove(&load(request_id)).unwrap();
            if client_gone {
                held.client_gone();
            } else {
                held.cancel();
            }
            failed(request_id);
        }
        // As `send_load_part` does, the entry going before the start is
        // back.
        held_load(&loads, load(3), &to_renderer);
        let responder = lock_loads(&loads)
            .get_mut(&load(3))
            .and_then(|held| held.responder.take())
            .unwrap();
        lock_loads(&loads).remove(&load(3)).unwrap().cancel();
        let (_producer, consumer) = ipc::data_pipe::create(64);
        let sent = responder.send_part(|_| body_started(3, consumer));
        part_sent(&loads, load(3), sent, true);
        failed(3);
        // A sync load's too: its wait takes the failure.
        renderer.expect_reply_for_testing(4);
        held_load(&loads, LoadKey::SyncResource(4), &to_renderer);
        let RendererMsg::ReceivedRedirect { redirect, .. } = redirect_of(4) else {
            unreachable!()
        };
        let (_producer, consumer) = ipc::data_pipe::create(64);
        send_load_part(
            &loads,
            LoadKey::SyncResource(4),
            LoadKey::SyncResource(4).start(redirect.response, consumer, true, Followed::default()),
        );
        lock_loads(&loads)
            .remove(&LoadKey::SyncResource(4))
            .unwrap()
            .cancel();
        let replies = renderer.take_replies_for_testing();
        assert!(
            matches!(
                replies.as_slice(),
                [RendererMsg::RequestFailed {
                    id: 4,
                    worker: None,
                    ..
                }]
            ),
            "{replies:?}"
        );
        // A worker's script's too: its thread waits for its start.
        let worker = dedicated(5);
        renderer.add_worker_for_testing(WorkerToken::Dedicated(worker));
        let script = LoadKey::WorkerScript {
            worker,
            request_id: 5,
        };
        held_load(&loads, script, &to_renderer);
        let RendererMsg::ReceivedRedirect { redirect, .. } = redirect_of(5) else {
            unreachable!()
        };
        let (_producer, consumer) = ipc::data_pipe::create(64);
        send_load_part(
            &loads,
            script,
            script.start(redirect.response, consumer, true, Followed::default()),
        );
        lock_loads(&loads).remove(&script).unwrap().cancel();
        let got = renderer.drain_worker_messages_for_testing(WorkerToken::Dedicated(worker));
        assert!(
            matches!(
                got.as_slice(),
                [RendererMsg::RequestFailed {
                    id: 5,
                    worker: Some(WorkerToken::Dedicated(to)),
                    ..
                }] if *to == worker
            ),
            "{got:?}"
        );
        assert!(lock_loads(&loads).is_empty());
    }

    /// A subresource's body comes by its pipe, a short one too, a `blob:`
    /// URL's too (its blob in memory, or in the blob storage): the browser
    /// keeps no more of it than the pipe holds, and the renderer's thread
    /// is handed it whole. A load with no response (a `blob:` URL that
    /// isn't there, or is another partition's) is handed its failure.
    #[test]
    fn a_body_comes_by_its_pipe_and_is_handed_over_whole() {
        use net::test_server::{Route, TestServer};

        let long: Vec<u8> = (0..net::BODY_PIPE_CAPACITY * 3)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let server = TestServer::start(HashMap::from([
            (
                "/long".to_owned(),
                Route::ok("text/javascript", long.clone()),
            ),
            (
                "/short".to_owned(),
                Route::ok("text/javascript", b"short".to_vec()),
            ),
        ]))
        .unwrap();
        let (mut host, _forwarded, renderer) = io_thread_host();
        let stored = stored_blob_url_of(&mut host, "stored", b"stored");
        for (request_id, url, body) in [
            (1, server.url("/long"), Some(long.as_slice())),
            (2, server.url("/short"), Some(b"short".as_slice())),
            (3, refused_url(), None),
            (4, blob_url_of(&host, "long", &long), Some(long.as_slice())),
            (5, stored, Some(b"stored".as_slice())),
            (6, "blob:https://a.example/none".to_owned(), None),
            (
                7,
                blob_url_in(
                    &host,
                    &BlobPartition::StorageKey(site::StorageKey::first_party(
                        &url::Url::parse("https://b.example/").unwrap().origin(),
                    )),
                    "b.example",
                    "theirs",
                    b"theirs",
                ),
                None,
            ),
        ] {
            host.fetch(
                LoadKey::Resource {
                    worker: None,
                    request_id,
                },
                &a_example_partition(),
                ResourceRequest::try_new(url.clone(), RequestDestination::Script).unwrap(),
                net::LoadOptions::default(),
                Arc::default(),
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let got = loop {
                let got = renderer.drain_browser_messages_for_testing();
                if !got.is_empty() {
                    break got;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{url} wasn't answered"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let [
                (
                    None,
                    RendererMsg::ResourceResponse {
                        request_id: id,
                        result,
                        ..
                    },
                ),
            ] = got.as_slice()
            else {
                panic!("{url}: {got:?}");
            };
            assert_eq!(*id, request_id);
            match (result, body) {
                (Ok(response), Some(body)) => assert_eq!(&*response.body, body, "{url}"),
                (Err(_), None) => {}
                _ => panic!("{url}: {result:?}"),
            }
        }
        assert!(lock_loads(&host.loads).is_empty());
    }

    /// A sync XHR's body comes by its pipe too, and the main thread's wait
    /// is answered once: with the redirects the browser followed and the
    /// body whole, none of it charged; nothing else reaches the main
    /// thread. One with no response is answered with its failure, and the
    /// redirects it followed.
    #[test]
    fn a_sync_loads_body_comes_by_its_pipe_and_answers_its_wait_once() {
        use net::test_server::{Route, TestServer};

        let long: Vec<u8> = (0..net::BODY_PIPE_CAPACITY * 3)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let server = TestServer::start(HashMap::from([
            ("/moved".to_owned(), Route::redirect(302, "/long")),
            ("/long".to_owned(), Route::ok("text/plain", long.clone())),
            (
                "/short".to_owned(),
                Route::ok("text/plain", b"short".to_vec()),
            ),
            ("/gone".to_owned(), Route::redirect(302, &refused_url())),
        ]))
        .unwrap();
        let (host, _forwarded, renderer) = io_thread_host();
        for (request_id, url, body, hops) in [
            (1, server.url("/moved"), Some(long.as_slice()), 1),
            (2, server.url("/short"), Some(b"short".as_slice()), 0),
            (3, refused_url(), None, 0),
            (4, server.url("/gone"), None, 1),
            (
                5,
                blob_url_of(&host, "long", &long),
                Some(long.as_slice()),
                0,
            ),
        ] {
            renderer.expect_reply_for_testing(request_id);
            host.fetch(
                LoadKey::SyncResource(request_id),
                &a_example_partition(),
                ResourceRequest::try_new(url.clone(), RequestDestination::Empty).unwrap(),
                net::LoadOptions::default(),
                Arc::default(),
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let replies = loop {
                let replies = renderer.take_replies_for_testing();
                if !replies.is_empty() {
                    break replies;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{url} wasn't answered"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let [
                RendererMsg::SyncResourceResponse {
                    request_id: id,
                    redirects,
                    result,
                    body_pipe: None,
                    ..
                },
            ] = replies.as_slice()
            else {
                panic!("{url}: {replies:?}");
            };
            assert_eq!(*id, request_id);
            assert_eq!(redirects.len(), hops, "{url}");
            match (result, body) {
                (Ok(response), Some(body)) => assert_eq!(&*response.body, body, "{url}"),
                (Err(_), None) => {}
                _ => panic!("{url}: {result:?}"),
            }
            let queued = renderer.drain_browser_messages_for_testing();
            assert!(queued.is_empty(), "{url}: {queued:?}");
        }
        assert!(lock_loads(&host.loads).is_empty());
    }

    /// A dedicated worker's main script comes by its pipe, its redirects
    /// followed by `net` (the worker's thread waits for nothing else), and
    /// the worker's thread is handed it whole, none of it charged. One
    /// whose head its check refuses (its owner requires an embedder policy
    /// it hasn't) is handed the refusal; one with no response its failure.
    #[test]
    fn a_workers_script_comes_by_its_pipe_and_its_head_is_checked() {
        use net::policy_container::PolicyContainer;
        use net::test_server::{Route, TestServer};
        use protocol::network::{BlockedByResponseReason, CrossOriginEmbedderPolicy as Coep};

        let long: Vec<u8> = (0..net::BODY_PIPE_CAPACITY * 3)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let server = TestServer::start(HashMap::from([
            ("/moved".to_owned(), Route::redirect(302, "/w.js")),
            (
                "/w.js".to_owned(),
                Route::ok("text/javascript", long.clone()),
            ),
        ]))
        .unwrap();
        let (host, _forwarded, renderer) = io_thread_host();
        let refused = Err(Some(
            BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader,
        ));
        for (request_id, url, owner_policy, expected) in [
            (
                1,
                server.url("/moved"),
                Coep::UnsafeNone,
                Ok(long.as_slice()),
            ),
            (2, server.url("/w.js"), Coep::RequireCorp, refused),
            (3, refused_url(), Coep::UnsafeNone, Err(None)),
            (
                4,
                blob_url_of(&host, "w.js", &long),
                Coep::UnsafeNone,
                Ok(long.as_slice()),
            ),
        ] {
            let worker = dedicated(u8::try_from(request_id).unwrap());
            renderer.add_worker_for_testing(WorkerToken::Dedicated(worker));
            let embedder_policy = Arc::new(OnceLock::new());
            let referrer_policy = Arc::new(OnceLock::new());
            let check = WorkerScriptCheck {
                owner: PolicyContainer {
                    embedder_policy: owner_policy,
                    is_web_secure_context: true,
                    ..PolicyContainer::default()
                },
                blob_maker: None,
                embedder_policy: embedder_policy.clone(),
                referrer_policy: referrer_policy.clone(),
                content_security_policies: Arc::new(OnceLock::new()),
                is_web_secure_context: Arc::new(OnceLock::new()),
                prohibits_mixed_security_contexts: Arc::new(OnceLock::new()),
                insecure_requests_policy: Arc::new(OnceLock::new()),
                script_url: Arc::new(OnceLock::new()),
                reporting: None,
                owner_reporting: None,
            };
            fetch_for_renderer(
                &host.network,
                &a_example_partition(),
                &host.file_access,
                &host.to_renderer,
                &host.loads,
                LoadKey::WorkerScript { worker, request_id },
                ResourceRequest::try_new(url.clone(), RequestDestination::Worker).unwrap(),
                net::LoadOptions::default(),
                Some(check),
                Arc::default(),
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let got = loop {
                let got =
                    renderer.drain_worker_messages_for_testing(WorkerToken::Dedicated(worker));
                if !got.is_empty() {
                    break got;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{url} wasn't answered"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let [
                RendererMsg::DedicatedWorkerScript {
                    request_id: id,
                    result,
                    body_pipe: None,
                    ..
                },
            ] = got.as_slice()
            else {
                panic!("{url}: {got:?}");
            };
            assert_eq!(*id, request_id);
            match (result, expected) {
                (Ok(response), Ok(body)) => {
                    assert_eq!(&*response.body, body, "{url}");
                    // The worker's policies, from its script's head.
                    assert_eq!(
                        embedder_policy.get().map(|p| p.value),
                        Some(Coep::UnsafeNone)
                    );
                    assert!(referrer_policy.get().is_some());
                }
                (Err(error), Err(blocked)) => {
                    assert_eq!(error.blocked_by_response, blocked, "{url}")
                }
                _ => panic!("{url}: {result:?}"),
            }
            let queued = renderer.drain_browser_messages_for_testing();
            assert!(queued.is_empty(), "{url}: {queued:?}");
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !lock_loads(&host.loads).is_empty() {
            assert!(std::time::Instant::now() < deadline, "a load was left");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A sync load's redirect that comes before the load's handle is kept
    /// (`net` tells of it as the load starts) is followed once the handle
    /// is: `net` waits at it either way.
    #[test]
    fn a_sync_loads_redirect_before_its_handle_is_followed_as_it_comes() {
        let (to_renderer, _to_compositor, _renderer) = renderer::channel();
        let loads = Loads::default();
        let load = LoadKey::SyncResource(1);
        held_load(&loads, load, &to_renderer);
        follow_redirect(&loads, load);
        assert!(lock_loads(&loads)[&load].follow_when_started);
    }

    /// A `blob:` URL of a blob in memory, `body`, that a.example's
    /// documents may load.
    fn blob_url_of(host: &IoThreadHost, name: &str, body: &[u8]) -> String {
        blob_url_in(host, &a_example_partition(), "a.example", name, body)
    }

    /// [`blob_url_of`] in `partition`, of `site`.
    fn blob_url_in(
        host: &IoThreadHost,
        partition: &BlobPartition,
        site: &str,
        name: &str,
        body: &[u8],
    ) -> String {
        let url = format!("blob:https://{site}/{name}");
        host.network
            .register_blob_url(
                1,
                None,
                partition.clone(),
                &url,
                "text/javascript".to_owned(),
                bytes::Bytes::copy_from_slice(body),
                net::policy_container::PolicyContainer::default(),
            )
            .unwrap();
        url
    }

    /// A `blob:` URL of a blob in the blob storage, `body`, as a document
    /// of a.example registers one it made.
    fn stored_blob_url_of(host: &mut IoThreadHost, name: &str, body: &[u8]) -> String {
        use protocol::blob::{BlobHostRequest, BlobPartWire, BlobUrlData, WireBlobId};

        let client_id = 1 + u64::from(name.bytes().fold(0_u8, u8::wrapping_add));
        host.on_message(routed(RendererHostMsg::Blob(BlobHostRequest::Register {
            client_id,
            parts: vec![BlobPartWire::Data(protocol::BigBuffer::from(body.to_vec()))],
        })));
        let url = format!("blob:https://a.example/{name}");
        host.on_message(routed(RendererHostMsg::RegisterBlobUrl {
            worker: None,
            loader: 1,
            url: protocol::BoundedUrl::try_new(url.clone()).unwrap(),
            mime_type: "text/javascript".to_owned(),
            data: BlobUrlData::Blob {
                id: WireBlobId::Client(client_id),
                offset: 0,
                len: u64::try_from(body.len()).unwrap(),
            },
        }));
        url
    }

    /// A URL on a port nothing listens on: its loads have no response.
    fn refused_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/refused", listener.local_addr().unwrap())
    }

    /// A streaming load's head and pipe go on to the thread that asked,
    /// which reads the body itself, and then its end, a `blob:` URL's too;
    /// one with no response is told only how it ended.
    #[test]
    fn a_streaming_load_is_told_as_it_goes() {
        use net::test_server::{Route, TestServer};

        let server = TestServer::start(HashMap::from([(
            "/body".to_owned(),
            Route::ok("text/plain", b"body".to_vec()),
        )]))
        .unwrap();
        let (host, _forwarded, renderer) = io_thread_host();
        for (request_id, url, responds) in [
            (1, server.url("/body"), true),
            (2, refused_url(), false),
            (3, blob_url_of(&host, "body", b"body"), true),
            (4, "blob:https://a.example/none".to_owned(), false),
        ] {
            let mut request =
                ResourceRequest::try_new(url.clone(), RequestDestination::Empty).unwrap();
            request.stream_response = true;
            host.fetch(
                LoadKey::Resource {
                    worker: None,
                    request_id,
                },
                &a_example_partition(),
                request,
                net::LoadOptions::default(),
                Arc::default(),
            );
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let mut got = Vec::new();
            while !got
                .iter()
                .any(|(_, msg)| matches!(msg, RendererMsg::ResourceComplete { .. }))
            {
                got.extend(renderer.drain_browser_messages_for_testing());
                assert!(
                    std::time::Instant::now() < deadline,
                    "{url} wasn't told it ended: {got:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if responds {
                assert!(
                    matches!(
                        got.as_slice(),
                        [
                            (
                                None,
                                RendererMsg::ResourceResponseHead { collect: false, .. }
                            ),
                            (
                                None,
                                RendererMsg::ResourceComplete {
                                    status: CompletionStatus { error: None, .. },
                                    ..
                                }
                            ),
                        ]
                    ),
                    "{url}: {got:?}"
                );
            } else {
                assert!(
                    matches!(
                        got.as_slice(),
                        [(
                            None,
                            RendererMsg::ResourceComplete {
                                status: CompletionStatus { error: Some(_), .. },
                                ..
                            }
                        )]
                    ),
                    "{url}: {got:?}"
                );
            }
        }
    }

    /// A renderer's navigation the browser drops is told so, routed to
    /// the local root that asked; one let go of unanswered, that it
    /// failed; one that commits, nothing (the commit carries its number).
    #[test]
    fn a_renderers_navigation_is_answered_once() {
        use crate::navigation_request::BeginSource;
        let root = LocalFrameToken([3; 16]);
        let (to_renderer, _to_compositor, renderer) = renderer::channel();
        let begin = |id| {
            BeginSource::new(
                RendererId(7),
                protocol::FrameToken::Local(root),
                Responder::new(
                    to_renderer.clone(),
                    id,
                    RequestRoute {
                        local_root: Some(root),
                        worker: None,
                    },
                ),
            )
        };
        begin(1).dropped();
        drop(begin(2));
        begin(3).commits();
        let got = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                got.as_slice(),
                [
                    (Some(a), RendererMsg::NavigationDropped { id: 1, .. }),
                    (
                        Some(b),
                        RendererMsg::RequestFailed {
                            id: 2,
                            reason: protocol::request::RequestFailure::Dropped,
                            ..
                        }
                    ),
                ] if *a == root && *b == root
            ),
            "{got:?}"
        );
    }

    /// A renderer's port messages stop at its host's IO side, at the
    /// router its partition's renderers share: none goes on to the UI
    /// thread, but why one was bad; and a renderer that is gone takes its
    /// ports with it.
    #[test]
    fn the_io_thread_routes_port_messages_and_refuses_what_isnt_the_renderers() {
        use protocol::PortId;
        let ports = crate::port_router::PortRouting::default();
        let (mut one, one_forwarded, _one_renderer) = io_thread_host_of(1, ports.clone());
        let (mut two, two_forwarded, _two_renderer) = io_thread_host_of(2, ports.clone());
        let id = |byte: u8| PortId([byte; 16]);
        let message = |ports: &[PortId]| protocol::renderer::TransferableMessage {
            ports: ports.to_vec(),
            ..Default::default()
        };
        one.on_message(routed(RendererHostMsg::ExportPort {
            port: id(2),
            peer: id(1),
        }));
        one.on_message(routed(RendererHostMsg::PostPortMessage {
            from: id(1),
            message: message(&[]),
        }));
        assert!(one_forwarded.try_recv().is_err());
        // The UI thread forwards the window's message that ships it: the
        // port is the receiver's.
        assert!(ports.ships(RendererId(1), &[id(2)]));
        assert!(!ports.ships(RendererId(2), &[id(2)]));
        assert!(ports.route(|router| router.arrived_at(RendererId(2), &[id(2)])));
        two.on_message(routed(RendererHostMsg::PostPortMessage {
            from: id(2),
            message: message(&[]),
        }));
        assert!(two_forwarded.try_recv().is_err());
        // What isn't the renderer's: each is the reason it is ended for.
        for bad in [
            RendererHostMsg::ExportPort {
                port: id(1),
                peer: id(9),
            },
            RendererHostMsg::PostPortMessage {
                from: id(1),
                message: message(&[]),
            },
            RendererHostMsg::PostPortMessage {
                from: id(2),
                message: message(&[id(1)]),
            },
            RendererHostMsg::ReleasePort { port: id(1) },
            RendererHostMsg::PortReleaseMessage {
                port: id(2),
                message: message(&[]),
            },
            RendererHostMsg::PortReleaseDone { port: id(2) },
            RendererHostMsg::ClosePort { port: id(1) },
        ] {
            two.on_message(routed(bad));
            assert_eq!(
                two_forwarded.try_recv().unwrap().err(),
                Some(BadMessageReason::InvalidPortMessage)
            );
        }
        assert!(one_forwarded.try_recv().is_err());
        // The first renderer goes: its end is closed, and its id nobody's.
        one.on_channel_closed();
        assert!(matches!(
            one_forwarded.try_recv(),
            Ok(Ok(Routed {
                msg: RendererHostMsg::RendererGone,
                ..
            }))
        ));
        two.on_message(routed(RendererHostMsg::ExportPort {
            port: id(1),
            peer: id(8),
        }));
        assert!(two_forwarded.try_recv().is_err());
    }

    /// A renderer's failure of one of the browser's requests goes where
    /// that request is kept, by its owner: the IO thread's port router's
    /// and IndexedDB's stay here, and the UI thread's goes on, of no local
    /// root, for every tab to look for.
    #[test]
    fn the_io_thread_keeps_the_failures_of_its_own_requests() {
        use protocol::PortId;
        use protocol::request::{RequestFailure, RequestOwner};
        let ports = crate::port_router::PortRouting::default();
        let (mut one, one_forwarded, one_renderer) = io_thread_host_of(1, ports.clone());
        let (mut two, two_forwarded, two_renderer) = io_thread_host_of(2, ports.clone());
        let id = |byte: u8| PortId([byte; 16]);
        one.on_message(routed(RendererHostMsg::ExportPort {
            port: id(2),
            peer: id(1),
        }));
        assert!(ports.ships(RendererId(1), &[id(2)]));
        assert!(ports.route(|router| router.arrived_at(RendererId(2), &[id(2)])));
        let _ = one_renderer.drain_browser_messages_for_testing();
        let _ = two_renderer.drain_browser_messages_for_testing();
        // `two` gives its end back: `one`, which writes for it, is asked
        // to stop, and fails that.
        two.on_message(routed(RendererHostMsg::ReleasePort { port: id(2) }));
        let asked = one_renderer.drain_browser_messages_for_testing();
        let [
            (
                None,
                RendererMsg::PortLane {
                    port,
                    lane: None,
                    browser_request_id,
                },
            ),
        ] = asked[..]
        else {
            panic!("one is told to stop: {asked:?}");
        };
        assert_eq!(port, id(1));
        let failed = |owner| {
            routed(RendererHostMsg::RequestFailed {
                id: browser_request_id,
                owner,
                reason: RequestFailure::Dropped,
            })
        };
        one.on_message(failed(RequestOwner::IndexedDb));
        assert!(two_renderer.drain_browser_messages_for_testing().is_empty());
        one.on_message(failed(RequestOwner::Ports));
        let told = two_renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                told[..],
                [(None, RendererMsg::PortReleased { port, .. })] if port == id(2)
            ),
            "{told:?}"
        );
        assert!(one_forwarded.try_recv().is_err());
        assert!(two_forwarded.try_recv().is_err());
        one.on_message(failed(RequestOwner::Ui));
        assert!(matches!(
            one_forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: None,
                msg: RendererHostMsg::RequestFailed {
                    owner: RequestOwner::Ui,
                    ..
                },
            }))
        ));
    }

    /// A frame's name changes while one of its is on the way to the UI
    /// thread wait as the newest alone, which is taken as that one is
    /// routed; the next change goes on. Another frame's go on as they come.
    #[test]
    fn the_io_thread_host_passes_on_a_frames_name_change_with_its_newest_after() {
        let (mut host, forwarded, _renderer) = io_thread_host();
        let (frame, other) = (LocalFrameToken([4; 16]), LocalFrameToken([5; 16]));
        let rename = |frame, name: &str| {
            routed(RendererHostMsg::DidChangeName {
                frame,
                name: protocol::bounded_frame_name(name),
            })
        };
        let forwarded_name = || match forwarded.try_recv() {
            Ok(Ok(Routed {
                msg: RendererHostMsg::DidChangeName { frame, name },
                ..
            })) => Some((frame, name.as_str().to_owned())),
            _ => None,
        };
        host.on_message(rename(frame, "a"));
        host.on_message(rename(frame, "b"));
        host.on_message(rename(other, "x"));
        host.on_message(rename(frame, "c"));
        assert_eq!(forwarded_name(), Some((frame, "a".to_owned())));
        assert_eq!(forwarded_name(), Some((other, "x".to_owned())));
        assert_eq!(forwarded_name(), None);
        assert_eq!(
            host.names.taken(frame),
            Some(protocol::bounded_frame_name("c"))
        );
        assert_eq!(host.names.taken(other), None);
        host.on_message(rename(frame, "d"));
        assert_eq!(forwarded_name(), Some((frame, "d".to_owned())));
    }

    /// The host takes each message by its one way in, with no thread or
    /// channel of the renderer's behind it. What isn't its to handle goes
    /// on to the UI thread as it came; a request through a loader the
    /// renderer wasn't given, one for a document, and a cookie read through
    /// such a loader go on as the reasons they are bad.
    #[test]
    fn the_io_thread_host_passes_on_and_refuses() {
        let (mut host, forwarded, _renderer) = io_thread_host();
        let token = LocalFrameToken([4; 16]);
        host.on_message(Routed {
            local_root: Some(token),
            msg: RendererHostMsg::RendererReady,
        });
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: Some(got),
                msg: RendererHostMsg::RendererReady,
            })) if got == token
        ));

        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 1,
            worker: None,
            loader: 9,
            request: request(None),
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::UnknownLoader)
        );

        let mut document =
            ResourceRequest::try_new("https://a.example/", RequestDestination::Document).unwrap();
        document.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 2,
            worker: None,
            loader: 1,
            request: document,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::DocumentRequest)
        );

        let mut navigate_subresource =
            ResourceRequest::try_new("https://a.example/x", RequestDestination::Empty).unwrap();
        navigate_subresource.mode = protocol::network::RequestMode::Navigate;
        navigate_subresource.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 3,
            worker: None,
            loader: 1,
            request: navigate_subresource,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::DocumentRequest)
        );

        let mut navigate_worker =
            ResourceRequest::try_new("https://a.example/w.js", RequestDestination::Worker).unwrap();
        navigate_worker.mode = protocol::network::RequestMode::Navigate;
        navigate_worker.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: dedicated(99),
            parent_worker: None,
            loader: 1,
            request: navigate_worker,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::DocumentRequest)
        );

        let mut iframe_worker =
            ResourceRequest::try_new("https://a.example/f.html", RequestDestination::Iframe)
                .unwrap();
        iframe_worker.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: dedicated(100),
            parent_worker: None,
            loader: 1,
            request: iframe_worker,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::DocumentRequest)
        );

        host.on_message(routed(RendererHostMsg::GetCookies {
            loader: 9,
            url: protocol::BoundedUrl::try_new("https://a.example/").unwrap(),
            request_id: 4,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::UnknownLoader)
        );
        // None of them left a load behind.
        assert!(host.loads.lock().unwrap().is_empty());
        assert!(forwarded.try_recv().is_err());
    }

    /// A worker's blob URLs go with it, each told to the UI thread, and then
    /// that it has gone; one registered for a worker the renderer doesn't
    /// have registers nothing.
    /// When the renderer's channel closes its blob URLs go, and the UI
    /// thread is told the renderer has gone, last.
    #[test]
    fn the_io_thread_hosts_blob_urls() {
        let (mut host, forwarded, _renderer) = io_thread_host();
        let w1 = dedicated(1);
        let w1_token = WorkerToken::Dedicated(w1);
        let w5_token = worker_token(5);
        let mut script =
            ResourceRequest::try_new("blob:https://a.example/script", RequestDestination::Worker)
                .unwrap();
        script.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(register_blob(None, "blob:https://a.example/script")));
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: w1,
            parent_worker: None,
            loader: 1,
            request: script,
        }));
        host.on_message(routed(register_blob(
            Some(w1_token),
            "blob:https://a.example/workers",
        )));
        host.on_message(routed(register_blob(
            Some(w5_token),
            "blob:https://a.example/no-ones",
        )));
        host.on_message(routed(register_blob(
            None,
            "blob:https://a.example/documents",
        )));
        assert!(blob_loads(&host, "blob:https://a.example/workers"));
        assert!(!blob_loads(&host, "blob:https://a.example/no-ones"));
        assert!(blob_loads(&host, "blob:https://a.example/documents"));

        // Duplicate dedicated worker token is rejected as a bad message.
        let mut dup =
            ResourceRequest::try_new("data:text/javascript,2", RequestDestination::Worker).unwrap();
        dup.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: w1,
            parent_worker: None,
            loader: 1,
            request: dup,
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::WorkerTokenInUse)
        );

        // Cross-context revoke: worker revoking with `#frag` is a no-op (exact
        // match per W3C File API); revoking the exact URL revokes document's blob.
        host.on_message(routed(register_blob(
            None,
            "blob:https://a.example/doc-revoked-by-worker",
        )));
        host.on_message(routed(RendererHostMsg::RevokeBlobUrl {
            worker: Some(w1_token),
            loader: 1,
            url: protocol::BoundedUrl::try_new("blob:https://a.example/doc-revoked-by-worker#frag")
                .unwrap(),
        }));
        assert!(blob_loads(
            &host,
            "blob:https://a.example/doc-revoked-by-worker"
        ));
        let _ = forwarded.try_recv();
        host.on_message(routed(RendererHostMsg::RevokeBlobUrl {
            worker: Some(w1_token),
            loader: 1,
            url: protocol::BoundedUrl::try_new("blob:https://a.example/doc-revoked-by-worker")
                .unwrap(),
        }));
        assert!(!blob_loads(
            &host,
            "blob:https://a.example/doc-revoked-by-worker"
        ));
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: None,
                msg: RendererHostMsg::RevokeBlobUrl {
                    worker: Some(w),
                    loader: 1,
                    url,
                },
            })) if w == w1_token && url == "blob:https://a.example/doc-revoked-by-worker"
        ));

        host.on_message(routed(RendererHostMsg::DedicatedWorkerGone { worker: w1 }));
        assert!(!blob_loads(&host, "blob:https://a.example/workers"));
        assert!(blob_loads(&host, "blob:https://a.example/documents"));
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: None,
                msg: RendererHostMsg::RevokeBlobUrl {
                    worker: Some(w),
                    loader: 1,
                    url,
                },
            })) if w == w1_token && url == "blob:https://a.example/workers"
        ));
        // Then that it has gone, for the UI thread to forget its partition
        // after its revokes.
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: None,
                msg: RendererHostMsg::DedicatedWorkerGone { worker },
            })) if worker == w1
        ));
        // UI thread can still resolve the gone worker's partition to forget.
        assert_eq!(
            host.loaders.lock().unwrap().blob_partition(
                host.renderer_id,
                Some(w1_token),
                1,
                "blob:https://a.example/workers",
            ),
            Some(a_example_partition())
        );
        assert!(forwarded.try_recv().is_err());

        let network = host.network.clone();
        host.on_channel_closed();
        let request = ResourceRequest::try_new(
            "blob:https://a.example/documents",
            RequestDestination::Empty,
        )
        .unwrap();
        assert!(
            network
                .read_blob_url(&request, Some(&a_example_partition()))
                .is_err()
        );
        assert!(matches!(
            forwarded.try_recv(),
            Ok(Ok(Routed {
                local_root: None,
                msg: RendererHostMsg::RendererGone,
            }))
        ));
        assert!(forwarded.try_recv().is_err());
    }

    /// A worker's script goes with no body: one its renderer sent is let go
    /// as the message is, not held for the load.
    #[test]
    fn a_worker_scripts_request_goes_with_no_body() {
        use net::test_server::{Route, TestServer};

        let server = TestServer::start(HashMap::from([(
            "/w.js".into(),
            Route::ok("text/javascript", "").with_delay(std::time::Duration::from_secs(30)),
        )]))
        .expect("test server starts");
        let origin = url::Url::parse(&server.url("/")).unwrap().origin();
        let origin_str = origin.ascii_serialization();
        let (mut host, forwarded, _renderer) = io_thread_host();
        host.loaders.lock().unwrap().params.insert(
            10,
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: server.url("/"),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    origin.clone(),
                )),
                top_level_origin: Some(origin.clone()),
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&origin),
                origin: origin.clone(),
                trusted: TrustedParams {
                    site_for_cookies: Some(origin_str.clone()),
                    top_frame_site: Some(origin_str.clone()),
                    frame_site: Some(origin_str.clone()),
                    initiator: Some(origin_str.clone()),
                    ..TrustedParams::default()
                },
                policy_container: net::policy_container::PolicyContainer::default(),
            },
        );
        let bytes: Arc<[u8]> = Arc::from(vec![7u8; 70 << 10]);
        let mut request =
            ResourceRequest::try_new(server.url("/w.js"), RequestDestination::Worker).unwrap();
        request.initiator = Some(origin_str);
        request.body = protocol::network::RequestBody::of([protocol::network::Upload::Data(
            Arc::clone(&bytes).into(),
        )]);
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: dedicated(11),
            parent_worker: None,
            loader: 10,
            request,
        }));
        assert!(forwarded.try_recv().is_err());
        // The script is asked for, and its answer is a while off: the load
        // holds its request.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while server.requests().is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the script wasn't asked for"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let asked = server.requests();
        assert_eq!((asked[0].method.as_str(), asked[0].body.len()), ("GET", 0));
        assert_eq!(Arc::strong_count(&bytes), 1);
    }

    /// A nested dedicated worker inherits its parent worker's effective COEP
    /// (not the outermost document's), and a `data:` worker's opaque blob URL
    /// store is shared with its nested non-`data:` worker while remaining
    /// isolated from the parent document and sibling `data:` workers.
    #[test]
    fn nested_worker_inherits_parent_worker_coep_and_opaque_blob_partition() {
        use net::test_server::{Route, TestServer};
        use protocol::network::CrossOriginEmbedderPolicy as Coep;

        let server = TestServer::start(HashMap::from([
            (
                "/parent.js".into(),
                Route::ok("text/javascript", "/* parent */")
                    .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
            ),
            (
                "/child-no-coep.js".into(),
                Route::ok("text/javascript", "/* child */"),
            ),
        ]))
        .expect("test server starts");
        let origin = url::Url::parse(&server.url("/")).unwrap().origin();
        let origin_str = origin.ascii_serialization();
        let (mut host, forwarded, _renderer) = io_thread_host();
        // Loader 10: document with `unsafe-none` in a secure context.
        host.loaders.lock().unwrap().params.insert(
            10,
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: server.url("/"),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    origin.clone(),
                )),
                top_level_origin: origin.is_tuple().then(|| origin.clone()),
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&origin),
                origin: origin.clone(),
                trusted: TrustedParams {
                    site_for_cookies: Some(origin_str.clone()),
                    top_frame_site: Some(origin_str.clone()),
                    frame_site: Some(origin_str.clone()),
                    initiator: Some(origin_str.clone()),
                    ..TrustedParams::default()
                },
                policy_container: net::policy_container::PolicyContainer {
                    embedder_policy: Coep::UnsafeNone,
                    is_web_secure_context: true,
                    ..Default::default()
                },
            },
        );
        let parent = dedicated(11);
        let parent_token = WorkerToken::Dedicated(parent);
        let mut parent_req =
            ResourceRequest::try_new(server.url("/parent.js"), RequestDestination::Worker).unwrap();
        parent_req.initiator = Some(origin_str.clone());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: parent,
            parent_worker: None,
            loader: 10,
            request: parent_req,
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while host.workers[&parent_token].embedder_policy.get().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "parent worker script did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            host.workers[&parent_token]
                .embedder_policy
                .get()
                .map(|p| p.value),
            Some(Coep::RequireCorp)
        );

        // Nested child without COEP must be blocked by parent's RequireCorp
        // even though document loader 10 has UnsafeNone.
        let child = dedicated(12);
        let child_token = WorkerToken::Dedicated(child);
        let mut child_req =
            ResourceRequest::try_new(server.url("/child-no-coep.js"), RequestDestination::Worker)
                .unwrap();
        child_req.initiator = Some(origin_str.clone());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: child,
            parent_worker: Some(parent_token),
            loader: 10,
            request: child_req,
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while host
            .loads
            .lock()
            .unwrap()
            .contains_key(&LoadKey::WorkerScript {
                worker: child,
                request_id: 70,
            })
        {
            assert!(
                std::time::Instant::now() < deadline,
                "child worker script did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            host.workers[&child_token].embedder_policy.get(),
            None,
            "blocked nested worker must not record an accepted COEP"
        );

        // Nested `data:` worker inherits parent worker's RequireCorp COEP and
        // gets its own opaque blob partition shared only with its descendants.
        let data_w = dedicated(13);
        let data_token = WorkerToken::Dedicated(data_w);
        let mut data_req =
            ResourceRequest::try_new("data:text/javascript,1", RequestDestination::Worker).unwrap();
        data_req.initiator = Some(origin_str.clone());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: data_w,
            parent_worker: Some(parent_token),
            loader: 10,
            request: data_req,
        }));
        assert_eq!(
            host.workers[&data_token]
                .params
                .policy_container
                .embedder_policy,
            Coep::RequireCorp
        );
        let data_part = BlobPartition::Opaque {
            renderer: host.renderer_id,
            loader: 10,
            worker: Some(data_token),
        };
        host.on_message(routed(register_blob_through(
            Some(data_token),
            10,
            "blob:null/from-data",
        )));
        assert!(blob_loads_in(&host, &data_part, "blob:null/from-data"));
        assert!(!blob_loads_in(
            &host,
            &BlobPartition::Opaque {
                renderer: host.renderer_id,
                loader: 10,
                worker: None,
            },
            "blob:null/from-data"
        ));
        // Nested blob worker created by `data_w` shares `data_w`'s opaque partition.
        let nested_blob = dedicated(14);
        let nested_blob_token = WorkerToken::Dedicated(nested_blob);
        let mut nested_req =
            ResourceRequest::try_new("blob:null/from-data", RequestDestination::Worker).unwrap();
        nested_req.initiator = Some("null".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: nested_blob,
            parent_worker: Some(data_token),
            loader: 10,
            request: nested_req,
        }));
        assert_eq!(
            host.workers[&nested_blob_token].blob_partition(host.renderer_id),
            data_part
        );
        assert!(host.workers[&nested_blob_token].opaque);
        // Its script, from `data_w`'s opaque store, sets its policy as its
        // head comes from `net`'s thread.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while host.workers[&nested_blob_token]
            .embedder_policy
            .get()
            .is_none()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "nested blob worker loaded from parent data: worker's opaque store"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Sibling `data:` worker cannot read `data_w`'s blob URL.
        let sibling_data = dedicated(15);
        let sibling_part = BlobPartition::Opaque {
            renderer: host.renderer_id,
            loader: 10,
            worker: Some(WorkerToken::Dedicated(sibling_data)),
        };
        assert!(!blob_loads_in(&host, &sibling_part, "blob:null/from-data"));
        // Missing parent worker fails without blaming the renderer.
        let orphan = dedicated(16);
        let mut orphan_req =
            ResourceRequest::try_new("data:text/javascript,3", RequestDestination::Worker).unwrap();
        orphan_req.initiator = Some("null".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: orphan,
            parent_worker: Some(worker_token(99)),
            loader: 10,
            request: orphan_req,
        }));
        assert!(!host.workers.contains_key(&WorkerToken::Dedicated(orphan)));
        assert!(forwarded.try_recv().is_err());
    }

    /// A host of no renderer (`RendererLauncher::Detached`), for what it
    /// decides itself.
    pub(crate) fn detached() -> RenderProcessHost {
        let partition = crate::StoragePartition::new(
            &crate::Profile::in_memory(),
            crate::NetworkContextParams::default(),
        )
        .unwrap();
        detached_in(partition, Box::new(|_, _| {}))
    }

    /// [`detached`] in `partition`, what it sends the tab given to
    /// `on_message`.
    fn detached_in(
        partition: crate::StoragePartition,
        on_message: RendererMessageCallback,
    ) -> RenderProcessHost {
        let flags = RendererFlags {
            test_fonts: true,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: false,
            automation: false,
            user_agent: crate::user_agent(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: renderer::NEW_CONTENT_RENDERING_DELAY,
        };
        let (viz, _) = crossbeam_channel::unbounded();
        RenderProcessHost::launch(
            flags,
            &RendererLauncher::Detached,
            viz,
            partition,
            on_message,
        )
        .unwrap()
    }

    /// A host of no renderer, ended, lets go of it as one whose channel
    /// closed: the partition, which outlives it, no longer delivers to it,
    /// and the tab is told it went.
    #[test]
    fn a_detached_renderer_ended_goes_as_one_whose_channel_closed() {
        let partition = crate::StoragePartition::new(
            &crate::Profile::in_memory(),
            crate::NetworkContextParams::default(),
        )
        .unwrap();
        let (told, tab) = crossbeam_channel::unbounded();
        let host = detached_in(
            partition.clone(),
            Box::new(move |_, msg| {
                let _ = told.send(msg);
            }),
        );
        let id = host.renderer_id;
        assert!(partition.broadcast_channels().knows_renderer(id));
        drop(host);
        assert!(!partition.broadcast_channels().knows_renderer(id));
        assert!(matches!(
            tab.try_iter().last(),
            Some(Ok(Routed {
                msg: RendererHostMsg::RendererGone,
                ..
            }))
        ));
    }

    /// A host the tabs let go of (unloaded once another renderer took its
    /// frames, or abandoned once replaced) tells them its renderer went,
    /// once and at once: what waits on it in a tab it has no frame in (a
    /// navigation it began there) won't hear from it again.
    #[test]
    fn a_renderer_let_go_of_is_heard_gone_once() {
        for unload in [true, false] {
            let partition = crate::StoragePartition::new(
                &crate::Profile::in_memory(),
                crate::NetworkContextParams::default(),
            )
            .unwrap();
            let (told, tab) = crossbeam_channel::unbounded();
            let host = detached_in(
                partition,
                Box::new(move |renderer, msg| {
                    let _ = told.send((renderer, msg));
                }),
            );
            let id = RendererId(host.renderer_id);
            let _ = tab.try_iter().count();
            if unload {
                host.unload();
            } else {
                host.abandon();
            }
            let gone: Vec<RendererId> = tab
                .try_iter()
                .filter_map(|(renderer, msg)| match msg {
                    Ok(Routed {
                        local_root: None,
                        msg: RendererHostMsg::RendererGone,
                    }) => Some(renderer),
                    _ => None,
                })
                .collect();
            assert_eq!(gone, [id], "unload: {unload}");
        }
    }

    fn loader_of(top: Option<&str>) -> LoaderParams {
        let origin = url::Origin::new_opaque();
        LoaderParams {
            top_frame: net::TopFrameId::unique(),
            reporting_source: None,
            document_url: String::new(),
            reporting_target: None,
            isolation: None,
            permissions_policy: Arc::new(site::PermissionsPolicy::default_for_opaque()),
            top_level_origin: None,
            top_level_credentials: None,
            storage_key: site::StorageKey::first_party(&origin),
            origin,
            trusted: TrustedParams {
                top_frame_site: top.map(str::to_owned),
                ..TrustedParams::default()
            },
            policy_container: net::policy_container::PolicyContainer {
                opener_policy: net::cross_origin_opener_policy::CrossOriginOpenerPolicy::UnsafeNone,
                ..Default::default()
            },
        }
    }

    /// A renderer locked to a cross-origin isolated group's site takes
    /// loaders of that group alone, and one locked to a site that isn't
    /// isolated none of a group's.
    #[test]
    fn a_renderer_takes_loaders_of_its_isolation_alone() {
        let a = url::Url::parse("https://a.example/").unwrap().origin();
        let b = url::Url::parse("https://b.example/").unwrap().origin();
        let site = |isolation: Option<&url::Origin>| {
            crate::site_info::SiteInfo::of_document(
                "https://a.example/",
                &crate::frame_tree::CommittedOrigin {
                    origin: a.clone(),
                    local: false,
                },
                false,
            )
            .unwrap()
            .isolated(isolation.cloned())
        };
        let loader = |isolation: Option<&url::Origin>| LoaderParams {
            isolation: isolation.cloned(),
            origin: a.clone(),
            ..loader_of(Some("https://a.example"))
        };
        let mut isolated = detached();
        assert_eq!(isolated.set_site_info(site(Some(&a))), Ok(()));
        assert!(isolated.register_loader(loader(Some(&a))).is_ok());
        for other in [None, Some(&b)] {
            assert_eq!(
                isolated.register_loader(loader(other)),
                Err(ProcessLockMismatch),
                "{other:?}"
            );
        }
        let mut plain = detached();
        assert_eq!(plain.set_site_info(site(None)), Ok(()));
        assert!(plain.register_loader(loader(None)).is_ok());
        assert_eq!(
            plain.register_loader(loader(Some(&a))),
            Err(ProcessLockMismatch)
        );
    }

    #[test]
    fn media_urls_are_a_documents_till_it_goes() {
        let host = detached();
        let known = |loader| host.knows_media_urls_of(loader);
        let opaque = || LoaderParams {
            origin: url::Origin::new_opaque(),
            ..loader_of(None)
        };
        let first = host.register_loader(opaque()).unwrap();
        let second = host.register_loader(opaque()).unwrap();
        assert!(known(first) && known(second));
        host.forget_media_urls(first);
        assert!(!known(first) && known(second));
        // What else is known of it stays, for its requests on their way.
        assert!(host.loader_params(first).is_some());
    }

    /// The first document of a site a renderer commits locks it to that
    /// site, for good: another's is refused, the same one's taken. Before
    /// it is locked it is given loaders of an opaque origin's documents
    /// alone; after, of its site's too, of another's never.
    #[test]
    fn a_renderer_is_locked_to_its_first_site() {
        let site = |url: &str| {
            crate::site_info::SiteInfo::of_document(
                url,
                &crate::frame_tree::CommittedOrigin {
                    origin: url::Url::parse(url).unwrap().origin(),
                    local: false,
                },
                false,
            )
            .unwrap()
        };
        let of = |url: Option<&str>| LoaderParams {
            origin: url.map_or_else(url::Origin::new_opaque, |url| {
                url::Url::parse(url).unwrap().origin()
            }),
            ..loader_of(None)
        };
        let mut host = detached();
        assert_eq!(
            host.register_loader(of(Some("https://a.example/"))),
            Err(ProcessLockMismatch)
        );
        assert!(host.register_loader(of(None)).is_ok());
        assert_eq!(host.set_site_info(site("https://a.example/")), Ok(()));
        assert_eq!(host.set_site_info(site("https://www.a.example/")), Ok(()));
        assert_eq!(
            host.set_site_info(site("https://b.example/")),
            Err(Box::new(site("https://a.example/")))
        );
        assert_eq!(host.site_info(), Some(&site("https://a.example/")));
        assert!(host.register_loader(of(Some("https://a.example/"))).is_ok());
        assert!(host.register_loader(of(None)).is_ok());
        assert_eq!(
            host.register_loader(of(Some("https://b.example/"))),
            Err(ProcessLockMismatch)
        );
        host.kill();
    }

    /// `register_loader` checks the frame's own origin against the process
    /// lock (and optional origin keying), not the tab's top-level site
    /// (`top_frame_site`): a subframe hosted in `b.example` under top-level
    /// `a.example` is allowed in `b.example`'s process and refused in
    /// `a.example`'s.
    #[test]
    fn the_loader_lock_checks_the_frames_origin_not_the_top_frame() {
        let loader_for = |frame_url: Option<&str>, top: Option<&str>| {
            let origin = frame_url.map_or_else(url::Origin::new_opaque, |u| {
                url::Url::parse(u).unwrap().origin()
            });
            LoaderParams {
                top_frame: net::TopFrameId::unique(),
                reporting_source: None,
                document_url: String::new(),
                reporting_target: None,
                isolation: None,
                permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                    None,
                    &[],
                    Vec::new(),
                    origin.clone(),
                )),
                top_level_origin: None,
                top_level_credentials: None,
                storage_key: site::StorageKey::first_party(&origin),
                origin,
                trusted: TrustedParams {
                    top_frame_site: top.map(str::to_owned),
                    ..TrustedParams::default()
                },
                policy_container: net::policy_container::PolicyContainer {
                    opener_policy:
                        net::cross_origin_opener_policy::CrossOriginOpenerPolicy::UnsafeNone,
                    ..Default::default()
                },
            }
        };
        let b_site = crate::site_info::SiteInfo::of_document(
            "https://b.example/",
            &crate::frame_tree::CommittedOrigin {
                origin: url::Url::parse("https://b.example/").unwrap().origin(),
                local: false,
            },
            false,
        )
        .unwrap();

        let mut host = detached();
        // Unlocked host refuses tuple frame origin even with opaque top site.
        assert_eq!(
            host.register_loader(loader_for(Some("https://b.example/"), None)),
            Err(ProcessLockMismatch)
        );
        // Unlocked host admits opaque frame origin.
        assert!(
            host.register_loader(loader_for(None, Some("https://a.example")))
                .is_ok()
        );
        assert_eq!(host.set_site_info(b_site), Ok(()));
        // Frame of b.example embedded in top-level a.example: allowed in b.example's process.
        assert!(
            host.register_loader(loader_for(
                Some("https://sub.b.example/x"),
                Some("https://a.example")
            ))
            .is_ok()
        );
        // Frame of a.example trying to get a loader in b.example's process: refused.
        assert_eq!(
            host.register_loader(loader_for(
                Some("https://a.example/"),
                Some("https://a.example")
            )),
            Err(ProcessLockMismatch)
        );
        host.kill();

        // Origin-keyed lock rejects same-site sibling origins.
        let sub_origin = url::Url::parse("https://sub.b.example/").unwrap().origin();
        let mut origin_host = detached();
        assert_eq!(
            origin_host.set_site_info(crate::site_info::SiteInfo::for_origin(sub_origin)),
            Ok(())
        );
        assert!(
            origin_host
                .register_loader(loader_for(
                    Some("https://sub.b.example/x"),
                    Some("https://a.example")
                ))
                .is_ok()
        );
        assert_eq!(
            origin_host.register_loader(loader_for(
                Some("https://b.example/x"),
                Some("https://a.example")
            )),
            Err(ProcessLockMismatch)
        );
        origin_host.kill();
    }

    /// A blob URL is registered through a loader the renderer was given,
    /// the worker's for a worker's, and is of the loader's origin or an
    /// opaque one: a loader of an opaque origin registers only an opaque
    /// one. Another renderer's URL isn't taken, revoked or not; its own is
    /// taken again. Each refused is bad, and registers nothing.
    #[test]
    fn a_blob_url_is_of_its_loaders_origin_and_no_one_elses() {
        let (mut host, forwarded, _renderer) = io_thread_host();
        let refused = |host: &mut IoThreadHost, msg: RendererHostMsg| {
            host.on_message(routed(msg));
            forwarded.try_recv().ok().and_then(Result::err)
        };
        assert_eq!(
            refused(&mut host, register_blob(None, "blob:https://a.example/a")),
            None
        );
        assert!(blob_loads(&host, "blob:https://a.example/a"));
        assert_eq!(refused(&mut host, register_blob(None, "blob:null/a")), None);
        assert!(blob_loads_in(
            &host,
            &BlobPartition::Opaque {
                renderer: host.renderer_id,
                loader: 1,
                worker: None,
            },
            "blob:null/a"
        ));
        assert!(!blob_loads(&host, "blob:null/a"));
        assert_eq!(
            refused(&mut host, register_blob_through(None, 2, "blob:null/b")),
            None,
            "an opaque loader's"
        );
        for (loader, url) in [
            (1, "blob:https://b.example/b"),
            (1, "blob:http://a.example/b"),
            (1, "https://a.example/b"),
            (1, "not a URL"),
            (2, "blob:https://a.example/b"),
        ] {
            assert_eq!(
                refused(&mut host, register_blob_through(None, loader, url)),
                Some(BadMessageReason::BlobUrlOriginMismatch),
                "{url} through {loader}"
            );
            assert!(!blob_loads(&host, url), "{url}");
        }
        assert_eq!(
            refused(
                &mut host,
                register_blob_through(None, 9, "blob:https://a.example/c")
            ),
            Some(BadMessageReason::UnknownLoader)
        );
        let w1 = dedicated(1);
        let mut script =
            ResourceRequest::try_new("data:text/javascript,1", RequestDestination::Worker).unwrap();
        script.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 70,
            worker: w1,
            parent_worker: None,
            loader: 1,
            request: script,
        }));
        assert_eq!(
            refused(
                &mut host,
                register_blob_through(Some(WorkerToken::Dedicated(w1)), 2, "blob:null/w")
            ),
            Some(BadMessageReason::WorkerLoaderMismatch)
        );

        let theirs = host.renderer_id.saturating_add(1);
        let a_origin = url::Url::parse("https://a.example/").unwrap().origin();
        let other_top = url::Url::parse("https://other.example/").unwrap().origin();
        let same_key = a_example_partition();
        let third_party_key =
            BlobPartition::StorageKey(site::StorageKey::of_frame(&a_origin, [&other_top]));
        for (url, part) in [
            ("blob:https://a.example/theirs", &same_key),
            ("blob:https://a.example/revoked", &same_key),
            ("blob:https://a.example/other-top", &third_party_key),
        ] {
            host.network
                .register_blob_url(
                    theirs,
                    None,
                    part.clone(),
                    url,
                    "text/plain".to_owned(),
                    b"theirs"[..].into(),
                    net::policy_container::PolicyContainer::default(),
                )
                .unwrap();
        }
        host.network
            .revoke_blob_url(&same_key, "blob:https://a.example/revoked");
        for url in [
            "blob:https://a.example/theirs",
            "blob:https://a.example/revoked#f",
            "blob:https://a.example/other-top",
        ] {
            assert_eq!(
                refused(&mut host, register_blob(None, url)),
                Some(BadMessageReason::BlobUrlTaken),
                "{url}"
            );
        }
        // Same-StorageKey cross-renderer blob is readable (and kept intact).
        let read_theirs = host.network.read_blob_url(
            &ResourceRequest::try_new("blob:https://a.example/theirs", RequestDestination::Empty)
                .unwrap(),
            Some(&same_key),
        );
        assert_eq!(read_theirs.unwrap().body.as_ref(), b"theirs");
        // Revoked and third-party-partitioned blobs are not readable here.
        assert!(!blob_loads(&host, "blob:https://a.example/revoked#f"));
        assert!(!blob_loads(&host, "blob:https://a.example/other-top"));
        assert_eq!(
            refused(&mut host, register_blob(None, "blob:https://a.example/a")),
            None
        );
        assert!(forwarded.try_recv().is_err());
    }

    /// A font thread of the test's own, the test fonts its system's.
    fn test_font_service() -> &'static FontDataService {
        let service = FontDataService::start(|| {
            let fonts = std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/test_fonts"
            ));
            text::SystemFontManager::for_testing(&[fonts], &[("serif", "Lato")])
        })
        .expect("a font thread");
        Box::leak(Box::new(service))
    }

    /// `msg`, a sync call, sent as the renderer's thread sends it: its
    /// answer waited for from before.
    fn ask(host: &mut IoThreadHost, renderer: &renderer::RendererReceiver, msg: RendererHostMsg) {
        if let Some(request_id) = msg.sync_request_id() {
            renderer.expect_reply_for_testing(request_id);
        }
        host.on_message(routed(msg));
    }

    /// The answer to call `request_id` that reaches `renderer`, waited
    /// for no longer than a test would.
    fn reply(renderer: &'static renderer::RendererReceiver, request_id: u64) -> RendererMsg {
        let (got, reply) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = got.send(renderer.reply_for_testing(request_id));
        });
        reply
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("an answer")
            .expect("the renderer's queue is there")
    }

    fn family_named(fonts: &FontDataService, name: &str) -> u32 {
        fonts
            .names()
            .names
            .iter()
            .find(|(each, _)| each == name)
            .expect("the family")
            .1
    }

    /// A renderer's questions of the system's fonts go to the font thread,
    /// which answers the renderer itself: a family's faces, each with its
    /// file's number, the file of that number open to read, a script's
    /// fallback.
    #[test]
    fn the_font_thread_answers_what_the_io_thread_passes_on() {
        let (mut host, forwarded, renderer) = io_thread_host();
        let fonts = test_font_service();
        host.fonts = Some(fonts);
        let renderer = &*Box::leak(Box::new(renderer));
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFamily {
                family: family_named(fonts, "Ahem"),
                request_id: 1,
            },
        );
        let RendererMsg::FontFamily {
            faces: Some(faces), ..
        } = reply(renderer, 1)
        else {
            panic!("no faces");
        };
        assert_eq!(faces.name, "Ahem");
        assert_eq!(faces.faces.len(), 1);
        assert_eq!(faces.faces[0].index, 0);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: vec![faces.faces[0].file],
                request_id: 2,
            },
        );
        let RendererMsg::FontFiles { files, .. } = reply(renderer, 2) else {
            panic!("no files");
        };
        let [Some(file)] = <[_; 1]>::try_from(files).expect("one file") else {
            panic!("the file wasn't opened");
        };
        let ahem = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/test_fonts/Ahem.ttf"
        ))
        .unwrap();
        assert_eq!(&file.map().expect("mapped")[..], &ahem[..]);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFallback {
                script: *b"Latn",
                language: None,
                request_id: 3,
            },
        );
        assert!(matches!(
            reply(renderer, 3),
            RendererMsg::FontFallback { families, .. } if families.is_empty()
        ));
        assert!(forwarded.try_recv().is_err());
    }

    /// What the browser gave no number, more files than go with a message,
    /// no file, a script that is no tag, and any question from a renderer
    /// it doesn't serve the fonts are bad: failed (let go unanswered), so
    /// the renderer waits no more, and told to the UI thread as the reason.
    #[test]
    fn the_io_thread_refuses_font_questions_of_nothing_it_gave() {
        let (mut host, forwarded, renderer) = io_thread_host();
        let fonts = test_font_service();
        host.fonts = Some(fonts);
        let renderer = &*Box::leak(Box::new(renderer));
        let refused = |request_id| {
            assert_eq!(
                forwarded.try_recv().unwrap().err(),
                Some(BadMessageReason::FontRequest),
                "{request_id}"
            );
            assert!(matches!(
                reply(renderer, request_id),
                RendererMsg::RequestFailed {
                    id,
                    worker: None,
                    reason: protocol::request::RequestFailure::Dropped,
                } if id == request_id
            ));
        };
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFamily {
                family: fonts.names().families,
                request_id: 1,
            },
        );
        refused(1);
        // No family answered yet: no file numbered.
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: vec![0],
                request_id: 2,
            },
        );
        refused(2);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFamily {
                family: family_named(fonts, "Lato"),
                request_id: 3,
            },
        );
        let RendererMsg::FontFamily {
            faces: Some(faces), ..
        } = reply(renderer, 3)
        else {
            panic!("no faces");
        };
        let file = faces.faces[0].file;
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: vec![file.checked_add(1).unwrap()],
                request_id: 4,
            },
        );
        refused(4);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: vec![file; 17],
                request_id: 5,
            },
        );
        refused(5);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: Vec::new(),
                request_id: 6,
            },
        );
        refused(6);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFallback {
                script: *b"La1n",
                language: None,
                request_id: 7,
            },
        );
        refused(7);
        // Chinese characters alone are of a language.
        for (script, request_id) in [(*b"Hani", 12), (*b"Latn", 13)] {
            ask(
                &mut host,
                renderer,
                RendererHostMsg::GetFontFallback {
                    script,
                    language: Some(gfx::HanLanguage::Japanese),
                    request_id,
                },
            );
        }
        assert!(matches!(
            reply(renderer, 12),
            RendererMsg::FontFallback { .. }
        ));
        refused(13);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontUniqueName {
                name: String::new(),
                request_id: 10,
            },
        );
        refused(10);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontUniqueName {
                name: "a".repeat(protocol::font::FONT_UNIQUE_NAME_MAX_BYTES + 1),
                request_id: 11,
            },
        );
        refused(11);
        // Sixteen of it is one message's worth.
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFiles {
                files: vec![file; 16],
                request_id: 8,
            },
        );
        assert!(matches!(
            reply(renderer, 8),
            RendererMsg::FontFiles { files, .. } if files.len() == 16 && files.iter().all(Option::is_some)
        ));
        host.fonts = None;
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontFamily {
                family: 0,
                request_id: 9,
            },
        );
        refused(9);
        ask(
            &mut host,
            renderer,
            RendererHostMsg::GetFontUniqueName {
                name: "Ahem".to_owned(),
                request_id: 12,
            },
        );
        refused(12);
        assert!(forwarded.try_recv().is_err());
    }

    /// What the IO thread reads of a renderer's for Viz that can't be right
    /// whatever Viz holds is refused there; whose sink it is, and what it
    /// may embed, isn't looked at: Viz checks that.
    #[test]
    fn what_cant_be_right_is_refused_as_it_is_read() {
        use protocol::viz::{
            CompositorFrame, CompositorFrameMetadata, CompositorFrameSinkMsg, CompositorRenderPass,
            DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES, DrawQuad, HitTestFlags, HitTestRegion,
            HitTestRegionList, InvalidFrameSinkMsg, LocalSurfaceId,
            MAX_ACTIVATION_DEADLINE_IN_FRAMES, MAX_ACTIVATION_DEPENDENCIES, MAX_HIT_TEST_REGIONS,
            Material, RenderPassId, SharedQuadState, SurfaceId, SurfaceRange,
        };
        // A sink no one granted: not this check's to refuse.
        let sink = FrameSinkId {
            client_id: 2,
            sink_id: 9,
        };
        let surface = SurfaceId {
            frame_sink_id: FrameSinkId {
                client_id: 3,
                sink_id: 1,
            },
            local_surface_id: LocalSurfaceId {
                parent_sequence_number: 1,
                child_sequence_number: 0,
                embed_token: EmbedToken([0xAA; 16]),
            },
        };
        let frame = |deps: Vec<SurfaceId>, deadline: u32, regions: Vec<HitTestRegion>| {
            let area = gfx::RectF::new(0.0, 0.0, 100.0, 100.0);
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id: LocalSurfaceId::default(),
                frame: CompositorFrame {
                    metadata: CompositorFrameMetadata {
                        device_scale_factor: 1.0,
                        frame_token: 1,
                        root_background_color: gfx::Color::WHITE,
                        activation_dependencies: deps,
                        deadline_in_frames: deadline,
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
                            material: Material::Surface {
                                surface_range: SurfaceRange::single(surface),
                                default_background_color: gfx::Color::TRANSPARENT,
                            },
                        }],
                    }],
                    hit_test: Some(Box::new(HitTestRegionList {
                        flags: HitTestFlags::MINE,
                        bounds: area,
                        regions,
                    })),
                },
            }
        };
        let region = HitTestRegion {
            surface_range: SurfaceRange::single(surface),
            flags: HitTestFlags::CHILD_SURFACE,
            rect: gfx::RectF::new(0.0, 0.0, 50.0, 50.0),
            transform: gfx::Transform::IDENTITY,
            sorting_context_id: 0,
        };
        let checked = |msg| {
            check_frame_sink(&ToSink {
                frame_sink_id: sink,
                msg,
            })
        };
        let default_deadline = DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES;
        assert_eq!(
            checked(CompositorFrameSinkMsg::SetNeedsBeginFrame(true)),
            Ok(())
        );
        assert_eq!(
            checked(frame(vec![surface], default_deadline, vec![region])),
            Ok(())
        );
        assert_eq!(
            checked(CompositorFrameSinkMsg::CreateSharedImage {
                mailbox: protocol::viz::Mailbox(1),
                size: gfx::Size::new(2, 2),
                format: protocol::viz::SharedImageFormat::Rgba8Premul,
                pixels: protocol::RegionBuffer::from(bytes::Bytes::from(vec![0; 15])),
            }),
            Err(BadMessageReason::FrameSink(
                InvalidFrameSinkMsg::SharedImagePixels
            ))
        );
        assert_eq!(
            checked(frame(
                Vec::new(),
                default_deadline,
                vec![region; MAX_HIT_TEST_REGIONS + 1]
            )),
            Err(BadMessageReason::FrameSink(
                InvalidFrameSinkMsg::HitTestRegions
            ))
        );
        assert_eq!(
            checked(frame(
                vec![surface; MAX_ACTIVATION_DEPENDENCIES + 1],
                default_deadline,
                Vec::new()
            )),
            Err(BadMessageReason::FrameSink(
                InvalidFrameSinkMsg::InvalidActivationSync
            ))
        );
        assert_eq!(
            checked(frame(
                vec![surface],
                MAX_ACTIVATION_DEADLINE_IN_FRAMES + 1,
                Vec::new()
            )),
            Err(BadMessageReason::FrameSink(
                InvalidFrameSinkMsg::InvalidActivationSync
            ))
        );
    }

    /// The browser tells Viz what a renderer process's sinks may do as it
    /// changes, and numbers the revocations of what one may embed, one
    /// after another for each sink, as Viz takes them: another token of a
    /// child's, the child's taken away, or all of them; letting a sink
    /// embed what it may already numbers nothing, nor does taking away
    /// what it may not. A sink retired goes with what it could embed. Each
    /// change that allows something is counted, as the GPU process counts
    /// them, for the renderer to wait for.
    #[test]
    fn the_browser_numbers_what_it_tells_viz_a_process_s_sinks_may_embed() {
        let process = ChildProcessId(4);
        let (viz, told) = crossbeam_channel::unbounded();
        let mut granted = GrantedSinks::new(VizSender::from(viz), process, None);
        let told = || -> Vec<SinkGrant> {
            told.try_iter()
                .map(|msg| match msg {
                    VizMsg::Grant(p, grant) if p == process => grant,
                    msg => panic!("not a grant of the process's: {msg:?}"),
                })
                .collect()
        };
        let root = LocalFrameToken([0x11; 16]);
        let parent = FrameSinkId {
            client_id: 5,
            sink_id: 1,
        };
        let child = FrameSinkId {
            client_id: 6,
            sink_id: 1,
        };
        let other = FrameSinkId {
            client_id: 7,
            sink_id: 1,
        };
        let (a, b) = (EmbedToken([0xAA; 16]), EmbedToken([0xBB; 16]));
        granted.add_local_root_sink(root, parent);
        assert_eq!(told(), [SinkGrant::Own(parent)]);
        assert_eq!(
            granted.told, 1,
            "each grant counted, as the GPU process counts them"
        );

        assert_eq!(granted.grant_embed(parent, child, a), Ok(0));
        assert_eq!(granted.grant_embed(parent, child, a), Ok(0), "again");
        assert_eq!(
            granted.grant_embed(parent, child, b),
            Ok(1),
            "another token"
        );
        assert_eq!(
            granted.grant_embed(parent, other, a),
            Ok(1),
            "another child"
        );
        let embed = |child, token, epoch| SinkGrant::Embed {
            parent,
            child,
            token,
            epoch,
        };
        assert_eq!(
            told(),
            [
                embed(child, a, 0),
                embed(child, a, 0),
                embed(child, b, 1),
                embed(other, a, 1)
            ]
        );

        assert_eq!(granted.revoke_embed(parent, child), Ok(Some(2)));
        assert_eq!(granted.revoke_embed(parent, child), Ok(None), "again");
        assert_eq!(
            granted.revoke_embed(other, child),
            Ok(None),
            "no such parent"
        );
        assert_eq!(
            told(),
            [SinkGrant::RevokeEmbed {
                parent,
                child,
                epoch: 2
            }]
        );
        assert_eq!(granted.revoke_all_embeds(parent), Ok(()));
        assert_eq!(granted.revoke_all_embeds(parent), Ok(()), "none left");
        assert_eq!(granted.revoke_all_embeds(other), Ok(()), "no such parent");
        assert_eq!(told(), [SinkGrant::RevokeAllEmbeds { parent, epoch: 3 }]);
        assert_eq!(granted.told, 7);
        // Nothing allowed more: not counted.
        granted.tell(SinkGrant::ChannelGone);
        assert_eq!(told(), [SinkGrant::ChannelGone]);
        assert_eq!(granted.told, 7);
        assert_eq!(granted.grant_embed(parent, child, a), Ok(3));
        let _ = told();

        // The numbers run out after `u64::MAX`: not one is given again.
        granted.embeds.get_mut(&parent).unwrap().epoch = u64::MAX;
        assert_eq!(granted.grant_embed(parent, child, b), Err(EpochsExhausted));
        assert_eq!(granted.revoke_embed(parent, child), Err(EpochsExhausted));
        granted
            .embeds
            .get_mut(&parent)
            .unwrap()
            .active
            .insert(child, a);
        assert_eq!(granted.revoke_all_embeds(parent), Err(EpochsExhausted));
        assert_eq!(told(), []);

        granted.retire_local_root_sink(root, Some(9));
        granted.retire_local_root_sink(root, Some(10));
        assert_eq!(
            told(),
            [SinkGrant::Retire {
                sink: parent,
                epoch: Some(9)
            }],
            "once"
        );
        assert!(granted.embeds.is_empty());
        drop(granted);
        assert_eq!(told(), [SinkGrant::HostGone]);
    }

    /// A GPU process started in place of one gone is told what the
    /// process may do as it is now, counted from 0: the sinks it has; the
    /// sinks retired that it hasn't acknowledged (let have, then retired,
    /// as what it sent them may still come); each parent's revocations'
    /// epoch, when there were any, before what it may embed as of it.
    #[test]
    fn a_gpu_process_started_again_is_told_what_a_process_may_do_now() {
        let process = ChildProcessId(4);
        let (viz, told) = crossbeam_channel::unbounded();
        let mut granted = GrantedSinks::new(VizSender::from(viz), process, None);
        let sink = |client_id| FrameSinkId {
            client_id,
            sink_id: 1,
        };
        let root = |n| LocalFrameToken([n; 16]);
        let (a, b) = (EmbedToken([0xAA; 16]), EmbedToken([0xBB; 16]));
        let (parent, other_parent, child, other_child) = (sink(1), sink(2), sink(3), sink(4));
        granted.add_local_root_sink(root(1), parent);
        granted.add_local_root_sink(root(2), other_parent);
        assert_eq!(granted.grant_embed(parent, child, a), Ok(0));
        assert_eq!(granted.grant_embed(parent, child, b), Ok(1));
        assert_eq!(granted.grant_embed(parent, other_child, a), Ok(1));
        assert_eq!(granted.revoke_embed(parent, other_child), Ok(Some(2)));
        assert_eq!(granted.grant_embed(other_parent, child, a), Ok(0));
        // Retired: acknowledged, not yet, and as long as the process lives.
        for (n, epoch) in [(5, Some(5)), (6, Some(7)), (7, None), (8, Some(9))] {
            granted.add_local_root_sink(root(n), sink(n.into()));
            granted.retire_local_root_sink(root(n), epoch);
        }
        granted.ack_retired(4);
        assert_eq!(granted.retiring.len(), 4, "none acknowledged");
        granted.ack_retired(7);
        told.try_iter().for_each(drop);

        granted.tell_again();
        let again: Vec<SinkGrant> = told
            .try_iter()
            .map(|msg| match msg {
                VizMsg::Grant(p, grant) if p == process => grant,
                msg => panic!("not a grant of the process's: {msg:?}"),
            })
            .collect();
        let (owned, rest) = again.split_at(2);
        assert!(owned.contains(&SinkGrant::Own(parent)));
        assert!(owned.contains(&SinkGrant::Own(other_parent)));
        let (retired, embeds) = rest.split_at(4);
        assert_eq!(
            retired,
            [
                SinkGrant::Own(sink(7)),
                SinkGrant::Retire {
                    sink: sink(7),
                    epoch: None
                },
                SinkGrant::Own(sink(8)),
                SinkGrant::Retire {
                    sink: sink(8),
                    epoch: Some(9)
                },
            ]
        );
        let restored = [
            SinkGrant::Restored { parent, epoch: 2 },
            SinkGrant::Embed {
                parent,
                child,
                token: b,
                epoch: 2,
            },
        ];
        let not_revoked = [SinkGrant::Embed {
            parent: other_parent,
            child,
            token: a,
            epoch: 0,
        }];
        assert!(
            embeds == [restored.as_slice(), &not_revoked].concat()
                || embeds == [not_revoked.as_slice(), &restored].concat(),
            "{embeds:?}"
        );
        assert_eq!(granted.told, 9, "counted from 0, as the new one counts");
    }

    #[test]
    fn forwarding_modes_filter_all_gone_and_nothing() {
        let ready = Ok(routed(RendererHostMsg::RendererReady));
        let gone = Ok(routed(RendererHostMsg::RendererGone));
        let bad: Result<Routed<RendererHostMsg>, BadMessageReason> =
            Err(BadMessageReason::UnknownLoader);

        assert!(Forwarding::passes(Forwarding::All as u8, &ready));
        assert!(Forwarding::passes(Forwarding::All as u8, &gone));
        assert!(Forwarding::passes(Forwarding::All as u8, &bad));

        assert!(!Forwarding::passes(Forwarding::Gone as u8, &ready));
        assert!(Forwarding::passes(Forwarding::Gone as u8, &gone));
        assert!(!Forwarding::passes(Forwarding::Gone as u8, &bad));

        assert!(!Forwarding::passes(Forwarding::Nothing as u8, &ready));
        assert!(!Forwarding::passes(Forwarding::Nothing as u8, &gone));
        assert!(!Forwarding::passes(Forwarding::Nothing as u8, &bad));
    }

    #[test]
    fn script_engine_locks_on_commit_and_devtools_command_locks_to_javascript() {
        let mut host = detached();
        assert_eq!(host.script_engine(), None);
        assert!(host.admits_script_engine(ScriptEngineKind::JavaScript));
        assert!(host.admits_script_engine(ScriptEngineKind::Wasm));

        // Locking to Wasm refuses JavaScript.
        assert_eq!(host.set_script_engine(ScriptEngineKind::Wasm), Ok(()));
        assert_eq!(host.script_engine(), Some(ScriptEngineKind::Wasm));
        assert!(host.admits_script_engine(ScriptEngineKind::Wasm));
        assert!(!host.admits_script_engine(ScriptEngineKind::JavaScript));
        assert_eq!(
            host.set_script_engine(ScriptEngineKind::JavaScript),
            Err(ScriptEngineKind::Wasm)
        );
        host.kill();

        // Sending a DevTools command before any commit implicitly locks the
        // host to JavaScript so a subsequent Wasm commit swaps processes.
        let mut host = detached();
        let handle = host.handle_for(LocalFrameToken([5; 16]));
        handle.send(RendererMsg::DevToolsAttach {
            session: "s1".into(),
            state: None,
        });
        assert_eq!(
            host.script_engine(),
            None,
            "attaching a session alone does not lock the engine"
        );
        handle.send(RendererMsg::DevToolsMessage {
            session: "s1".into(),
            message: "{}".into(),
            interrupt: false,
        });
        assert_eq!(host.script_engine(), Some(ScriptEngineKind::JavaScript));
        assert!(host.admits_script_engine(ScriptEngineKind::JavaScript));
        assert!(!host.admits_script_engine(ScriptEngineKind::Wasm));
        assert_eq!(
            host.set_script_engine(ScriptEngineKind::Wasm),
            Err(ScriptEngineKind::JavaScript)
        );
        assert_eq!(host.set_script_engine(ScriptEngineKind::JavaScript), Ok(()));
        host.kill();
    }

    #[test]
    fn a_renderer_gone_for_its_queue_keeps_why_unless_it_was_already_ending() {
        // The IO thread closed its channel for what it didn't read.
        let mut host = detached();
        host.queue_full.store(true, Ordering::Release);
        host.ended();
        let exit = host.exit().expect("why is kept");
        assert!(exit.queue_full);
        assert_eq!(exit.bad_message, None);

        // Its channel closed for another reason.
        let mut host = detached();
        host.ended();
        assert_eq!(host.exit(), None);

        // Killed before the browser heard it gone: the kill ended it.
        let mut host = detached();
        host.queue_full.store(true, Ordering::Release);
        host.kill();
        host.ended();
        assert_eq!(host.exit(), None);
    }

    #[test]
    fn a_renderer_is_waited_for_longer_only_while_the_browser_holds_what_it_posted() {
        let ms = std::time::Duration::from_millis;
        let (wait, longer) = (ms(500), ms(5000));
        // Within its wait, whatever it posted.
        assert!(keeps_waiting(ms(100), wait, longer, || 0));
        // Past it: while getters of what it posted are held, up to the
        // longer wait.
        assert!(!keeps_waiting(ms(500), wait, longer, || 0));
        assert!(keeps_waiting(ms(500), wait, longer, || 1));
        assert!(keeps_waiting(ms(4999), wait, longer, || 2));
        assert!(!keeps_waiting(ms(5000), wait, longer, || 1));
        // No longer wait: none.
        assert!(!keeps_waiting(
            ms(500),
            wait,
            std::time::Duration::ZERO,
            || 1
        ));
    }

    #[test]
    fn shutdown_reports_panicked_renderer_thread() {
        let mut clean_host = detached();
        clean_host.renderer_thread = Some(std::thread::spawn(|| {}));
        let ending = clean_host.shutdown().expect("a thread to end");
        assert!(ending.join().expect("ends"), "clean thread returns true");

        let mut panicked_host = detached();
        panicked_host.renderer_thread = Some(std::thread::spawn(|| {
            panic!("simulated renderer thread panic");
        }));
        let ending = panicked_host.shutdown().expect("a thread to end");
        assert!(
            !ending.join().expect("ends"),
            "panicked thread returns false"
        );
    }

    /// A renderer thread that its script being stopped doesn't end (stuck
    /// outside script, here on a channel) is left running a moment after
    /// it was asked to end, and isn't counted as ended.
    #[test]
    fn shutdown_leaves_a_renderer_thread_that_doesnt_end() {
        let (release, released) = crossbeam_channel::bounded::<()>(0);
        let mut host = detached();
        host.renderer_thread = Some(std::thread::spawn(move || while released.recv().is_ok() {}));
        host.terminator = Some(renderer::MainThreadTerminator::default());
        let ending = host.shutdown().expect("a thread to end");
        assert!(!ending.join().expect("ends"), "left running");
        drop(release);
    }

    #[test]
    fn io_thread_validates_blob_tokens_and_same_document_invariants() {
        use protocol::blob::{BlobDataWire, SerializedBlob, WireBlobId};

        let ports = crate::port_router::PortRouting::default();
        let (mut host, forwarded, _renderer) = io_thread_host_of(1, ports);
        let frame = LocalFrameToken([3; 16]);
        let inline_blob = SerializedBlob {
            size: 2,
            content_type: "text/plain".to_owned(),
            file: None,
            data: BlobDataWire::Data(protocol::BigBuffer::from(b"hi".to_vec())),
        };
        let unknown_blob = SerializedBlob {
            size: 1,
            content_type: String::new(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Host(77),
                offset: 0,
                len: 1,
            },
        };
        let route_msg = |message| {
            routed(RendererHostMsg::RouteMessageEvent {
                source: Some(frame),
                source_origin: protocol::Unverified::new(
                    protocol::BoundedUrl::try_new("https://a.test").unwrap(),
                ),
                target: protocol::RemoteFrameToken([4; 16]),
                target_origin: None,
                message,
            })
        };

        // Forged resolved_blobs_token on RouteMessageEvent is rejected.
        host.on_message(route_msg(protocol::renderer::TransferableMessage {
            resolved_blobs_token: Some(1),
            ..Default::default()
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::InvalidBlobRequest)
        );

        // Unknown WireBlobId on RouteMessageEvent is rejected.
        host.on_message(route_msg(protocol::renderer::TransferableMessage {
            message: protocol::renderer::CloneableMessage {
                blobs: vec![unknown_blob.clone()],
                ..Default::default()
            },
            ..Default::default()
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::InvalidBlobRequest)
        );

        // One over a message's limits is refused before its blobs are
        // taken: a renderer's blobs aren't read for a message refused.
        host.on_message(route_msg(protocol::renderer::TransferableMessage {
            offscreen_canvases: vec![
                protocol::renderer::TransferredOffscreenCanvas::default();
                protocol::renderer::MAX_MESSAGE_OBJECTS + 1
            ],
            message: protocol::renderer::CloneableMessage {
                blobs: vec![unknown_blob.clone()],
                ..Default::default()
            },
            ..Default::default()
        }));
        assert_eq!(
            forwarded.try_recv().unwrap().err(),
            Some(BadMessageReason::InvalidPortMessage)
        );

        // Valid inline blob is resolved into the handoff store and stripped from the message.
        host.on_message(route_msg(protocol::renderer::TransferableMessage {
            message: protocol::renderer::CloneableMessage {
                blobs: vec![inline_blob.clone()],
                ..Default::default()
            },
            ..Default::default()
        }));
        match forwarded.try_recv().unwrap().unwrap().msg {
            RendererHostMsg::RouteMessageEvent { message, .. } => {
                assert!(message.message.blobs.is_empty());
                let token = message.resolved_blobs_token.expect("resolved token");
                let resolved = host.resolved_blobs.take(token).expect("stored blobs");
                assert_eq!(resolved.as_slice().len(), 1);
                assert_eq!(resolved.inline_bytes(), 2);
            }
            other => panic!("expected forwarded RouteMessageEvent, got {other:?}"),
        }

        // DidCommitSameDocumentNavigation rejects forged tokens and blobs without state or on traversal acks.
        for bad in [
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url: protocol::BoundedUrl::try_new("https://a.test/#1").unwrap(),
                replace: false,
                state: Some(protocol::BoundedHistoryState::try_new(vec![1]).unwrap()),
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: Some(1),
                navigation_id: None,
            },
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url: protocol::BoundedUrl::try_new("https://a.test/#2").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::try_new(vec![inline_blob.clone()]).unwrap(),
                resolved_blobs_token: None,
                navigation_id: None,
            },
            RendererHostMsg::DidCommitSameDocumentNavigation {
                frame,
                url: protocol::BoundedUrl::try_new("https://a.test/#3").unwrap(),
                replace: false,
                state: Some(protocol::BoundedHistoryState::try_new(vec![1]).unwrap()),
                blobs: protocol::BoundedHistoryBlobs::try_new(vec![inline_blob.clone()]).unwrap(),
                resolved_blobs_token: None,
                navigation_id: Some(9),
            },
            RendererHostMsg::PostPortMessage {
                from: protocol::PortId([9; 16]),
                message: protocol::renderer::TransferableMessage {
                    message: protocol::renderer::CloneableMessage {
                        blobs: vec![unknown_blob],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            },
        ] {
            host.on_message(routed(bad));
            assert_eq!(
                forwarded.try_recv().unwrap().err(),
                Some(BadMessageReason::InvalidBlobRequest)
            );
        }

        // Valid history pushState with inline blob forwards a handoff token.
        host.on_message(routed(RendererHostMsg::DidCommitSameDocumentNavigation {
            frame,
            url: protocol::BoundedUrl::try_new("https://a.test/pushed").unwrap(),
            replace: false,
            state: Some(protocol::BoundedHistoryState::try_new(vec![1, 2, 3]).unwrap()),
            blobs: protocol::BoundedHistoryBlobs::try_new(vec![inline_blob]).unwrap(),
            resolved_blobs_token: None,
            navigation_id: None,
        }));
        match forwarded.try_recv().unwrap().unwrap().msg {
            RendererHostMsg::DidCommitSameDocumentNavigation {
                blobs,
                resolved_blobs_token,
                ..
            } => {
                assert!(blobs.is_empty());
                let token = resolved_blobs_token.expect("history resolved token");
                let resolved = host.resolved_blobs.take(token).expect("history blobs");
                assert_eq!(resolved.inline_bytes(), 2);
            }
            other => panic!("expected forwarded DidCommitSameDocumentNavigation, got {other:?}"),
        }
    }

    #[test]
    fn embedded_credentials_block_non_matching_subresources_and_exempt_navigations_and_xhr() {
        let top = EmbeddedCredentials::from_url_str("https://user:pass@a.example/page").unwrap();
        assert_eq!(top.username, "user");
        assert_eq!(top.password.as_deref(), Some("pass"));
        assert!(EmbeddedCredentials::from_url_str("https://a.example/page").is_none());
        assert!(EmbeddedCredentials::from_url_str("data:text/plain,hi").is_none());
        let user_only = EmbeddedCredentials::from_url_str("http://alice@a.example/").unwrap();
        assert_eq!(user_only.username, "alice");
        assert_eq!(user_only.password, None);

        // Exempt destinations: Document, Iframe, Empty (fetch rejects in Request ctor; XHR allows).
        for exempt in [
            RequestDestination::Document,
            RequestDestination::Iframe,
            RequestDestination::Empty,
        ] {
            assert!(!blocks_embedded_credentials(
                exempt,
                "https://user:pass@b.example/x",
                None
            ));
        }

        // Subresources without credentials are never blocked.
        assert!(!blocks_embedded_credentials(
            RequestDestination::Image,
            "https://b.example/pic.png",
            None
        ));

        // Subresources with credentials are blocked unless matching top-level origin + user + pass.
        for dest in [
            RequestDestination::Image,
            RequestDestination::Audio,
            RequestDestination::Script,
            RequestDestination::Style,
            RequestDestination::Font,
            RequestDestination::Worker,
            RequestDestination::SharedWorker,
        ] {
            assert!(
                blocks_embedded_credentials(dest, "https://user:pass@a.example/res", None),
                "{dest:?} without top creds"
            );
            assert!(
                !blocks_embedded_credentials(dest, "https://user:pass@a.example/res", Some(&top)),
                "{dest:?} matching top creds"
            );
            assert!(
                blocks_embedded_credentials(dest, "https://user:pass@b.example/res", Some(&top)),
                "{dest:?} cross-origin"
            );
            assert!(
                blocks_embedded_credentials(dest, "https://other:pass@a.example/res", Some(&top)),
                "{dest:?} different username"
            );
            assert!(
                blocks_embedded_credentials(dest, "https://user:wrong@a.example/res", Some(&top)),
                "{dest:?} different password"
            );
        }

        // End-to-end IO thread host: returns BlockedByClient without BadMessage or credential leak.
        let (mut host, forwarded, renderer_rx) = io_thread_host();
        let mut req = ResourceRequest::try_new(
            "https://secretuser:secretpass@b.example/pic.png",
            RequestDestination::Image,
        )
        .unwrap();
        req.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::FetchResource {
            request_id: 99,
            worker: None,
            loader: 1,
            request: req,
        }));
        assert!(forwarded.try_recv().is_err(), "must not trigger BadMessage");
        let msgs = renderer_rx.drain_browser_messages_for_testing();
        assert_eq!(msgs.len(), 1);
        match &msgs[0].1 {
            RendererMsg::ResourceResponse {
                request_id: 99,
                result: Err(err),
                ..
            } => {
                assert_eq!(err.code, NetErrorCode::BlockedByClient);
                assert!(!err.detail.contains("secretuser"));
                assert!(!err.detail.contains("secretpass"));
            }
            other => panic!("expected BlockedByClient ResourceResponse, got {other:?}"),
        }
    }

    #[test]
    fn queue_report_validates_loader_worker_and_worker_isolation() {
        let (mut host, forwarded, _renderer_rx) = io_thread_host();
        let source_id = host.network.allocate_reporting_source();
        {
            let mut loaders = host.loaders.lock().unwrap_or_else(PoisonError::into_inner);
            loaders
                .params
                .get_mut(&1)
                .expect("loader 1")
                .reporting_source = Some(source_id);
        }

        let make_report = || {
            protocol::Unverified::new(protocol::reporting::WireQueuedReport {
                endpoint: protocol::BoundedString::try_new("default").expect("bounded"),
                report_type: protocol::BoundedString::try_new("csp-violation").expect("bounded"),
                url: protocol::BoundedString::try_new("https://a.example/page").expect("bounded"),
                body_json: protocol::BoundedString::try_new(r#"{"blockedURL":"inline"}"#)
                    .expect("bounded"),
            })
        };
        let refused = |host: &mut IoThreadHost, msg: RendererHostMsg| {
            host.on_message(routed(msg));
            forwarded.try_recv().ok().and_then(Result::err)
        };

        // Valid loader forwards without BadMessage.
        assert_eq!(
            refused(
                &mut host,
                RendererHostMsg::QueueReport {
                    worker: None,
                    loader: 1,
                    report: make_report(),
                },
            ),
            None,
            "valid loader QueueReport must not trigger BadMessage"
        );

        // Unknown loader triggers BadMessageReason::UnknownLoader.
        assert_eq!(
            refused(
                &mut host,
                RendererHostMsg::QueueReport {
                    worker: None,
                    loader: 99,
                    report: make_report(),
                },
            ),
            Some(BadMessageReason::UnknownLoader)
        );

        // Same-origin dedicated worker does not inherit its creator's
        // reporting_source and cannot spoof another loader.
        let w1 = dedicated(5);
        let mut script =
            ResourceRequest::try_new("https://a.example/worker.js", RequestDestination::Worker)
                .unwrap();
        script.initiator = Some("https://a.example".to_owned());
        host.on_message(routed(RendererHostMsg::DedicatedWorkerCreated {
            request_id: 71,
            worker: w1,
            parent_worker: None,
            loader: 1,
            request: script,
        }));
        let worker_entry = host
            .workers
            .get(&WorkerToken::Dedicated(w1))
            .expect("worker registered");
        assert_eq!(
            worker_entry.params.reporting_source, None,
            "dedicated worker must not inherit creator document's reporting_source"
        );

        // Wrong loader for worker triggers WorkerLoaderMismatch.
        assert_eq!(
            refused(
                &mut host,
                RendererHostMsg::QueueReport {
                    worker: Some(WorkerToken::Dedicated(w1)),
                    loader: 2,
                    report: make_report(),
                },
            ),
            Some(BadMessageReason::WorkerLoaderMismatch)
        );

        // Valid worker + matching loader without its own reporting source is a clean no-op.
        assert_eq!(
            refused(
                &mut host,
                RendererHostMsg::QueueReport {
                    worker: Some(WorkerToken::Dedicated(w1)),
                    loader: 1,
                    report: make_report(),
                },
            ),
            None,
            "worker without Reporting-Endpoints must be a clean no-op"
        );
    }
}

#[cfg(test)]
type CreateLocalRootObserver = Box<dyn FnMut(&LocalRootInit)>;

#[cfg(test)]
thread_local! {
    static ON_CREATE_LOCAL_ROOT_FOR_TESTING: std::cell::RefCell<Option<CreateLocalRootObserver>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn notify_create_local_root_for_testing(init: &LocalRootInit) {
    ON_CREATE_LOCAL_ROOT_FOR_TESTING.with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut()
            && let Some(cb) = guard.as_mut()
        {
            cb(init);
        }
    });
}

/// Thread-local observer fired immediately before [`RenderProcessHost::create_local_root`]
/// sends `RendererMsg::CreateLocalRoot`, allowing unit tests to verify causal
/// ordering against prior `VizMsg` sends and inspect replicated init fields.
#[cfg(test)]
pub(crate) struct CreateLocalRootObserverGuard;

#[cfg(test)]
impl CreateLocalRootObserverGuard {
    pub(crate) fn install(cb: impl FnMut(&LocalRootInit) + 'static) -> Self {
        ON_CREATE_LOCAL_ROOT_FOR_TESTING.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(cb));
        });
        Self
    }
}

#[cfg(test)]
impl Drop for CreateLocalRootObserverGuard {
    fn drop(&mut self) {
        ON_CREATE_LOCAL_ROOT_FOR_TESTING.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}
