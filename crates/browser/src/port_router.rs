//! The router of the message pipes that cross renderer processes: what
//! Mojo's ports are to Chromium's `MessagePort`s, with the browser at the
//! center instead of a mesh. A renderer talks to no other renderer: an end
//! of a pipe that leaves its process becomes a `PortId` in the browser's
//! table, the messages posted through the end that stays come here, and
//! the router hands each to the renderer the other end is with, or keeps
//! it while that end is on its way. An end that moves again changes a row
//! of the table (Mojo leaves a proxy behind and tears it down after).
//!
//! It is pure: each call says what to send and whom to end, and whoever
//! owns it (the IO side of each renderer's host, and the UI thread as it
//! forwards a window's message that ships ports) does that. No renderer is
//! trusted: one acts only on the ends the table has with it.
//!
//! What this file does is modeled by `crates/protocol/tla/Ports.tla`, with
//! the renderer's side, which names them with their SHA-256: a change here
//! is a change to the model.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use protocol::PortId;
use protocol::control_channel::SendError;
use protocol::renderer::{RendererMsg, TransferableMessage, port_queue_takes};
use protocol::request::RequestIds;
use protocol::retirement::RetiredSet;

use crate::RendererId;

/// What one port's messages may hold of the browser's memory while they
/// wait for it to arrive somewhere.
pub(crate) use protocol::renderer::PORT_QUEUE_LIMIT;
/// What one renderer's messages may hold of it, over every port they wait
/// for: many ports don't get past the first limit.
pub(crate) const SENDER_QUEUE_LIMIT: usize = 256 << 20;
/// Maximum number of queued re-releases (`ReleasePort`) allowed while an
/// earlier release is still waiting for `PortReleaseDone`.
pub(crate) const MAX_PENDING_RELEASES: usize = 64;

/// What a call asks of its caller.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// A message for the end with the renderer (`RendererMsg::PortMessage`):
    /// the ports it ships are with that renderer once it is sent
    /// ([`PortRouter::carry_out`]).
    Message(
        RendererId,
        PortId,
        TransferableMessage,
        Option<crate::storage_partition::ResolvedBlobs>,
    ),
    /// The end with the renderer has no other end any more (`PortClosed`).
    /// When `.2 > 0`, the browser retired `.1` in `.0`'s `RetiredSet` at that
    /// epoch until acknowledged via `RendererHostMsg::AckPortEpoch`.
    Closed(RendererId, PortId, u64),
    /// The renderer gets no more of the end it gives back (`PortReleased`,
    /// with the request's number, which its answer's failure names).
    Released(RendererId, PortId, u64),
    /// What the renderer posts through its end goes in the lane to the
    /// renderer the other end is with, or in none (`PortLane`, with the
    /// request's number, which its answer names).
    Lane(RendererId, PortId, Option<RendererId>, u64),
    /// The renderer asked what it may not: it is ended.
    Bad(RendererId),
    /// The renderer's messages filled a pipe nobody reads, which is
    /// closed: the browser's log says so.
    OverLimit(RendererId),
}

/// A message that waits, and whose memory it counts as.
struct Queued {
    message: TransferableMessage,
    blobs: Option<crate::storage_partition::ResolvedBlobs>,
    sender: RendererId,
}

/// What a message holds of the browser's memory while it waits: what it
/// had in it, the blobs taken out of it, and itself.
fn queued_byte_size(
    message: &TransferableMessage,
    blobs: Option<&crate::storage_partition::ResolvedBlobs>,
) -> usize {
    let (blob_bytes, blob_count) =
        blobs.map_or((0, 0), |blobs| (blobs.held_bytes(), blobs.as_slice().len()));
    message.queued_len(message.held_len().saturating_add(blob_bytes), blob_count)
}

/// One end of a pipe. It is with a renderer (`home`), or on its way to one
/// in a message (`carrier`: who ships it). One a renderer is giving back
/// (`held`) gets nothing till that renderer has returned what reached it,
/// wherever it has got to by then.
struct Port {
    peer: PortId,
    home: Option<RendererId>,
    carrier: Option<RendererId>,
    held: Option<RendererId>,
    /// The number of the `PortReleased` its holder was sent, while it
    /// waits for what the holder gives back: its failure names it.
    release_request: Option<u64>,
    /// Subsequent renderers that received and immediately re-released this end
    /// before `held` completed `PortReleaseDone`, served in strict FIFO order.
    pending_releases: VecDeque<RendererId>,
    /// The end it is entangled with is closed: told as it arrives.
    peer_gone: bool,
    queue: VecDeque<Queued>,
    /// What its holder gave back so far (`PortReleaseMessage`), in order:
    /// before `queue` once it has given back all (`PortReleaseDone`).
    /// Counted in `queued`.
    returned: VecDeque<Queued>,
    queued: usize,
    /// The renderer its holder was told to write for: what the holder
    /// posts through it is in memory that renderer reads.
    told: Option<RendererId>,
    /// Its holder gives it back, and the renderer with the other end was
    /// told to write for the holder no more (the request's number): till
    /// that one answers, what it posts is in memory the holder reads, and
    /// is the holder's.
    leaving: Option<(RendererId, u64)>,
}

impl Port {
    fn new(peer: PortId) -> Self {
        Self {
            peer,
            home: None,
            carrier: None,
            held: None,
            release_request: None,
            pending_releases: VecDeque::new(),
            peer_gone: false,
            queue: VecDeque::new(),
            returned: VecDeque::new(),
            queued: 0,
            told: None,
            leaving: None,
        }
    }

    /// Whether `renderer` has anything of it.
    fn concerns(&self, renderer: RendererId) -> bool {
        self.home == Some(renderer)
            || self.carrier == Some(renderer)
            || self.held == Some(renderer)
            || self.pending_releases.contains(&renderer)
    }
}

pub(crate) struct PortRouter {
    ports: HashMap<PortId, Port>,
    /// What each renderer's waiting messages hold.
    queued_by: HashMap<RendererId, usize>,
    /// `PORT_QUEUE_LIMIT` and `SENDER_QUEUE_LIMIT` (less in a test).
    port_limit: usize,
    sender_limit: usize,
    /// The numbers of the browser's requests of each renderer (its host's
    /// count, shared with the browser's other threads that ask it): each
    /// `PortLane` and `PortReleased` has one. An answer names the request
    /// it is to, so one to an earlier telling (which waited for none)
    /// isn't taken for the one waited for. A renderer it wasn't given one
    /// of (a test's) is counted from 1 here.
    request_ids: HashMap<RendererId, Arc<RequestIds>>,
    /// Per-renderer retired `PortId`s retained until the renderer sends
    /// `RendererHostMsg::AckPortEpoch` past their retirement epoch.
    retired: HashMap<RendererId, RetiredSet<PortId>>,
    /// Renderers whose `RetiredSet<PortId>` hit `MAX_RETIRED_ENTRIES` without
    /// acknowledging earlier `PortClosed` epochs; their next port operation or
    /// ack terminates only that offending renderer (never an innocent peer).
    retired_overflowed: HashSet<RendererId>,
}

/// Outcome of claiming ports from a UI-thread carrier message (`RouteMessageEvent`
/// or `ConnectSharedWorker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimResult {
    /// Every port belonged to `renderer` (or was retired in transit) and has
    /// been atomically claimed for handoff.
    Claimed,
    /// `renderer` already exited on the IO thread (`renderer_gone`), so this
    /// stale UI-thread carrier message is silently ignored.
    RendererGone,
    /// `renderer` is live and named an unknown, duplicate, or unowned `PortId`
    /// (or overflowed its retired-port table).
    Bad,
}

impl Default for PortRouter {
    fn default() -> Self {
        Self::with_limits(PORT_QUEUE_LIMIT, SENDER_QUEUE_LIMIT)
    }
}

impl PortRouter {
    fn with_limits(port_limit: usize, sender_limit: usize) -> Self {
        Self {
            ports: HashMap::new(),
            queued_by: HashMap::new(),
            port_limit,
            sender_limit,
            request_ids: HashMap::new(),
            retired: HashMap::new(),
            retired_overflowed: HashSet::new(),
        }
    }

    fn is_retired(&self, renderer: RendererId, port: PortId) -> bool {
        self.retired
            .get(&renderer)
            .is_some_and(|set| set.contains(&port))
    }

    fn is_overflowed(&self, renderer: RendererId) -> bool {
        self.retired_overflowed.contains(&renderer)
    }

    /// Retires `port` for `renderer` and returns its monotonic retirement
    /// epoch. Returns `None` if `renderer`'s retired set overflowed (marking
    /// `renderer` for termination on its next port call without killing peers).
    fn retire_for(&mut self, renderer: RendererId, port: PortId) -> Option<u64> {
        if self.retired_overflowed.contains(&renderer) {
            return None;
        }
        match self.retired.entry(renderer).or_default().try_retire(port) {
            Ok(epoch) => Some(epoch),
            Err(_) => {
                self.retired_overflowed.insert(renderer);
                self.retired.remove(&renderer);
                None
            }
        }
    }

    /// Reclaims retired `PortId`s for `renderer` up to `epoch`
    /// (`RendererHostMsg::AckPortEpoch`). Rejects forged future epochs and
    /// renderers whose retired table previously overflowed.
    pub(crate) fn ack(&mut self, renderer: RendererId, epoch: u64) -> Vec<Action> {
        if self.is_overflowed(renderer) {
            return vec![Action::Bad(renderer)];
        }
        if epoch == 0 {
            return Vec::new();
        }
        let Some(set) = self.retired.get_mut(&renderer) else {
            return vec![Action::Bad(renderer)];
        };
        if set.ack(epoch).is_err() {
            return vec![Action::Bad(renderer)];
        }
        Vec::new()
    }

    /// `ExportPort`: `renderer` made a pipe's ends the router's, `peer`
    /// staying with it and `port` leaving in its next message.
    pub(crate) fn export(
        &mut self,
        renderer: RendererId,
        port: PortId,
        peer: PortId,
    ) -> Vec<Action> {
        if self.is_overflowed(renderer)
            || port == peer
            || self.ports.contains_key(&port)
            || self.ports.contains_key(&peer)
            || self.is_retired(renderer, port)
            || self.is_retired(renderer, peer)
        {
            return vec![Action::Bad(renderer)];
        }
        let mut staying = Port::new(port);
        staying.home = Some(renderer);
        let mut leaving = Port::new(peer);
        leaving.carrier = Some(renderer);
        self.ports.insert(peer, staying);
        self.ports.insert(port, leaving);
        Vec::new()
    }

    /// Whether `renderer` may ship every one of `ports` in a message: each
    /// is on its way and its to ship (an end with a renderer has no
    /// carrier) or recently retired for `renderer`, and none twice.
    pub(crate) fn ships(&self, renderer: RendererId, ports: &[PortId]) -> bool {
        if self.is_overflowed(renderer) {
            return false;
        }
        ports.iter().enumerate().all(|(at, id)| {
            let valid = match self.ports.get(id) {
                Some(port) => port.carrier == Some(renderer),
                None => self.is_retired(renderer, *id),
            };
            valid && !ports.iter().take(at).any(|before| before == id)
        })
    }

    /// Atomically checks [`Self::ships`] for `renderer` and clears `carrier` on
    /// every live port in `ports` so the browser holds them while an
    /// asynchronous handoff (such as fetching a shared worker's main script or
    /// forwarding `RouteMessageEvent`) runs.
    ///
    /// Once claimed, `renderer` can neither ship nor close those ends and
    /// `renderer_gone(renderer)` will not remove them directly; the caller must
    /// eventually call [`Self::arrived_at`] or [`Self::dropped`].
    pub(crate) fn claim(&mut self, renderer: RendererId, ports: &[PortId]) -> bool {
        if !self.ships(renderer, ports) {
            return false;
        }
        for &id in ports {
            if let Some(port) = self.ports.get_mut(&id) {
                port.carrier = None;
            }
        }
        true
    }

    /// `PostPortMessage`: `renderer` posted `message` through `from`.
    #[cfg(test)]
    pub(crate) fn post(
        &mut self,
        renderer: RendererId,
        from: PortId,
        message: TransferableMessage,
    ) -> Vec<Action> {
        self.post_with_blobs(renderer, from, message, None)
    }

    /// `PostPortMessage` carrying pre-resolved browser-owned `blobs`.
    pub(crate) fn post_with_blobs(
        &mut self,
        renderer: RendererId,
        from: PortId,
        message: TransferableMessage,
        blobs: Option<crate::storage_partition::ResolvedBlobs>,
    ) -> Vec<Action> {
        if self.is_overflowed(renderer) || !message.check() {
            return vec![Action::Bad(renderer)];
        }
        let mut actions = Vec::new();
        let Some(port) = self.ports.get(&from) else {
            // Closed since (peer went or over limit) while in flight: absorb
            // only if `from` is still in `renderer`'s `RetiredSet`, rejecting
            // forged or already-reclaimed port IDs.
            if !self.is_retired(renderer, from) || !self.claim(renderer, &message.ports) {
                return vec![Action::Bad(renderer)];
            }
            self.close_all(&message.ports, None, &mut actions);
            if self.is_overflowed(renderer) {
                actions.push(Action::Bad(renderer));
            }
            return actions;
        };
        // One it is giving back isn't with it any more.
        if port.home != Some(renderer) {
            return vec![Action::Bad(renderer)];
        }
        let to = port.peer;
        if !self.claim(renderer, &message.ports) {
            return vec![Action::Bad(renderer)];
        }
        self.deliver(to, message, blobs, renderer, &mut actions);
        if self.is_overflowed(renderer) {
            actions.push(Action::Bad(renderer));
        }
        actions
    }

    /// `message` for the end `to`: sent to the renderer it is with (its
    /// ports arrive as it is sent), kept while it is with none, dropped if
    /// it is closed.
    fn deliver(
        &mut self,
        to: PortId,
        message: TransferableMessage,
        blobs: Option<crate::storage_partition::ResolvedBlobs>,
        sender: RendererId,
        actions: &mut Vec<Action>,
    ) {
        let Some(port) = self.ports.get_mut(&to) else {
            self.close_all(&message.ports, None, actions);
            return;
        };
        // One being given back is its holder's till the renderer that
        // posts to it has answered: that one may have written this where
        // the holder reads.
        let with = match port.leaving {
            Some(_) => port.held,
            None => port.home.filter(|_| port.held.is_none()),
        };
        if let Some(home) = with {
            actions.push(Action::Message(home, to, message, blobs));
            return;
        }
        let size = queued_byte_size(&message, blobs.as_ref());
        let by_sender = self.queued_by.get(&sender).copied().unwrap_or(0);
        if !port_queue_takes(port.queued, size, self.port_limit)
            || by_sender.saturating_add(size) > self.sender_limit
        {
            // A pipe filling with what nobody takes: gracefully close both
            // ends and retire them so in-flight sends and carrier messages
            // from the sender are absorbed until `AckPortEpoch`.
            let peer = port.peer;
            actions.push(Action::OverLimit(sender));
            self.close_all(&message.ports, None, actions);
            self.close_end(to, None, actions);
            self.close_end(peer, None, actions);
            return;
        }
        port.queued = port.queued.saturating_add(size);
        port.queue.push_back(Queued {
            message,
            blobs,
            sender,
        });
        self.queued_by
            .insert(sender, by_sender.saturating_add(size));
    }

    /// Does `actions` by `act`, in order. The ports a message ships are with
    /// the renderer it goes to once it is sent (`act` says whether it was),
    /// and what waited for them follows it, before the rest; a message not
    /// sent (the channel refused it, or that renderer has gone) went
    /// nowhere, and its ports are closed as if their owner had gone (ipcz's
    /// `Parcel`, destroyed, closes the objects it still carries; Firefox's
    /// `UniqueMessagePortId`, destroyed untaken, force-closes its port).
    /// What else `act` says is nothing.
    pub(crate) fn carry_out(&mut self, actions: Vec<Action>, mut act: impl FnMut(Action) -> bool) {
        let mut todo = VecDeque::from(actions);
        // Debug builds check that nothing goes for an end to a renderer
        // after it was told the end is closed.
        let mut told_closed = HashSet::new();
        while let Some(action) = todo.pop_front() {
            let Action::Message(to, port, message, _) = &action else {
                if cfg!(debug_assertions)
                    && let Action::Closed(to, port, _) = &action
                {
                    told_closed.insert((*to, *port));
                }
                act(action);
                continue;
            };
            debug_assert!(
                !told_closed.contains(&(*to, *port)),
                "a message for an end its renderer was told is closed"
            );
            let (to, shipped) = (*to, message.ports.clone());
            let next = if act(action) {
                self.arrived_at(to, &shipped)
            } else {
                self.dropped(&shipped)
            };
            for action in next.into_iter().rev() {
                todo.push_front(action);
            }
        }
    }

    /// The message that shipped `ports` reached `renderer`: each is with
    /// it now, and gets what waited for it.
    pub(crate) fn arrived_at(&mut self, renderer: RendererId, ports: &[PortId]) -> Vec<Action> {
        let mut actions = Vec::new();
        self.arrived(renderer, ports, &mut actions);
        actions
    }

    fn arrived(&mut self, renderer: RendererId, ports: &[PortId], actions: &mut Vec<Action>) {
        for &id in ports {
            let Some(port) = self.ports.get_mut(&id) else {
                // Closed on its way: the renderer made an end for it as the
                // message came, so retire it for `renderer` and tell it closed
                // so any immediate post/close racing with `PortClosed` absorbs.
                let epoch = self.retire_for(renderer, id).unwrap_or(0);
                actions.push(Action::Closed(renderer, id, epoch));
                continue;
            };
            port.home = Some(renderer);
            port.carrier = None;
            let peer = port.peer;
            if port.held.is_none() {
                self.flush(id, actions);
            }
            self.tell(id, actions);
            self.tell(peer, actions);
        }
    }

    /// The number of the browser's next request of `renderer`.
    fn next_request_id(&mut self, renderer: RendererId) -> u64 {
        self.request_ids.entry(renderer).or_default().next()
    }

    /// `renderer` gets no more of `port`, which it gives back: the
    /// request's number, kept with the end it holds for its failure.
    fn released(&mut self, renderer: RendererId, port: PortId) -> Action {
        let request = self.next_request_id(renderer);
        if let Some(found) = self.ports.get_mut(&port)
            && found.held == Some(renderer)
        {
            found.release_request = Some(request);
        }
        Action::Released(renderer, port, request)
    }

    /// Tells the renderer the end `id` is with to write for the renderer
    /// the other end is with, once both are with one (and not the same,
    /// and neither is being given back).
    fn tell(&mut self, id: PortId, actions: &mut Vec<Action>) {
        let settled = |port: &Port| port.home.filter(|_| port.held.is_none());
        let Some(port) = self.ports.get(&id) else {
            return;
        };
        let (Some(writer), None) = (settled(port), port.told) else {
            return;
        };
        let reader = self.ports.get(&port.peer).and_then(settled);
        let Some(reader) = reader.filter(|reader| *reader != writer) else {
            return;
        };
        let request = self.next_request_id(writer);
        if let Some(port) = self.ports.get_mut(&id) {
            port.told = Some(reader);
        }
        actions.push(Action::Lane(writer, id, Some(reader), request));
    }

    /// `PortLaneLeft`: `renderer` writes no more for the renderer it was
    /// told to by the request `request`. The end that waited for it is
    /// given back now. An answer nothing waits for (to a telling that
    /// asked for none, or of an end closed since) is nothing.
    pub(crate) fn lane_left(&mut self, renderer: RendererId, request: u64) -> Vec<Action> {
        let waited = self
            .ports
            .iter_mut()
            .find(|(_, port)| port.leaving == Some((renderer, request)));
        let Some((&id, port)) = waited else {
            return Vec::new();
        };
        port.leaving = None;
        match port.held {
            Some(held) => vec![self.released(held, id)],
            None => Vec::new(),
        }
    }

    /// `renderer`'s answer to the router's request `request` won't come
    /// (it let the request go, or the channel refused what it gave back):
    /// the pipe whose end waited for it is closed, and what waited in it
    /// dropped, as when that renderer goes. The end a holder gives back
    /// (`PortReleased`) is closed; for a lane the renderer was to stop
    /// writing in (`PortLane`), its own end is, as it may write there
    /// still, and the end waiting is given back. A failure nothing waits
    /// for (of an end closed since) is nothing.
    pub(crate) fn request_failed(&mut self, renderer: RendererId, request: u64) -> Vec<Action> {
        let failed = self.ports.iter().find_map(|(&id, port)| {
            if port.held == Some(renderer) && port.release_request == Some(request) {
                Some(id)
            } else if port.leaving == Some((renderer, request)) {
                Some(port.peer)
            } else {
                None
            }
        });
        let mut actions = Vec::new();
        if let Some(id) = failed {
            self.close_end(id, Some(renderer), &mut actions);
        }
        actions
    }

    /// What waits for the end `id`, now with a renderer that takes it:
    /// sent, in order (each one's ports arriving as it is); then that the
    /// other end is closed, if it is.
    fn flush(&mut self, id: PortId, actions: &mut Vec<Action>) {
        let Some(port) = self.ports.get_mut(&id) else {
            return;
        };
        let Some(home) = port.home else {
            return;
        };
        let queue = std::mem::take(&mut port.queue);
        port.queued = 0;
        let peer_gone = port.peer_gone;
        for Queued {
            message,
            blobs,
            sender,
        } in queue
        {
            self.unqueue(sender, queued_byte_size(&message, blobs.as_ref()));
            actions.push(Action::Message(home, id, message, blobs));
        }
        if peer_gone {
            self.ports.remove(&id);
            let epoch = self.retire_for(home, id).unwrap_or(0);
            actions.push(Action::Closed(home, id, epoch));
        }
    }

    fn unqueue(&mut self, sender: RendererId, size: usize) {
        if let Some(queued) = self.queued_by.get_mut(&sender) {
            *queued = queued.saturating_sub(size);
            if *queued == 0 {
                self.queued_by.remove(&sender);
            }
        }
    }

    /// The message that shipped `ports` went nowhere (its target gone, or
    /// not of the origin it was for): they are closed.
    pub(crate) fn dropped(&mut self, ports: &[PortId]) -> Vec<Action> {
        let mut actions = Vec::new();
        for &id in ports {
            if let Some(port) = self.ports.get_mut(&id) {
                // Carrier already handed the port over before delivery failed.
                port.carrier = None;
            }
        }
        self.close_all(ports, None, &mut actions);
        actions
    }

    /// `ReleasePort`: `renderer` ships the end `port`, which is with it,
    /// in its next message.
    pub(crate) fn release(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
        if self.is_overflowed(renderer) {
            return vec![Action::Bad(renderer)];
        }
        let Some(found) = self.ports.get_mut(&port) else {
            // Closed since while in flight: still answer `PortReleased` so the
            // renderer drains its `releasing` entry cleanly; forged or already
            // reclaimed port IDs are rejected.
            if self.is_retired(renderer, port) {
                return vec![self.released(renderer, port)];
            }
            return vec![Action::Bad(renderer)];
        };
        if found.home != Some(renderer) {
            return vec![Action::Bad(renderer)];
        }
        if found.held.is_some() {
            if found.pending_releases.len() >= MAX_PENDING_RELEASES {
                let peer = found.peer;
                let mut actions = vec![Action::OverLimit(renderer)];
                self.close_end(port, None, &mut actions);
                self.close_end(peer, None, &mut actions);
                if self.is_overflowed(renderer) {
                    actions.push(Action::Bad(renderer));
                }
                return actions;
            }
            found.home = None;
            found.carrier = Some(renderer);
            found.told = None;
            found.pending_releases.push_back(renderer);
            return Vec::new();
        }
        found.home = None;
        found.carrier = Some(renderer);
        found.held = Some(renderer);
        // What it wrote for the other end's renderer it writes no more:
        // it posts nothing through an end it gave back.
        found.told = None;
        // The renderer the other end is with writes for this one: it is
        // told to stop, and the end is given back when it has.
        let peer = found.peer;
        let writer = self.ports.get_mut(&peer).and_then(|other| {
            let writer = other.home.filter(|_| other.told == Some(renderer))?;
            other.told = None;
            Some(writer)
        });
        let Some(writer) = writer else {
            return vec![self.released(renderer, port)];
        };
        let request = self.next_request_id(writer);
        if let Some(found) = self.ports.get_mut(&port) {
            found.leaving = Some((writer, request));
        }
        vec![Action::Lane(writer, peer, None, request)]
    }

    /// What reached `renderer` for `port` and no script took, given back
    /// (`PortReleaseMessage` for each, then `PortReleaseDone`): a test's,
    /// what the router does for each, in order.
    #[cfg(test)]
    pub(crate) fn release_done(
        &mut self,
        renderer: RendererId,
        port: PortId,
        pending: Vec<TransferableMessage>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        for message in pending {
            let given = self.give_back(renderer, port, message, None);
            if given.contains(&Action::Bad(renderer)) {
                return given;
            }
            actions.extend(given);
        }
        actions.extend(self.given_back(renderer, port));
        actions
    }

    /// `PortReleaseMessage`: one of the messages that reached `renderer`
    /// for `port` and no script took, after those it gave back before. They
    /// wait apart till it has given back all (`PortReleaseDone`), and then
    /// before whatever came since.
    pub(crate) fn give_back(
        &mut self,
        renderer: RendererId,
        port: PortId,
        message: TransferableMessage,
        blobs: Option<crate::storage_partition::ResolvedBlobs>,
    ) -> Vec<Action> {
        if self.is_overflowed(renderer) || !message.check() {
            return vec![Action::Bad(renderer)];
        }
        let mut actions = Vec::new();
        // The ports it ships were this renderer's: either arrived at
        // `renderer` while `port` was releasing (`home == Some(renderer)`,
        // even if an earlier holder `Q` still holds them), already exported
        // or released by `PortBridge::export` while draining `port`'s local
        // queue (`carrier == Some(renderer)`), or closed/retired in flight.
        // Once given back they are its no more: one that ships them again
        // is refused, as a message that ships one twice is.
        let shipped = &message.ports;
        let owned = shipped.iter().enumerate().all(|(at, id)| {
            if *id == port || shipped.iter().take(at).any(|before| before == id) {
                return false;
            }
            match self.ports.get(id) {
                Some(nested) => nested.home == Some(renderer) || nested.carrier == Some(renderer),
                None => self.is_retired(renderer, *id),
            }
        });
        if !self.ports.contains_key(&port) {
            if !self.is_retired(renderer, port) || !owned {
                return vec![Action::Bad(renderer)];
            }
            for id in shipped {
                if let Some(nested) = self.ports.get_mut(id) {
                    nested.carrier = None;
                }
            }
            self.close_all(shipped, None, &mut actions);
            if self.is_overflowed(renderer) {
                actions.push(Action::Bad(renderer));
            }
            return actions;
        }
        // Not before it was told it gets no more (`PortReleased`).
        let Some(found) = self.ports.get(&port) else {
            return vec![Action::Bad(renderer)];
        };
        if found.held != Some(renderer) || found.leaving.is_some() || !owned {
            return vec![Action::Bad(renderer)];
        }
        // As a message posted to it: a renderer giving back more than a
        // pipe in transit holds has it closed (or, one at a time, it would
        // hold the browser's memory without end).
        let size = queued_byte_size(&message, blobs.as_ref());
        let by_sender = self.queued_by.get(&renderer).copied().unwrap_or(0);
        if !port_queue_takes(found.queued, size, self.port_limit)
            || by_sender.saturating_add(size) > self.sender_limit
        {
            let peer = found.peer;
            actions.push(Action::OverLimit(renderer));
            self.close_all(shipped, None, &mut actions);
            self.close_end(port, None, &mut actions);
            self.close_end(peer, None, &mut actions);
            return actions;
        }
        for &id in shipped {
            let peer_to_revoke = self.ports.get_mut(&id).and_then(|nested| {
                let had_home = nested.home == Some(renderer);
                nested.home = None;
                nested.carrier = None;
                nested.told = None;
                had_home.then_some(nested.peer)
            });
            // If `nested` arrived directly at `renderer` without a separate
            // `ReleasePort`, revoke any shared-memory lane pointing at
            // `renderer` so the peer writes in no lane until `nested` lands.
            if let Some(nested_peer) = peer_to_revoke
                && let Some(writer) = self.ports.get_mut(&nested_peer).and_then(|other| {
                    let writer = other.home.filter(|_| other.told == Some(renderer))?;
                    other.told = None;
                    Some(writer)
                })
            {
                let request = self.next_request_id(writer);
                actions.push(Action::Lane(writer, nested_peer, None, request));
            }
        }
        if let Some(found) = self.ports.get_mut(&port) {
            found.queued = found.queued.saturating_add(size);
            found.returned.push_back(Queued {
                message,
                blobs,
                sender: renderer,
            });
        }
        self.queued_by
            .insert(renderer, by_sender.saturating_add(size));
        actions
    }

    /// `PortReleaseDone`: `renderer` has given back all of `port`'s
    /// messages that reached it, which go before whatever came since.
    pub(crate) fn given_back(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
        if self.is_overflowed(renderer) {
            return vec![Action::Bad(renderer)];
        }
        if !self.ports.contains_key(&port) {
            if !self.is_retired(renderer, port) {
                return vec![Action::Bad(renderer)];
            }
            return Vec::new();
        }
        // Not before it was told it gets no more (`PortReleased`).
        let Some(found) = self.ports.get_mut(&port) else {
            return vec![Action::Bad(renderer)];
        };
        if found.held != Some(renderer) || found.leaving.is_some() {
            return vec![Action::Bad(renderer)];
        }
        found.held = None;
        found.release_request = None;
        let peer = found.peer;
        let mut queue = std::mem::take(&mut found.returned);
        queue.append(&mut found.queue);
        found.queue = queue;
        let mut actions = Vec::new();
        if let Some(next) = self
            .ports
            .get_mut(&port)
            .and_then(|found| found.pending_releases.pop_front())
        {
            if let Some(found) = self.ports.get_mut(&port) {
                found.held = Some(next);
            }
            actions.push(self.released(next, port));
            return actions;
        }
        self.flush(port, &mut actions);
        self.tell(port, &mut actions);
        self.tell(peer, &mut actions);
        actions
    }

    /// `ClosePort`: `renderer` closed the end `port`.
    pub(crate) fn close(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
        if self.is_overflowed(renderer) {
            return vec![Action::Bad(renderer)];
        }
        let Some(found) = self.ports.get(&port) else {
            if self.is_retired(renderer, port) {
                return Vec::new();
            }
            return vec![Action::Bad(renderer)];
        };
        if !found.concerns(renderer) {
            return vec![Action::Bad(renderer)];
        }
        let mut actions = Vec::new();
        self.close_end(port, Some(renderer), &mut actions);
        actions
    }

    /// `renderer` is gone: every end it had, or was shipping, is closed.
    pub(crate) fn renderer_gone(&mut self, renderer: RendererId) -> Vec<Action> {
        let ports: Vec<PortId> = self
            .ports
            .iter()
            .filter(|(_, port)| port.concerns(renderer))
            .map(|(&id, _)| id)
            .collect();
        let mut actions = Vec::new();
        self.close_all(&ports, Some(renderer), &mut actions);
        // Clear any retired state (including peer entries closed above when
        // `renderer` held both ends of a pipe) once all its ports are closed.
        self.retired.remove(&renderer);
        self.retired_overflowed.remove(&renderer);
        // Nothing is sent to one that is gone.
        actions.retain(|action| {
            !matches!(
                action,
                Action::Message(to, ..)
                    | Action::Closed(to, ..)
                    | Action::Released(to, ..)
                    | Action::Lane(to, ..)
                    if *to == renderer
            )
        });
        actions
    }

    fn close_all(
        &mut self,
        ports: &[PortId],
        initiator: Option<RendererId>,
        actions: &mut Vec<Action>,
    ) {
        for &id in ports {
            self.close_end(id, initiator, actions);
        }
    }

    /// The end `id` is closed: every renderer still holding or carrying `id`
    /// (other than `initiator`) has `id` retired and receives `PortClosed`,
    /// what waited for it is dropped (with what those messages shipped), and
    /// the other end hears, now or as it arrives.
    fn close_end(&mut self, id: PortId, initiator: Option<RendererId>, actions: &mut Vec<Action>) {
        let Some(port) = self.ports.remove(&id) else {
            return;
        };
        let mut affected: Vec<RendererId> = Vec::new();
        for r in port
            .home
            .into_iter()
            .chain(port.carrier)
            .chain(port.held)
            .chain(port.pending_releases)
        {
            if initiator != Some(r) && !affected.contains(&r) {
                affected.push(r);
            }
        }
        for r in affected {
            let epoch = self.retire_for(r, id).unwrap_or(0);
            actions.push(Action::Closed(r, id, epoch));
        }
        for Queued {
            message,
            blobs,
            sender,
        } in port.returned.into_iter().chain(port.queue)
        {
            self.unqueue(sender, queued_byte_size(&message, blobs.as_ref()));
            self.close_all(&message.ports, None, actions);
        }
        let Some(peer) = self.ports.get_mut(&port.peer) else {
            return;
        };
        peer.peer_gone = true;
        peer.told = None;
        // Nobody is left to answer: the end that waited is given back.
        let give_back = peer.leaving.take().and(peer.held);
        let settled_home = if peer.held.is_none() && peer.queue.is_empty() {
            peer.home
        } else {
            None
        };
        if let Some(held) = give_back {
            let released = self.released(held, port.peer);
            actions.push(released);
        }
        if let Some(home) = settled_home {
            self.ports.remove(&port.peer);
            let epoch = self.retire_for(home, port.peer).unwrap_or(0);
            actions.push(Action::Closed(home, port.peer, epoch));
        }
    }

    /// Whether an end is with `renderer`, or held by it: debug builds check
    /// none is left with one that has gone.
    fn keeps_any_for(&self, renderer: RendererId) -> bool {
        self.ports
            .values()
            .any(|port| port.home == Some(renderer) || port.held == Some(renderer))
    }

    /// How many ends the table has (a test's).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.ports.len()
    }
}

/// The router as the browser's threads share it: the IO side of each
/// renderer's host (a thread each for a renderer of this process, one loop
/// for those of their own), and the UI thread as it forwards a window's
/// message that ships ports. One lock, held for a call and the sends it
/// asks for, so what two threads route for one renderer goes out in the
/// order the router decided. Cloned by a count: each host has one.
#[derive(Clone, Default)]
pub struct PortRouting(std::sync::Arc<std::sync::Mutex<Routing>>);

#[derive(Default)]
struct Routing {
    router: PortRouter,
    /// Present for partition-owned routers so queued `BlobLease`s are exported
    /// under `LiveRendererGate` right as a `PortMessage` leaves for `to`.
    blob_export: Option<(
        blob_storage::BlobStorageContext,
        crate::storage_partition::LiveRendererGate,
    )>,
    /// The way to each renderer that is running.
    renderers: HashMap<RendererId, renderer::RendererSender>,
    /// Renderers whose IO thread already executed [`PortRouting::renderer_gone`]
    /// while earlier UI-thread carrier messages may still be queued ahead of
    /// `RendererGone`; cleared when the UI thread processes `RendererGone`.
    gone_renderers: HashSet<RendererId>,
    /// The lanes there are, by who writes and who reads, and the next
    /// one's number (never one used before).
    lanes: HashMap<(RendererId, RendererId), u32>,
    next_lane: u32,
}

impl PortRouting {
    pub(crate) fn new(
        blobs: blob_storage::BlobStorageContext,
        live_renderers: crate::storage_partition::LiveRendererGate,
    ) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Routing {
            blob_export: Some((blobs, live_renderers)),
            ..Routing::default()
        })))
    }

    /// Drops every queued port message (and any `BlobLease` it retains) outside
    /// the router mutex during partition teardown.
    pub(crate) fn clear(&self) {
        let mut routing = self.lock();
        let drained = std::mem::take(&mut routing.router);
        drop(routing);
        drop(drained);
    }
    /// `renderer` is running, reached by `to_renderer`; the browser's
    /// requests of it are numbered by `request_ids`.
    pub(crate) fn renderer_started(
        &self,
        renderer: RendererId,
        to_renderer: renderer::RendererSender,
        request_ids: Arc<RequestIds>,
    ) {
        let mut routing = self.lock();
        routing.renderers.insert(renderer, to_renderer);
        routing.gone_renderers.remove(&renderer);
        routing.router.request_ids.insert(renderer, request_ids);
    }

    /// `renderer` is gone: its ports are closed.
    pub(crate) fn renderer_gone(&self, renderer: RendererId) {
        let mut routing = self.lock();
        routing.renderers.remove(&renderer);
        routing.gone_renderers.insert(renderer);
        routing.router.request_ids.remove(&renderer);
        // What others wrote for it to read is nobody's now, and what it
        // wrote went with its channel.
        let Routing {
            lanes, renderers, ..
        } = &mut *routing;
        lanes.retain(|&(writer, reader), lane| {
            if reader == renderer
                && let Some(writer) = renderers.get(&writer)
            {
                writer.close_lane(*lane);
            }
            writer != renderer && reader != renderer
        });
        let actions = routing.router.renderer_gone(renderer);
        routing.act(actions);
    }

    /// Clears `renderer` from `gone_renderers` once the UI thread has
    /// processed `RendererGone` (strictly after any queued carrier messages).
    pub(crate) fn forget_gone_renderer(&self, renderer: RendererId) {
        self.lock().gone_renderers.remove(&renderer);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Routing> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Does what `call` asks of the router: its messages sent, in order.
    /// False if it found the renderer that asked at fault, which the
    /// caller ends.
    pub(crate) fn route(&self, call: impl FnOnce(&mut PortRouter) -> Vec<Action>) -> bool {
        let mut routing = self.lock();
        let actions = call(&mut routing.router);
        routing.act(actions)
    }

    /// Sends a window message carrying `ports` to `to` (`deliver`, which says
    /// whether it was sent) and hands `ports` to `to` under the router's
    /// lock: `deliver` runs before any queued `PortMessage`, `PortLane`, or
    /// `PortClosed` goes to `to`, and holding the lock across both keeps
    /// `to`'s IO thread from routing a reply on one of those ports before
    /// `arrived_at` has recorded `to` as its home. Not sent, or to a
    /// renderer whose ports were closed as it went (which a message the UI
    /// thread had yet to forward finds), they went nowhere: closed.
    pub(crate) fn deliver_and_arrive(
        &self,
        to: RendererId,
        ports: &[PortId],
        deliver: impl FnOnce() -> bool,
    ) -> bool {
        let mut routing = self.lock();
        let actions = if !routing.gone_renderers.contains(&to) && deliver() {
            routing.router.arrived_at(to, ports)
        } else {
            routing.router.dropped(ports)
        };
        routing.act(actions)
    }

    /// Whether `renderer` may ship `ports` in a message (`PortRouter::ships`).
    #[cfg(test)]
    pub(crate) fn ships(&self, renderer: RendererId, ports: &[PortId]) -> bool {
        self.lock().router.ships(renderer, ports)
    }

    /// Atomically verifies and claims ownership of `ports` from `renderer`
    /// (`PortRouter::claim`), distinguishing an already-exited renderer from
    /// a live renderer shipping invalid port IDs.
    pub(crate) fn claim_checked(&self, renderer: RendererId, ports: &[PortId]) -> ClaimResult {
        let mut routing = self.lock();
        if routing.gone_renderers.contains(&renderer) {
            return ClaimResult::RendererGone;
        }
        if routing.router.claim(renderer, ports) {
            ClaimResult::Claimed
        } else {
            ClaimResult::Bad
        }
    }
}

/// The lane from `writer` to `reader`, opened if there is none yet. None
/// when one of them is gone or in this process: what `writer` posts for
/// `reader` is copied on.
fn open_lane(
    renderers: &HashMap<RendererId, renderer::RendererSender>,
    lanes: &mut HashMap<(RendererId, RendererId), u32>,
    next_lane: &mut u32,
    writer: RendererId,
    reader: RendererId,
) -> Option<u32> {
    if let Some(lane) = lanes.get(&(writer, reader)) {
        return Some(*lane);
    }
    let lane = *next_lane;
    let after = lane.checked_add(1)?;
    let opened = renderers
        .get(&writer)?
        .open_lane(lane, renderers.get(&reader)?);
    if !opened {
        return None;
    }
    *next_lane = after;
    lanes.insert((writer, reader), lane);
    Some(lane)
}

/// Sends `msg` to `to`, if it is running. One gone since (its ports are
/// being closed) is as one whose channel has gone.
fn send(
    renderers: &HashMap<RendererId, renderer::RendererSender>,
    to: RendererId,
    msg: RendererMsg,
) -> Result<(), SendError> {
    renderers
        .get(&to)
        .map_or(Err(SendError::Gone), |to_renderer| {
            to_renderer.send(None, msg)
        })
}

/// Sends what else goes to `to`: what it says is nothing to a renderer
/// that has gone (or won't take it), whose ports close with it.
fn tell(
    renderers: &HashMap<RendererId, renderer::RendererSender>,
    to: RendererId,
    msg: RendererMsg,
) {
    #[expect(
        clippy::let_underscore_must_use,
        reason = "legacy unhandled send result"
    )]
    let _ = send(renderers, to, msg);
}

impl Routing {
    fn act(&mut self, actions: Vec<Action>) -> bool {
        let mut fine = true;
        let Routing {
            router,
            blob_export,
            renderers,
            gone_renderers,
            lanes,
            next_lane,
        } = self;
        router.carry_out(actions, |action| {
            match action {
                Action::Message(to, port, mut message, blobs) => {
                    let Some((context, gate)) = blob_export else {
                        return send(
                            renderers,
                            to,
                            RendererMsg::PortMessage { to: port, message },
                        )
                        .is_ok();
                    };
                    return gate.send_with_blobs(to.0, context, blobs.as_ref(), |wire| {
                        message.message.blobs = wire;
                        send(
                            renderers,
                            to,
                            RendererMsg::PortMessage { to: port, message },
                        )
                        .is_ok()
                    });
                }
                Action::Closed(to, port, retire_epoch) => {
                    tell(
                        renderers,
                        to,
                        RendererMsg::PortClosed { port, retire_epoch },
                    );
                }
                Action::Released(to, port, browser_request_id) => {
                    tell(
                        renderers,
                        to,
                        RendererMsg::PortReleased {
                            port,
                            browser_request_id,
                        },
                    );
                }
                Action::Lane(to, port, reader, browser_request_id) => {
                    let lane = reader
                        .and_then(|reader| open_lane(renderers, lanes, next_lane, to, reader));
                    tell(
                        renderers,
                        to,
                        RendererMsg::PortLane {
                            port,
                            lane,
                            browser_request_id,
                        },
                    );
                }
                Action::Bad(_) => fine = false,
                Action::OverLimit(renderer) => {
                    tracing::warn!(
                        ?renderer,
                        "a message port's messages waited past the limit: the pipe is closed"
                    );
                }
            }
            true
        });
        // A message's ports arrive only where it went, and one seen gone
        // takes none.
        debug_assert!(
            !gone_renderers
                .iter()
                .any(|gone| router.keeps_any_for(*gone)),
            "an end is left with a renderer that has gone"
        );
        fine
    }
}

#[cfg(test)]
mod tests {
    use protocol::RelayBuffer;
    use protocol::renderer::CloneableMessage;

    use super::*;

    const A: RendererId = RendererId(1);
    const B: RendererId = RendererId(2);
    const C: RendererId = RendererId(3);

    /// The router, each message it asks for sent: the ports a message ships
    /// arrive with it, what that brings following it, as the browser's
    /// sends do ([`PortRouter::carry_out`]).
    struct Router(PortRouter);

    impl std::ops::Deref for Router {
        type Target = PortRouter;

        fn deref(&self) -> &PortRouter {
            &self.0
        }
    }

    impl std::ops::DerefMut for Router {
        fn deref_mut(&mut self) -> &mut PortRouter {
            &mut self.0
        }
    }

    impl Router {
        fn default() -> Self {
            Self(PortRouter::default())
        }

        fn with_limits(port_limit: usize, sender_limit: usize) -> Self {
            Self(PortRouter::with_limits(port_limit, sender_limit))
        }

        fn sent(&mut self, actions: Vec<Action>) -> Vec<Action> {
            let mut done = Vec::new();
            self.0.carry_out(actions, |action| {
                done.push(action);
                true
            });
            done
        }

        fn post(
            &mut self,
            renderer: RendererId,
            from: PortId,
            message: TransferableMessage,
        ) -> Vec<Action> {
            let actions = self.0.post(renderer, from, message);
            self.sent(actions)
        }

        fn post_with_blobs(
            &mut self,
            renderer: RendererId,
            from: PortId,
            message: TransferableMessage,
            blobs: Option<crate::storage_partition::ResolvedBlobs>,
        ) -> Vec<Action> {
            let actions = self.0.post_with_blobs(renderer, from, message, blobs);
            self.sent(actions)
        }

        fn arrived_at(&mut self, renderer: RendererId, ports: &[PortId]) -> Vec<Action> {
            let actions = self.0.arrived_at(renderer, ports);
            self.sent(actions)
        }

        fn release_done(
            &mut self,
            renderer: RendererId,
            port: PortId,
            pending: Vec<TransferableMessage>,
        ) -> Vec<Action> {
            let actions = self.0.release_done(renderer, port, pending);
            self.sent(actions)
        }

        fn give_back(
            &mut self,
            renderer: RendererId,
            port: PortId,
            message: TransferableMessage,
        ) -> Vec<Action> {
            let actions = self.0.give_back(renderer, port, message, None);
            self.sent(actions)
        }

        fn given_back(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
            let actions = self.0.given_back(renderer, port);
            self.sent(actions)
        }
    }

    fn id(byte: u8) -> PortId {
        PortId([byte; 16])
    }

    fn message(text: &str, ports: &[PortId]) -> TransferableMessage {
        TransferableMessage {
            message: CloneableMessage {
                data: RelayBuffer::copy_from_slice(text.as_bytes()),
                ..Default::default()
            },
            ports: ports.to_vec(),
            ..Default::default()
        }
    }

    /// `actions` with the requests' numbers and retirement epochs left out:
    /// what the tests of where things go look at.
    fn unnumbered(actions: Vec<Action>) -> Vec<Action> {
        actions
            .into_iter()
            .map(|action| match action {
                Action::Released(to, port, _) => Action::Released(to, port, 0),
                Action::Lane(to, port, reader, _) => Action::Lane(to, port, reader, 0),
                Action::Closed(to, port, _) => Action::Closed(to, port, 0),
                action => action,
            })
            .collect()
    }

    /// `PortClosed` to `to` for `port`, its retirement epoch left out.
    fn closed(to: RendererId, port: PortId) -> Action {
        Action::Closed(to, port, 0)
    }

    /// `PortReleased` to `to` for `port`, its number left out.
    fn released(to: RendererId, port: PortId) -> Action {
        Action::Released(to, port, 0)
    }

    /// What a call asked for but the lanes' tellings, with retirement epochs
    /// normalized: what the tests of where messages go look at.
    fn plain(mut actions: Vec<Action>) -> Vec<Action> {
        actions.retain(|action| !matches!(action, Action::Lane(..)));
        unnumbered(actions)
    }

    /// `release`, with the renderer that was told to stop writing for
    /// the end's holder answering at once.
    fn release(router: &mut Router, renderer: RendererId, port: PortId) -> Vec<Action> {
        let mut actions = router.release(renderer, port);
        if let [Action::Lane(writer, _, None, serial)] = actions[..] {
            actions = router.lane_left(writer, serial);
        }
        actions
    }

    fn sent(to: RendererId, port: PortId, text: &str, ports: &[PortId]) -> Action {
        Action::Message(to, port, message(text, ports), None)
    }

    /// A pipe `A` made, one end with it (`1`) and the other (`2`) with `B`.
    fn pipe() -> Router {
        let mut router = Router::default();
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(router.ships(A, &[id(2)]));
        assert!(plain(router.arrived_at(B, &[id(2)])).is_empty());
        router
    }

    #[test]
    fn a_message_goes_to_the_renderer_the_other_end_is_with() {
        let mut router = pipe();
        assert_eq!(
            plain(router.post(A, id(1), message("to b", &[]))),
            [sent(B, id(2), "to b", &[])]
        );
        assert_eq!(
            plain(router.post(B, id(2), message("to a", &[]))),
            [sent(A, id(1), "to a", &[])]
        );
    }

    #[test]
    fn what_is_posted_to_an_end_on_its_way_waits_for_it_in_order() {
        let mut router = Router::default();
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), message("one", &[]))).is_empty());
        assert!(plain(router.post(A, id(1), message("two", &[]))).is_empty());
        assert_eq!(
            plain(router.arrived_at(B, &[id(2)])),
            [sent(B, id(2), "one", &[]), sent(B, id(2), "two", &[])]
        );
        // Nothing waits twice.
        assert_eq!(
            plain(router.post(A, id(1), message("three", &[]))),
            [sent(B, id(2), "three", &[])]
        );
        assert!(router.queued_by.is_empty());
    }

    #[test]
    fn a_renderer_acts_only_on_the_ends_it_has() {
        let mut router = pipe();
        // An id the router has already.
        assert_eq!(plain(router.export(B, id(1), id(9))), [Action::Bad(B)]);
        assert_eq!(plain(router.export(B, id(9), id(2))), [Action::Bad(B)]);
        assert_eq!(plain(router.export(B, id(9), id(9))), [Action::Bad(B)]);
        // Another's end.
        assert_eq!(
            plain(router.post(B, id(1), message("x", &[]))),
            [Action::Bad(B)]
        );
        assert_eq!(release(&mut router, B, id(1)), [Action::Bad(B)]);
        assert_eq!(plain(router.close(C, id(1))), [Action::Bad(C)]);
        assert_eq!(
            plain(router.release_done(B, id(2), Vec::new())),
            [Action::Bad(B)]
        );
        // One another renderer is giving back.
        let _ = release(&mut router, A, id(1));
        assert_eq!(
            plain(router.release_done(B, id(1), Vec::new())),
            [Action::Bad(B)]
        );
        assert!(plain(router.release_done(A, id(1), Vec::new())).is_empty());
        assert!(plain(router.arrived_at(A, &[id(1)])).is_empty());
        // A port that isn't on its way, or is another's to ship, or twice.
        assert!(!router.ships(A, &[id(1)]));
        assert_eq!(
            plain(router.post(A, id(1), message("x", &[id(2)]))),
            [Action::Bad(A)]
        );
        assert!(plain(router.export(B, id(4), id(3))).is_empty());
        assert!(!router.ships(A, &[id(4)]));
        assert!(!router.ships(B, &[id(4), id(4)]));
        assert!(router.ships(B, &[id(4)]));
        // One the router has never heard of (neither active nor retired) is
        // rejected as a bad message across close/post/release/release_done.
        assert_eq!(plain(router.close(C, id(7))), [Action::Bad(C)]);
        assert_eq!(
            plain(router.post(C, id(7), message("forged", &[]))),
            [Action::Bad(C)]
        );
        assert_eq!(release(&mut router, C, id(7)), [Action::Bad(C)]);
        assert_eq!(
            plain(router.release_done(C, id(7), Vec::new())),
            [Action::Bad(C)]
        );
    }

    #[test]
    fn a_port_shipped_through_a_port_is_its_receivers() {
        let mut router = pipe();
        assert!(plain(router.export(A, id(4), id(3))).is_empty());
        // Posted to the new one before it left, and as it travels.
        assert!(plain(router.post(A, id(3), message("early", &[]))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), message("carrier", &[id(4)]))),
            [
                sent(B, id(2), "carrier", &[id(4)]),
                sent(B, id(4), "early", &[]),
            ]
        );
        assert_eq!(
            plain(router.post(B, id(4), message("back", &[]))),
            [sent(A, id(3), "back", &[])]
        );
    }

    #[test]
    fn an_end_that_moves_takes_what_reached_its_renderer_and_what_came_since() {
        let mut router = pipe();
        // `B` gives its end back, to ship it to `C` through another pipe.
        assert!(plain(router.export(B, id(6), id(5))).is_empty());
        assert!(plain(router.arrived_at(C, &[id(6)])).is_empty());
        assert_eq!(
            unnumbered(release(&mut router, B, id(2))),
            [released(B, id(2))]
        );
        // Posted meanwhile: kept. The end reaches `C` before `B` is done:
        // still kept.
        assert!(plain(router.post(A, id(1), message("after", &[]))).is_empty());
        assert_eq!(
            plain(router.post(B, id(5), message("carrier", &[id(2)]))),
            [sent(C, id(6), "carrier", &[id(2)])]
        );
        assert!(plain(router.post(A, id(1), message("later", &[]))).is_empty());
        // `B` no longer has it.
        assert_eq!(
            plain(router.post(B, id(2), message("x", &[]))),
            [Action::Bad(B)]
        );
        let mut router = pipe_moving_to_c();
        assert_eq!(
            plain(router.release_done(B, id(2), vec![message("reached b", &[])])),
            [
                sent(C, id(2), "reached b", &[]),
                sent(C, id(2), "after", &[]),
                sent(C, id(2), "later", &[]),
            ]
        );
        assert_eq!(
            plain(router.post(C, id(2), message("from c", &[]))),
            [sent(A, id(1), "from c", &[])]
        );
        assert!(router.queued_by.is_empty());
    }

    /// `pipe`, its second end released by `B` and shipped to `C`, with two
    /// messages posted to it since.
    fn pipe_moving_to_c() -> Router {
        let mut router = pipe();
        assert!(plain(router.export(B, id(6), id(5))).is_empty());
        assert!(plain(router.arrived_at(C, &[id(6)])).is_empty());
        let _ = release(&mut router, B, id(2));
        assert!(plain(router.post(A, id(1), message("after", &[]))).is_empty());
        let _ = plain(router.post(B, id(5), message("carrier", &[id(2)])));
        assert!(plain(router.post(A, id(1), message("later", &[]))).is_empty());
        router
    }

    #[test]
    fn an_end_given_back_before_it_arrives_waits_for_where_it_goes() {
        let mut router = pipe();
        let _ = release(&mut router, B, id(2));
        assert!(plain(router.post(A, id(1), message("after", &[]))).is_empty());
        // Done before its carrier is delivered: nothing to send yet.
        assert!(plain(router.release_done(B, id(2), vec![message("reached b", &[])])).is_empty());
        assert!(router.ships(B, &[id(2)]));
        assert_eq!(
            plain(router.arrived_at(C, &[id(2)])),
            [
                sent(C, id(2), "reached b", &[]),
                sent(C, id(2), "after", &[])
            ]
        );
    }

    #[test]
    fn a_port_in_a_message_given_back_travels_on_with_it() {
        let mut router = pipe();
        // A message that shipped a port reached `B`, which gives the end
        // it came through back before any script took the message.
        assert!(plain(router.export(A, id(4), id(3))).is_empty());
        let _ = plain(router.post(A, id(1), message("carrier", &[id(4)])));
        let _ = release(&mut router, B, id(2));
        assert!(
            plain(router.release_done(B, id(2), vec![message("carrier", &[id(4)])])).is_empty()
        );
        // Posted to the nested port while it has no renderer: kept.
        assert!(plain(router.post(A, id(3), message("nested", &[]))).is_empty());
        assert_eq!(
            plain(router.arrived_at(C, &[id(2)])),
            [
                sent(C, id(2), "carrier", &[id(4)]),
                sent(C, id(4), "nested", &[]),
            ]
        );
        // What `B` gives back ships only ports that were its own.
        let mut router = pipe();
        let _ = release(&mut router, B, id(2));
        assert_eq!(
            plain(router.release_done(B, id(2), vec![message("x", &[id(1)])])),
            [Action::Bad(B)]
        );
    }

    #[test]
    fn a_closed_end_tells_the_other_and_takes_its_messages_with_it() {
        let mut router = pipe();
        assert_eq!(plain(router.close(B, id(2))), [closed(A, id(1))]);
        // `A` hasn't heard yet: what it posts is dropped (absorbed via
        // `RetiredSet`), with the port it ships, whose other end hears.
        assert!(plain(router.export(A, id(4), id(3))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), message("late", &[id(4)]))),
            [closed(A, id(3))]
        );
        assert!(plain(router.close(A, id(1))).is_empty());
        assert!(plain(router.close(A, id(3))).is_empty());
        assert_eq!(router.len(), 0);
        // An end closed with a message waiting for it that ships a port:
        // that port is closed too, and its other end hears.
        let mut router = Router::default();
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.export(A, id(4), id(3))).is_empty());
        assert!(plain(router.post(A, id(1), message("carrier", &[id(4)]))).is_empty());
        let mut actions = plain(router.dropped(&[id(2)]));
        actions.sort_by_key(|action| format!("{action:?}"));
        assert_eq!(actions, [closed(A, id(1)), closed(A, id(3))]);
        assert_eq!(router.len(), 0);
        assert!(router.is_retired(A, id(1)));
        assert!(router.is_retired(A, id(3)));
    }

    #[test]
    fn an_end_closed_on_its_way_is_closed_to_who_receives_it() {
        let mut router = Router::default();
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        // The other end closes while this one travels: told as it arrives,
        // after what was posted.
        assert!(plain(router.post(A, id(1), message("last", &[]))).is_empty());
        assert!(plain(router.close(A, id(1))).is_empty());
        assert_eq!(
            plain(router.arrived_at(B, &[id(2)])),
            [sent(B, id(2), "last", &[]), closed(B, id(2))]
        );
        // The message that shipped it went nowhere: the end that stayed
        // hears.
        let mut router = Router::default();
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert_eq!(plain(router.dropped(&[id(2)])), [closed(A, id(1))]);
        // An end that was closed before its message arrived.
        assert_eq!(plain(router.arrived_at(B, &[id(2)])), [closed(B, id(2))]);
    }

    #[test]
    fn a_renderer_that_goes_closes_every_end_it_had() {
        let mut router = pipe();
        // One it had, one it was shipping, one it was giving back.
        assert!(plain(router.export(B, id(4), id(3))).is_empty());
        assert!(plain(router.export(A, id(6), id(5))).is_empty());
        assert!(plain(router.arrived_at(B, &[id(6)])).is_empty());
        let _ = release(&mut router, B, id(6));
        assert!(plain(router.post(A, id(5), message("kept", &[]))).is_empty());
        let mut actions = plain(router.renderer_gone(B));
        actions.sort_by_key(|action| format!("{action:?}"));
        assert_eq!(actions, [closed(A, id(1)), closed(A, id(5))]);
        assert!(router.queued_by.is_empty());
        assert_eq!(router.len(), 0);
        assert!(router.is_retired(A, id(1)));
        assert!(router.is_retired(A, id(5)));
    }

    /// A message `size` bytes long, half in itself and half in a buffer.
    /// What `message` counts as while it waits: what it holds, and itself.
    fn queued(message: &TransferableMessage) -> usize {
        queued_byte_size(message, None)
    }

    fn big(size: usize) -> TransferableMessage {
        TransferableMessage {
            message: CloneableMessage {
                data: RelayBuffer::copy_from_slice(&vec![0; size / 2]),
                ..Default::default()
            },
            array_buffers: vec![protocol::renderer::TransferredArrayBuffer::fixed(
                RelayBuffer::copy_from_slice(&vec![0; size - size / 2]),
            )],
            ..Default::default()
        }
    }

    #[test]
    fn messages_given_back_one_at_a_time_wait_for_the_last_then_go_first() {
        let mut router = pipe();
        let _ = release(&mut router, B, id(2));
        assert!(plain(router.post(A, id(1), message("after", &[]))).is_empty());
        assert!(plain(router.give_back(B, id(2), message("one", &[]))).is_empty());
        // It reaches `C` before `B` is done: nothing to send yet.
        assert!(plain(router.arrived_at(C, &[id(2)])).is_empty());
        assert!(plain(router.give_back(B, id(2), message("two", &[]))).is_empty());
        assert!(plain(router.post(A, id(1), message("later", &[]))).is_empty());
        assert_eq!(
            plain(router.given_back(B, id(2))),
            [
                sent(C, id(2), "one", &[]),
                sent(C, id(2), "two", &[]),
                sent(C, id(2), "after", &[]),
                sent(C, id(2), "later", &[]),
            ]
        );
        assert!(router.queued_by.is_empty());
        // Done, it has no more to give back.
        assert_eq!(
            plain(router.give_back(B, id(2), message("late", &[]))),
            [Action::Bad(B)]
        );
        assert_eq!(plain(router.given_back(B, id(2))), [Action::Bad(B)]);
        // Nor anything before it is told it gets no more.
        let mut router = pipe();
        assert_eq!(
            plain(router.give_back(B, id(2), message("early", &[]))),
            [Action::Bad(B)]
        );
        assert_eq!(plain(router.given_back(B, id(2))), [Action::Bad(B)]);
    }

    #[test]
    fn a_port_a_message_given_back_shipped_is_no_more_its_to_ship() {
        let mut router = pipe();
        assert!(plain(router.export(A, id(4), id(3))).is_empty());
        let _ = plain(router.post(A, id(1), message("carrier", &[id(4)])));
        let _ = release(&mut router, B, id(2));
        assert!(plain(router.give_back(B, id(2), message("carrier", &[id(4)]))).is_empty());
        assert_eq!(
            plain(router.give_back(B, id(2), message("again", &[id(4)]))),
            [Action::Bad(B)]
        );
    }

    #[test]
    fn a_renderer_giving_back_more_than_a_pipe_holds_has_it_closed() {
        // A pipe holds a message of a byte and one of 64, and no more.
        let port = queued(&big(1)) + queued(&big(64));
        let releasing = |sender_limit: usize| {
            let mut router = Router::with_limits(port, sender_limit);
            for (stays, leaves) in [(1, 2), (5, 6)] {
                assert!(plain(router.export(A, id(leaves), id(stays))).is_empty());
                assert!(plain(router.arrived_at(B, &[id(leaves)])).is_empty());
                let _ = release(&mut router, B, id(leaves));
            }
            router
        };
        let mut router = releasing(4 * port);
        assert!(plain(router.give_back(B, id(2), big(1))).is_empty());
        assert!(plain(router.give_back(B, id(2), big(64))).is_empty());
        assert_eq!(router.queued_by.get(&B), Some(&port));
        assert_eq!(
            plain(router.give_back(B, id(2), big(1))),
            [Action::OverLimit(B), closed(B, id(2)), closed(A, id(1))]
        );
        assert!(router.queued_by.is_empty());
        let mut router = releasing(4 * port);
        assert!(plain(router.give_back(B, id(2), big(1))).is_empty());
        assert_eq!(
            plain(router.give_back(B, id(2), big(65))),
            [Action::OverLimit(B), closed(B, id(2)), closed(A, id(1))]
        );
        // A message alone is taken past the pipe's limit (but not past the
        // renderer's); one after it isn't.
        let mut router = releasing(4 * port);
        assert!(plain(router.give_back(B, id(2), big(port))).is_empty());
        assert_eq!(
            plain(router.give_back(B, id(2), big(1))),
            [Action::OverLimit(B), closed(B, id(2)), closed(A, id(1))]
        );
        let mut router = releasing(port);
        assert_eq!(
            plain(router.give_back(B, id(2), big(port))),
            [Action::OverLimit(B), closed(B, id(2)), closed(A, id(1))]
        );
        // What it gives back of the closed end after: the ports that ships
        // are closed, and it is done.
        assert!(plain(router.export(B, id(8), id(7))).is_empty());
        assert_eq!(
            plain(router.give_back(B, id(2), message("late", &[id(8)]))),
            [closed(B, id(7))]
        );
        assert!(plain(router.given_back(B, id(2))).is_empty());
        // What all of one renderer's ends hold together.
        let mut router = releasing(port + queued(&big(1)));
        assert!(plain(router.give_back(B, id(2), big(1))).is_empty());
        assert!(plain(router.give_back(B, id(2), big(64))).is_empty());
        assert!(plain(router.give_back(B, id(6), big(1))).is_empty());
        assert_eq!(
            plain(router.give_back(B, id(6), big(1))),
            [Action::OverLimit(B), closed(B, id(6)), closed(A, id(5))]
        );
        assert_eq!(router.queued_by.get(&B), Some(&port));
        // What is given back is counted till it is taken.
        assert!(plain(router.given_back(B, id(2))).is_empty());
        assert_eq!(router.queued_by.get(&B), Some(&port));
        assert_eq!(plain(router.arrived_at(C, &[id(2)])).len(), 2);
        assert!(router.queued_by.is_empty());
    }

    #[test]
    fn a_pipe_filled_with_what_nobody_takes_is_closed() {
        // A pipe holds a message of a byte and one of 64, and no more; a
        // renderer, four pipes' worth.
        let port = queued(&big(1)) + queued(&big(64));
        let sender = 4 * port;
        let mut router = Router::with_limits(port, sender);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(64))).is_empty());
        assert_eq!(router.queued_by.get(&A), Some(&port));
        assert_eq!(
            plain(router.post(A, id(1), big(1))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        assert!(router.queued_by.is_empty());
        // Both ends are retired for A so late posts and the in-flight carrier
        // (`ships`/`claim`) absorb cleanly until A acknowledges the epoch.
        assert!(router.ships(A, &[id(2)]));
        assert!(plain(router.post(A, id(1), big(1))).is_empty());
        let mut router = Router::with_limits(port, sender);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(1))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), big(65))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        // A message counts as itself too, however empty: no number of them
        // is free.
        let empty = queued(&message("", &[]));
        assert!(empty > 0);
        let mut router = Router::with_limits(2 * empty, sender);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), message("", &[]))).is_empty());
        assert!(plain(router.post(A, id(1), message("", &[]))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), message("", &[]))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        // A message alone is taken past the pipe's limit (but not past the
        // renderer's); one after it isn't.
        let mut router = Router::with_limits(port, sender);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(port))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), big(1))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        let mut router = Router::with_limits(port, port);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert_eq!(
            plain(router.post(A, id(1), big(port))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        // What is taken no longer counts.
        let mut router = Router::with_limits(port, sender);
        assert!(plain(router.export(A, id(2), id(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(1))).is_empty());
        assert!(plain(router.post(A, id(1), big(64))).is_empty());
        assert_eq!(plain(router.arrived_at(B, &[id(2)])).len(), 2);
        assert!(router.queued_by.is_empty());
        // Every port of one renderer's together.
        let mut router = Router::with_limits(port, sender);
        for at in 0..4 {
            assert!(plain(router.export(A, id(at * 2 + 1), id(at * 2 + 2))).is_empty());
            assert!(plain(router.post(A, id(at * 2 + 2), big(1))).is_empty());
            assert!(plain(router.post(A, id(at * 2 + 2), big(64))).is_empty());
        }
        assert!(plain(router.export(A, id(201), id(202))).is_empty());
        assert_eq!(
            plain(router.post(A, id(202), big(1))),
            [Action::OverLimit(A), closed(A, id(201)), closed(A, id(202))]
        );
        // The limits a browser runs with.
        let router = Router::default();
        assert_eq!(
            (router.port_limit, router.sender_limit),
            (64 << 20, 256 << 20)
        );
    }

    #[test]
    fn each_renderer_is_told_to_write_for_the_other_once_both_ends_are_with_one() {
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        // On its way: nobody to write for.
        assert!(router.post(A, id(1), message("early", &[])).is_empty());
        assert_eq!(
            router.arrived_at(B, &[id(2)]),
            [
                sent(B, id(2), "early", &[]),
                // Each the first of its renderer's requests: numbered by
                // that renderer's count.
                Action::Lane(B, id(2), Some(A), 1),
                Action::Lane(A, id(1), Some(B), 1),
            ]
        );
        // Told once.
        assert_eq!(
            router.post(A, id(1), message("x", &[])),
            [sent(B, id(2), "x", &[])]
        );
        // Both ends with one renderer: nothing crosses.
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.arrived_at(A, &[id(2)]).is_empty());
        // An end that arrives closed, or whose other end is: nobody is
        // told.
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.close(A, id(1)).is_empty());
        assert_eq!(
            unnumbered(router.arrived_at(B, &[id(2)])),
            [closed(B, id(2))]
        );
    }

    #[test]
    fn an_end_is_given_back_once_whoever_writes_for_its_holder_has_stopped() {
        let mut router = pipe();
        assert!(router.export(B, id(6), id(5)).is_empty());
        let _ = router.arrived_at(C, &[id(6)]);
        // `B` gives its end back: `A`, which writes for `B`, is told to
        // stop, and `B` isn't told it gets no more yet.
        let given_back = router.release(B, id(2));
        let [Action::Lane(A, port, None, serial)] = given_back[..] else {
            panic!("A is told to stop: {given_back:?}");
        };
        assert_eq!(port, id(1));
        // `A`'s telling before (to write for `B`, as the pipe was made).
        let told = serial - 1;
        // What `A` posts till it answers may be where `B` reads: it is
        // `B`'s, though the end is on its way, and even once it arrived.
        assert_eq!(
            router.post(A, id(1), message("before", &[])),
            [sent(B, id(2), "before", &[])]
        );
        assert_eq!(
            plain(router.post(B, id(5), message("carrier", &[id(2)]))),
            [sent(C, id(6), "carrier", &[id(2)])]
        );
        assert_eq!(
            router.post(A, id(1), message("still", &[])),
            [sent(B, id(2), "still", &[])]
        );
        // `B` gives back what reached it only once told it gets no more.
        let mut early = pipe();
        let _ = early.release(B, id(2));
        assert_eq!(early.release_done(B, id(2), Vec::new()), [Action::Bad(B)]);
        // An answer to another telling, or another renderer's, is
        // nothing.
        assert!(router.lane_left(A, serial + 1).is_empty());
        assert!(router.lane_left(A, told).is_empty());
        assert!(router.lane_left(C, serial).is_empty());
        assert_eq!(
            router.post(A, id(1), message("yet", &[])),
            [sent(B, id(2), "yet", &[])]
        );
        // The answer: `B` is told, once.
        assert_eq!(
            unnumbered(router.lane_left(A, serial)),
            [released(B, id(2))]
        );
        assert!(router.lane_left(A, serial).is_empty());
        // From here on what `A` posts waits for `C`, behind what `B`
        // gives back; then `A` and `C` are told to write for each other.
        assert!(router.post(A, id(1), message("after", &[])).is_empty());
        assert_eq!(
            unnumbered(router.release_done(B, id(2), vec![message("yet", &[])])),
            [
                sent(C, id(2), "yet", &[]),
                sent(C, id(2), "after", &[]),
                Action::Lane(C, id(2), Some(A), 0),
                Action::Lane(A, id(1), Some(C), 0),
            ]
        );
    }

    /// A request a renderer lets go unanswered (or whose answer the
    /// channel refused) closes the pipe that waited for it: the end its
    /// holder was to give back (`PortReleased`), or, of a lane it was to
    /// stop writing in (`PortLane`), its own end, whose other end is on
    /// its way. Whoever has the other end hears it closed. A failure of
    /// another number, or another renderer's, is nothing; so is one of a
    /// pipe closed since.
    #[test]
    fn a_request_a_renderer_fails_closes_the_pipe_it_held_up() {
        // The holder's: `B` asked to give back its end.
        let mut router = pipe();
        let given_back = release(&mut router, B, id(2));
        let [Action::Released(B, port, request)] = given_back[..] else {
            panic!("B is asked for what it has: {given_back:?}");
        };
        assert_eq!(port, id(2));
        assert!(router.request_failed(B, request + 1).is_empty());
        assert!(router.request_failed(A, request).is_empty());
        assert_eq!(
            unnumbered(router.request_failed(B, request)),
            [closed(A, id(1))]
        );
        assert!(router.request_failed(B, request).is_empty());
        // `A`'s end is retired till it acknowledges, so late messages and close
        // absorb cleanly.
        assert!(router.post(A, id(1), message("late", &[])).is_empty());
        assert!(router.close(A, id(1)).is_empty());
        assert_eq!(router.len(), 0);

        // The writer's: `A` told to stop writing for `B`.
        let mut router = pipe();
        let given_back = router.release(B, id(2));
        let [Action::Lane(A, port, None, request)] = given_back[..] else {
            panic!("A is told to stop: {given_back:?}");
        };
        assert_eq!(port, id(1));
        assert!(router.request_failed(A, request + 1).is_empty());
        assert!(router.request_failed(B, request).is_empty());
        assert_eq!(
            unnumbered(router.request_failed(A, request)),
            [released(B, id(2))]
        );
        assert!(router.request_failed(A, request).is_empty());
        // Where the end goes, what `B` gives back comes, as what `A`
        // posted before it closed; then that the other end is closed.
        assert!(
            router
                .release_done(B, id(2), vec![message("kept", &[])])
                .is_empty()
        );
        assert_eq!(
            unnumbered(router.arrived_at(C, &[id(2)])),
            [sent(C, id(2), "kept", &[]), closed(C, id(2))]
        );
    }

    #[test]
    fn an_end_nobody_writes_for_its_holder_through_is_given_back_at_once() {
        // The other end on its way: its renderer was told nothing.
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        let _ = router.arrived_at(B, &[id(2)]);
        assert!(router.export(B, id(6), id(5)).is_empty());
        let _ = router.arrived_at(A, &[id(6)]);
        let _ = release(&mut router, A, id(1));
        assert_eq!(unnumbered(router.release(B, id(2))), [released(B, id(2))]);
        // And what the holder itself wrote for the other renderer it
        // writes no more, unasked: when the end comes back to it, it is
        // told again.
        let mut router = pipe();
        let _ = release(&mut router, B, id(2));
        let _ = router.release_done(B, id(2), Vec::new());
        assert_eq!(
            unnumbered(router.arrived_at(B, &[id(2)])),
            [
                Action::Lane(B, id(2), Some(A), 0),
                Action::Lane(A, id(1), Some(B), 0),
            ]
        );
    }

    #[test]
    fn an_end_waits_for_no_answer_from_a_renderer_that_is_gone() {
        // The renderer that was to answer goes: the end is given back.
        let mut router = pipe();
        let _ = router.release(B, id(2));
        assert_eq!(unnumbered(router.renderer_gone(A)), [released(B, id(2))]);
        // It closes its end instead.
        let mut router = pipe();
        let _ = router.release(B, id(2));
        assert_eq!(unnumbered(router.close(A, id(1))), [released(B, id(2))]);
        // The holder goes while it waits: nobody is told anything, and
        // the answer that comes after is nothing.
        let mut router = pipe();
        let Some(&Action::Lane(_, _, None, serial)) = router.release(B, id(2)).first() else {
            panic!("A is told to stop");
        };
        assert_eq!(unnumbered(router.renderer_gone(B)), [closed(A, id(1))]);
        assert!(router.lane_left(A, serial).is_empty());
        // A renderer told to write for one that went has its end closed,
        // and is told to write for whoever the next pipe leads to.
        let mut router = pipe();
        assert_eq!(unnumbered(router.renderer_gone(B)), [closed(A, id(1))]);
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert_eq!(
            unnumbered(router.arrived_at(C, &[id(4)])),
            [
                Action::Lane(C, id(4), Some(A), 0),
                Action::Lane(A, id(3), Some(C), 0),
            ]
        );
    }

    #[test]
    fn a_port_that_reaches_a_holder_giving_its_end_back_goes_back_with_the_message() {
        let mut router = pipe();
        assert!(router.export(A, id(4), id(3)).is_empty());
        let Some(&Action::Lane(A, _, None, serial)) = router.release(B, id(2)).first() else {
            panic!("A is told to stop");
        };
        // Shipped to `B` while `A` hasn't answered: `B`'s, like the
        // message, and on its way again when `B` gives the message back.
        assert_eq!(
            plain(router.post(A, id(1), message("carrier", &[id(4)]))),
            [sent(B, id(2), "carrier", &[id(4)])]
        );
        let _ = router.lane_left(A, serial);
        assert!(router.ports[&id(2)].leaving.is_none());
        assert!(
            plain(router.release_done(B, id(2), vec![message("carrier", &[id(4)])])).is_empty()
        );
        assert_eq!(
            plain(router.arrived_at(C, &[id(2)])),
            [sent(C, id(2), "carrier", &[id(4)])]
        );
        assert_eq!(router.ports[&id(4)].home, Some(C));
    }

    #[test]
    fn delivering_ports_under_the_lock_keeps_an_immediate_reply_valid() {
        let routing = PortRouting::default();
        let (a_sender, _a_compositor, a_rx) = renderer::channel();
        let (b_sender, _b_compositor, b_rx) = renderer::channel();
        routing.renderer_started(A, a_sender, Arc::default());
        routing.renderer_started(B, b_sender, Arc::default());
        assert!(routing.route(|router| router.export(A, id(2), id(1))));
        // Queue a message for `id(2)` while it is in transit, so `arrived_at`
        // has a `PortMessage` to flush to B.
        assert!(routing.route(|router| router.post(A, id(1), message("buffered", &[]))));
        // Simulate B's IO thread routing a `PostPortMessage` as soon as
        // `deliver` sends `PostMessageEvent` to B, before `deliver` returns:
        // the lock must hold B's `post` until `arrived_at` records B as
        // `id(2)`'s home, and `deliver` must run before queued port messages
        // are flushed to B.
        let reply_routing = routing.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let reply = std::thread::spawn(move || {
            started_rx.recv().unwrap();
            let ok = reply_routing.route(|router| router.post(B, id(2), message("ready", &[])));
            reply_tx.send(ok).unwrap();
        });
        assert!(routing.deliver_and_arrive(B, &[id(2)], || {
            assert!(
                b_rx.drain_browser_messages_for_testing().is_empty(),
                "queued port messages must not be flushed before deliver runs"
            );
            started_tx.send(()).unwrap();
            assert!(
                reply_rx
                    .recv_timeout(std::time::Duration::from_millis(30))
                    .is_err(),
                "reply must wait for arrived_at under the router lock"
            );
            true
        }));
        assert!(
            reply_rx.recv().unwrap(),
            "immediate reply from B must be accepted once arrived_at finishes"
        );
        reply.join().unwrap();
        let b_msgs = b_rx.drain_browser_messages_for_testing();
        assert!(
            b_msgs.iter().any(|(_, msg)| matches!(
                msg,
                RendererMsg::PortMessage { to, message: body }
                    if *to == id(2) && *body == message("buffered", &[])
            )),
            "buffered port message must be flushed to B after deliver: {b_msgs:?}"
        );
        let a_msgs = a_rx.drain_browser_messages_for_testing();
        assert!(
            a_msgs.iter().any(|(_, msg)| matches!(
                msg,
                RendererMsg::PortMessage { to, message: body }
                    if *to == id(1) && *body == message("ready", &[])
            )),
            "B's immediate reply must reach A: {a_msgs:?}"
        );
    }

    /// What `carry_out` does with `actions` when the messages `refused`
    /// picks aren't sent.
    fn carried_out(
        router: &mut Router,
        actions: Vec<Action>,
        refused: impl Fn(&str) -> bool,
    ) -> Vec<Action> {
        let mut done = Vec::new();
        router.0.carry_out(actions, |action| {
            let sent = !matches!(
                &action,
                Action::Message(_, _, message, _)
                    if refused(&String::from_utf8(message.message.data.to_vec()).unwrap())
            );
            done.push(action);
            sent
        });
        plain(done)
    }

    /// A message the browser doesn't get to the renderer (the channel
    /// refused it, or the renderer has gone) went nowhere: the ports it
    /// ships are closed and their other ends told, and nothing waits for
    /// them. Its sender, told as its ends close, isn't at fault for what
    /// it does with them meanwhile; what it posts next goes.
    #[test]
    fn the_ports_of_a_message_not_sent_are_closed() {
        let mut router = pipe();
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert!(router.export(A, id(6), id(5)).is_empty());
        let posted = router.0.post(A, id(1), message("first", &[id(4)]));
        assert_eq!(
            carried_out(&mut router, posted, |_| true),
            [sent(B, id(2), "first", &[id(4)]), closed(A, id(3))]
        );
        assert!(!router.ports.contains_key(&id(4)));
        assert!(!router.ports.contains_key(&id(3)));
        assert!(router.post(A, id(3), message("late", &[])).is_empty());
        assert!(router.close(A, id(3)).is_empty());

        assert_eq!(
            plain(router.post(A, id(1), message("second", &[id(6)]))),
            [sent(B, id(2), "second", &[id(6)])]
        );
        assert_eq!(router.ports[&id(6)].home, Some(B));
    }

    /// What waited for an end goes as it arrives, each message on its own:
    /// one not sent closes the ports it ships, and the next goes on, its
    /// own arriving.
    #[test]
    fn a_message_not_sent_from_a_queue_takes_only_its_own_ports() {
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert!(router.export(A, id(6), id(5)).is_empty());
        assert!(router.post(A, id(1), message("one", &[id(4)])).is_empty());
        assert!(router.post(A, id(1), message("two", &[id(6)])).is_empty());
        let arriving = router.0.arrived_at(B, &[id(2)]);
        assert_eq!(
            carried_out(&mut router, arriving, |text| text == "one"),
            [
                sent(B, id(2), "one", &[id(4)]),
                closed(A, id(3)),
                sent(B, id(2), "two", &[id(6)]),
            ]
        );
        assert!(!router.ports.contains_key(&id(3)));
        assert_eq!(router.ports[&id(6)].home, Some(B));
    }

    /// The channel to the renderer a message goes to has gone before the
    /// browser heard: the ports it ships are closed at once, their other
    /// ends told, not left with a renderer that will never have them; the
    /// grants made for its blobs are taken back.
    #[test]
    fn a_message_to_a_renderer_whose_channel_has_gone_closes_its_ports_and_grants() {
        use bytes::Bytes;

        use crate::storage_partition::{
            LiveRendererGate, ResolvedBlob, ResolvedBlobData, ResolvedBlobs,
        };

        let network = crate::NetworkContext::start(crate::NetworkContextParams::default()).unwrap();
        let blobs = ::blob_storage::BlobStorageContext::new(network.runtime_handle());
        let gate = LiveRendererGate::default();
        let routing = PortRouting::new(blobs.clone(), gate.clone());
        let (a_sender, _a_compositor, a_rx) = renderer::channel();
        let (b_sender, _b_compositor, b_rx) = renderer::channel();
        for (renderer, sender) in [(A, a_sender), (B, b_sender)] {
            gate.register(renderer.0, sender.clone());
            routing.renderer_started(renderer, sender, Arc::default());
        }
        assert!(routing.route(|router| router.export(A, id(2), id(1))));
        assert!(routing.route(|router| router.arrived_at(B, &[id(2)])));
        assert!(routing.route(|router| router.export(A, id(4), id(3))));
        let leased = ResolvedBlobs::from_vec(vec![ResolvedBlob {
            size: 4,
            content_type: String::new(),
            file: None,
            data: ResolvedBlobData::Lease {
                lease: blobs.register_bytes(Bytes::from_static(b"held")).unwrap(),
                offset: 0,
                len: 4,
            },
        }])
        .unwrap();

        b_rx.close_for_testing();
        assert!(routing.route(|router| {
            router.post_with_blobs(A, id(1), message("", &[id(4)]), Some(leased))
        }));
        let to_a = a_rx.drain_browser_messages_for_testing();
        assert!(
            to_a.iter().any(|(_, msg)| matches!(
                msg,
                RendererMsg::PortClosed { port, .. } if *port == id(3)
            )),
            "{to_a:?}"
        );
        assert_eq!(blobs.entry_count(), 0, "no grant of it is left");
    }

    /// A window's message the UI thread forwards to a renderer whose ports
    /// were closed as it went, or that isn't sent, takes its ports nowhere:
    /// they are closed, not left with a renderer that will never have them.
    #[test]
    fn ports_delivered_to_a_renderer_gone_or_not_sent_are_closed() {
        let routing = PortRouting::default();
        let (a_sender, _a_compositor, a_rx) = renderer::channel();
        let (b_sender, _b_compositor, _b_rx) = renderer::channel();
        routing.renderer_started(A, a_sender, Arc::default());
        routing.renderer_started(B, b_sender, Arc::default());
        for (shipped, staying) in [(id(2), id(1)), (id(4), id(3))] {
            assert!(routing.route(|router| router.export(A, shipped, staying)));
            assert!(routing.route(|router| {
                router
                    .claim(A, &[shipped])
                    .then(Vec::new)
                    .unwrap_or_default()
            }));
        }
        let closed_to_a = |port: PortId| {
            a_rx.drain_browser_messages_for_testing().iter().any(|(_, msg)| {
                matches!(msg, RendererMsg::PortClosed { port: closed, .. } if *closed == port)
            })
        };

        assert!(routing.deliver_and_arrive(B, &[id(2)], || false));
        assert!(closed_to_a(id(1)));

        routing.renderer_gone(B);
        assert!(routing.deliver_and_arrive(B, &[id(4)], || {
            panic!("nothing is sent to a renderer that has gone")
        }));
        assert!(closed_to_a(id(3)));
    }

    #[test]
    fn claim_prevents_double_ship_and_client_close_while_queuing_messages() {
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(!router.claim(A, &[id(2), id(2)]));
        assert!(!router.claim(B, &[id(2)]));
        assert!(router.claim(A, &[id(2)]));
        // Once claimed, A may not re-claim, re-ship, or close `id(2)`.
        assert!(!router.ships(A, &[id(2)]));
        assert!(!router.claim(A, &[id(2)]));
        assert_eq!(router.close(A, id(2)), [Action::Bad(A)]);
        // Messages posted on A's staying peer `id(1)` queue cleanly while `id(2)` is claimed.
        assert!(router.post(A, id(1), message("early-1", &[])).is_empty());
        assert!(router.post(A, id(1), message("early-2", &[])).is_empty());
        // Delivering `id(2)` to B flushes the queued messages in FIFO order.
        let delivered = router.arrived_at(B, &[id(2)]);
        assert_eq!(
            delivered
                .iter()
                .filter(|a| matches!(a, Action::Message(..)))
                .collect::<Vec<_>>(),
            vec![
                &Action::Message(B, id(2), message("early-1", &[]), None),
                &Action::Message(B, id(2), message("early-2", &[]), None),
            ]
        );

        // Claimed port aborted via `dropped()` informs peer and frees table state.
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert!(router.claim(A, &[id(4)]));
        assert!(router.post(A, id(3), message("never", &[])).is_empty());
        assert_eq!(unnumbered(router.dropped(&[id(4)])), [closed(A, id(3))]);
        assert!(!router.ports.contains_key(&id(4)));
        assert!(!router.ports.contains_key(&id(3)));
        assert!(router.is_retired(A, id(3)));

        // If A dies while `id(6)` is claimed, `id(6)` itself stays until caller calls `dropped`,
        // keeping its queued messages intact with `peer_gone = true`.
        let mut router = Router::default();
        assert!(router.export(A, id(6), id(5)).is_empty());
        assert!(router.claim(A, &[id(6)]));
        assert!(router.post(A, id(5), message("last-wish", &[])).is_empty());
        assert!(router.renderer_gone(A).is_empty());
        assert!(router.ports.contains_key(&id(6)));
        assert!(router.ports[&id(6)].peer_gone);
        assert!(router.dropped(&[id(6)]).is_empty());
        assert!(!router.ports.contains_key(&id(6)));
    }

    #[test]
    fn rapid_re_release_queues_fifo_for_chain_and_boomerang() {
        let mut router = Router::default();
        // Pipe (1 in D, 2 initially in A).
        const D: RendererId = RendererId(4);
        assert!(router.export(D, id(2), id(1)).is_empty());
        let _ = router.arrived_at(A, &[id(2)]);
        // A releases `id(2)` -> D must leave its lane first, so A stays `held`.
        let rel_a = router.release(A, id(2));
        let serial = match rel_a.as_slice() {
            [Action::Lane(D, p, None, s)] if *p == id(1) => *s,
            other => panic!("expected Lane teardown from D, got {other:?}"),
        };
        // Message ships `id(2)` to B before A finishes release.
        assert!(router.arrived_at(B, &[id(2)]).is_empty());
        // B immediately re-releases `id(2)` to ship back to A (boomerang).
        assert!(router.release(B, id(2)).is_empty());
        assert!(router.ships(B, &[id(2)]));
        // Duplicate release from B fails because home was cleared.
        assert_eq!(router.release(B, id(2)), [Action::Bad(B)]);
        // Message brings `id(2)` back to A, which immediately re-releases to C.
        assert!(router.arrived_at(A, &[id(2)]).is_empty());
        assert!(router.release(A, id(2)).is_empty());
        assert!(router.arrived_at(C, &[id(2)]).is_empty());
        // D finishes lane teardown and posts a late message `m3` after leaving.
        assert_eq!(
            unnumbered(router.lane_left(D, serial)),
            [released(A, id(2))]
        );
        assert!(router.post(D, id(1), message("m3", &[])).is_empty());
        // A's first release_done returns [m1, m2]; router hands off to B without flushing yet.
        assert_eq!(
            unnumbered(router.release_done(A, id(2), vec![message("m1", &[]), message("m2", &[])])),
            [released(B, id(2))]
        );
        // Out-of-order release_done from A fails while B is held.
        assert_eq!(router.release_done(A, id(2), vec![]), [Action::Bad(A)]);
        // B's release_done advances to A's second release.
        assert_eq!(
            unnumbered(router.release_done(B, id(2), vec![])),
            [released(A, id(2))]
        );
        // A's second release_done drains all messages to C in strict FIFO order.
        let flushed = router.release_done(A, id(2), vec![]);
        let texts: Vec<_> = flushed
            .iter()
            .filter_map(|a| match a {
                Action::Message(to, port, m, _) if *to == C && *port == id(2) => {
                    Some(String::from_utf8(m.message.data.to_vec()).unwrap())
                }
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["m1", "m2", "m3"]);
    }

    #[test]
    fn rapid_re_release_rejects_past_cap_and_handles_renderer_gone() {
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        let _ = router.arrived_at(B, &[id(2)]);
        // Start first release on B (held = Some(B)).
        let _ = router.release(B, id(2));
        for i in 0..MAX_PENDING_RELEASES {
            let hop = RendererId(100 + i as u64);
            assert!(router.arrived_at(hop, &[id(2)]).is_empty());
            assert!(router.release(hop, id(2)).is_empty());
        }
        let overflow = RendererId(999);
        assert!(router.arrived_at(overflow, &[id(2)]).is_empty());
        // Exceeding `MAX_PENDING_RELEASES` gracefully closes both ends and
        // notifies every affected renderer instead of terminating `overflow`.
        let actions = plain(router.release(overflow, id(2)));
        assert!(actions.contains(&Action::OverLimit(overflow)));
        assert!(!actions.iter().any(|a| matches!(a, Action::Bad(_))));
        assert!(actions.contains(&closed(overflow, id(2))));
        assert!(actions.contains(&closed(A, id(1))));
        assert!(actions.contains(&closed(B, id(2))));
        assert!(!router.ports.contains_key(&id(2)));
        assert!(!router.ports.contains_key(&id(1)));
        // `overflow`'s immediately following carrier message still passes `ships`.
        assert!(router.ships(overflow, &[id(2)]));

        // If a queued pending-release renderer crashes, the port closes cleanly
        // and notifies both `A` (peer) and the remaining holders/waiters.
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        let _ = router.arrived_at(B, &[id(2)]);
        let _ = router.release(B, id(2));
        for i in 0..4u64 {
            let hop = RendererId(100 + i);
            assert!(router.arrived_at(hop, &[id(2)]).is_empty());
            assert!(router.release(hop, id(2)).is_empty());
        }
        let mid = RendererId(102);
        let gone = plain(router.renderer_gone(mid));
        assert!(gone.contains(&closed(A, id(1))));
        assert!(gone.contains(&closed(B, id(2))));
        assert!(gone.contains(&closed(RendererId(100), id(2))));
        assert!(
            !gone
                .iter()
                .any(|a| matches!(a, Action::Closed(r, ..) if *r == mid))
        );
        assert!(!router.ports.contains_key(&id(2)));
    }

    #[test]
    fn post_and_release_done_reject_invalid_resizable_array_buffers_as_bad() {
        use protocol::renderer::{MAX_RESIZABLE_ARRAY_BUFFER_BYTES, TransferredArrayBuffer};

        let bad_len = TransferableMessage {
            array_buffers: vec![TransferredArrayBuffer {
                data: RelayBuffer::copy_from_slice(&[1, 2, 3, 4]),
                max_byte_length: Some(2),
            }],
            ..Default::default()
        };
        let bad_sum = TransferableMessage {
            array_buffers: vec![
                TransferredArrayBuffer {
                    data: RelayBuffer::default(),
                    max_byte_length: Some(MAX_RESIZABLE_ARRAY_BUFFER_BYTES),
                },
                TransferredArrayBuffer {
                    data: RelayBuffer::default(),
                    max_byte_length: Some(1),
                },
            ],
            ..Default::default()
        };

        let mut router = Router::default();
        // Rejected even before port lookup (closed/unknown port).
        assert_eq!(router.post(A, id(99), bad_len.clone()), [Action::Bad(A)]);
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert_eq!(router.post(A, id(1), bad_sum.clone()), [Action::Bad(A)]);
        let _ = router.arrived_at(B, &[id(2)]);
        let rel = router.release(B, id(2));
        let serial = match rel.as_slice() {
            [Action::Lane(A, p, None, s)] if *p == id(1) => *s,
            other => panic!("expected Lane teardown from A, got {other:?}"),
        };
        assert_eq!(
            unnumbered(router.lane_left(A, serial)),
            [released(B, id(2))]
        );
        assert_eq!(
            router.release_done(B, id(2), vec![bad_len]),
            [Action::Bad(B)]
        );
        assert_eq!(
            router.release_done(B, id(2), vec![bad_sum]),
            [Action::Bad(B)]
        );
        // Valid resizable message completes the release cleanly.
        let ok = TransferableMessage {
            array_buffers: vec![TransferredArrayBuffer {
                data: RelayBuffer::copy_from_slice(&[1, 2]),
                max_byte_length: Some(64),
            }],
            ..Default::default()
        };
        assert!(router.release_done(B, id(2), vec![ok]).is_empty());

        // Malformed ImageBitmap and out-of-range OffscreenCanvas are also Bad.
        let bad_bitmap = TransferableMessage {
            message: CloneableMessage {
                image_bitmaps: vec![protocol::renderer::TransferredImageBitmap {
                    width: 4,
                    height: 4,
                    premultiplied: true,
                    data: RelayBuffer::copy_from_slice(&[0; 8]),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let bad_canvas = TransferableMessage {
            offscreen_canvases: vec![protocol::renderer::TransferredOffscreenCanvas {
                width: protocol::renderer::MAX_OFFSCREEN_CANVAS_DIMENSION + 1,
                height: 1,
            }],
            ..Default::default()
        };
        assert_eq!(router.post(A, id(1), bad_bitmap), [Action::Bad(A)]);
        assert_eq!(router.post(A, id(1), bad_canvas), [Action::Bad(A)]);
    }

    #[test]
    fn queued_inline_blobs_count_toward_limit_and_clear_releases_leases() {
        use bytes::Bytes;

        use crate::storage_partition::{
            LiveRendererGate, ResolvedBlob, ResolvedBlobData, ResolvedBlobs,
        };

        let network = crate::NetworkContext::start(crate::NetworkContextParams::default()).unwrap();
        let blobs = ::blob_storage::BlobStorageContext::new(network.runtime_handle());
        let lease = blobs.register_bytes(Bytes::from_static(b"leased")).unwrap();
        let chunk = Bytes::from(vec![7u8; 64 * 1024]);
        let mut entries = vec![ResolvedBlob {
            size: 6,
            content_type: "text/plain".to_owned(),
            file: Some(protocol::blob::WireFileInfo {
                name: "a.txt".to_owned(),
                last_modified: 0,
            }),
            data: ResolvedBlobData::Lease {
                lease,
                offset: 0,
                len: 6,
            },
        }];
        for _ in 0..1024 {
            entries.push(ResolvedBlob {
                size: 64 * 1024,
                content_type: String::new(),
                file: None,
                data: ResolvedBlobData::Inline(chunk.clone()),
            });
        }
        let full = ResolvedBlobs::from_vec(entries).unwrap();
        // Their types and names, and the bytes they hold themselves, not a
        // lease's.
        assert_eq!(
            full.held_bytes(),
            "text/plain".len() + "a.txt".len() + PORT_QUEUE_LIMIT
        );
        let held = queued(&message("", &[]))
            + 1025 * std::mem::size_of::<protocol::blob::SerializedBlob>()
            + full.held_bytes();

        // Alone, it is taken past PORT_QUEUE_LIMIT.
        let mut router = Router::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(
            router
                .post_with_blobs(A, id(1), message("", &[]), Some(full))
                .is_empty()
        );
        assert_eq!(router.ports[&id(2)].queued, held);

        // One more blob after it trips the limit, and the queued lease is let go.
        let one_more = ResolvedBlobs::from_vec(vec![ResolvedBlob {
            size: 1,
            content_type: String::new(),
            file: None,
            data: ResolvedBlobData::Inline(Bytes::from_static(b"x")),
        }])
        .unwrap();
        assert_eq!(
            plain(router.post_with_blobs(A, id(1), message("", &[]), Some(one_more))),
            [Action::OverLimit(A), closed(A, id(2)), closed(A, id(1))]
        );
        assert_eq!(blobs.entry_count(), 0);

        // PortRouting::clear() drops queued leases during partition teardown.
        let gate = LiveRendererGate::default();
        let routing = PortRouting::new(blobs.clone(), gate);
        let leased = ResolvedBlobs::from_vec(vec![ResolvedBlob {
            size: 4,
            content_type: String::new(),
            file: None,
            data: ResolvedBlobData::Lease {
                lease: blobs.register_bytes(Bytes::from_static(b"hold")).unwrap(),
                offset: 0,
                len: 4,
            },
        }])
        .unwrap();
        assert!(routing.route(|r| r.export(A, id(4), id(3))));
        assert!(routing.route(|r| r.post_with_blobs(A, id(3), message("", &[]), Some(leased))));
        assert_eq!(blobs.entry_count(), 1);
        routing.clear();
        assert_eq!(blobs.entry_count(), 0);
    }

    #[test]
    fn retired_set_absorbs_until_ack_and_rejects_after_reclaim_or_forged_epoch() {
        let full = queued(&message("12345678", &[]));
        let mut router = Router::with_limits(full, 8 * full);
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.post(A, id(1), message("12345678", &[])).is_empty());
        let overflow = router.post(A, id(1), message("x", &[]));
        let [
            Action::OverLimit(A),
            Action::Closed(A, p_out, e1),
            Action::Closed(A, p_in, e2),
        ] = overflow.as_slice()
        else {
            panic!("expected OverLimit + two retired Closed actions, got {overflow:?}");
        };
        assert_eq!((*p_out, *p_in), (id(2), id(1)));
        assert!(*e1 > 0 && *e2 > *e1);

        // Before `AckPortEpoch`, in-flight ops from `A` naming the retired ends
        // are absorbed cleanly while reusing a retired ID in `export` is Bad.
        assert!(router.ships(A, &[id(2)]));
        assert!(router.post(A, id(1), message("late", &[])).is_empty());
        assert_eq!(unnumbered(router.release(A, id(1))), [released(A, id(1))]);
        assert!(router.release_done(A, id(1), Vec::new()).is_empty());
        assert!(router.close(A, id(1)).is_empty());
        assert_eq!(router.export(A, id(2), id(9)), [Action::Bad(A)]);
        assert_eq!(router.export(A, id(9), id(1)), [Action::Bad(A)]);

        // Forged future epoch on `A`, or non-zero epoch on untouched `B`, is Bad.
        assert_eq!(router.ack(A, *e2 + 1), [Action::Bad(A)]);
        assert_eq!(router.ack(B, 1), [Action::Bad(B)]);
        assert!(router.ack(B, 0).is_empty());

        // Valid `AckPortEpoch(e2)` reclaims both entries; any reuse afterwards is Bad.
        assert!(router.ack(A, *e2).is_empty());
        assert!(!router.ships(A, &[id(2)]));
        assert_eq!(
            router.post(A, id(1), message("after-ack", &[])),
            [Action::Bad(A)]
        );
        assert_eq!(router.release(A, id(1)), [Action::Bad(A)]);
        assert_eq!(router.release_done(A, id(1), Vec::new()), [Action::Bad(A)]);
        assert_eq!(router.close(A, id(1)), [Action::Bad(A)]);
    }

    #[test]
    fn retired_overflow_terminates_only_offending_renderer_not_innocent_peer() {
        let mut router = Router::default();
        let make_id = |n: u64, side: u8| {
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&n.to_le_bytes());
            bytes[8] = side;
            PortId(bytes)
        };
        // Fill B's `RetiredSet` to capacity via legitimate closures by peer A
        // while B never acknowledges any `PortClosed` epoch.
        let cap = protocol::retirement::MAX_RETIRED_ENTRIES as u64;
        for n in 0..=cap {
            let p_b = make_id(n, 1);
            let p_a = make_id(n, 2);
            assert!(router.export(A, p_b, p_a).is_empty());
            let _ = router.arrived_at(B, &[p_b]);
            let actions = router.close(A, p_a);
            assert!(
                !actions.iter().any(|a| matches!(a, Action::Bad(_))),
                "innocent peer A must never be terminated when B's retired set overflows"
            );
        }
        // B's next port operation or ack terminates B alone.
        assert!(!router.ships(B, &[]));
        assert_eq!(router.ack(B, 0), [Action::Bad(B)]);
        assert_eq!(router.close(B, make_id(0, 1)), [Action::Bad(B)]);
        assert_eq!(
            router.export(B, make_id(cap + 10, 1), make_id(cap + 10, 2)),
            [Action::Bad(B)]
        );
        // Innocent peer A can still export new ports normally.
        assert!(
            router
                .export(A, make_id(cap + 20, 1), make_id(cap + 20, 2))
                .is_empty()
        );
    }

    #[test]
    fn nested_port_release_done_accepts_released_carrier_and_previous_holder_and_rejects_dups_and_self()
     {
        // Case 1: `PortBridge::export(X)` drained an unread message carrying
        // nested port `N` and sent `ReleasePort(N)` before `ReleasePort(X)`.
        let mut router = pipe(); // X: 1 in A, 2 in B
        assert!(router.export(A, id(4), id(3)).is_empty());
        let _ = router.arrived_at(B, &[id(4)]); // N: 3 in A, 4 in B
        // B releases N first (making `N.carrier = Some(B), N.home = None`), then X.
        let _ = release(&mut router, B, id(4));
        let _ = release(&mut router, B, id(2));
        assert!(router.release_done(B, id(4), Vec::new()).is_empty());
        // Returning `[msg carrying N]` inside `PortReleaseDone(X)` must succeed.
        assert!(plain(router.release_done(B, id(2), vec![message("with-n", &[id(4)])])).is_empty());
        assert_eq!(
            plain(router.arrived_at(C, &[id(2)])),
            [sent(C, id(2), "with-n", &[id(4)])]
        );
        assert_eq!(router.ports[&id(4)].home, Some(C));

        // Case 2: previous holder `Q` still holds `N` (`N.held = Some(Q)`) when
        // `B` receives `N` inside `X` and immediately returns `X` via `PortReleaseDone`.
        const Q: RendererId = RendererId(10);
        let mut router = pipe(); // X: 1 in A, 2 in B
        assert!(router.export(A, id(6), id(5)).is_empty());
        let _ = router.arrived_at(Q, &[id(6)]); // N: 5 in A, 6 in Q
        let _ = release(&mut router, Q, id(6)); // Q holds N (`held = Some(Q)`)
        let _ = router.arrived_at(B, &[id(6)]); // N arrived at B while held by Q
        let _ = release(&mut router, B, id(2)); // B releases X
        assert!(plain(router.release_done(B, id(2), vec![message("held-n", &[id(6)])])).is_empty());
        assert_eq!(router.ports[&id(6)].held, Some(Q));
        // Deliver X to C, then Q finishes releasing N -> N's pending message flushes to C!
        assert_eq!(
            plain(router.arrived_at(C, &[id(2)])),
            [sent(C, id(2), "held-n", &[id(6)])]
        );
        assert_eq!(
            plain(router.release_done(Q, id(6), vec![message("from-q", &[])])),
            [sent(C, id(6), "from-q", &[])]
        );

        // Case 3: `N` arrived directly at `B` while `X` was releasing (so `A` was
        // told to write to `B`'s lane for `N.peer`). Returning `N` in
        // `PortReleaseDone(X)` revokes `A`'s lane to `B`.
        let mut router = pipe(); // X: 1 in A, 2 in B
        assert!(router.export(A, id(8), id(7)).is_empty());
        let rel_x = router.release(B, id(2));
        let serial = match rel_x.as_slice() {
            [Action::Lane(A, _, None, s)] => *s,
            other => panic!("expected lane teardown, got {other:?}"),
        };
        // A sends N inside X while A hasn't left lane -> N arrives at B and A gets a lane to B.
        let arrived_actions = router.post(A, id(1), message("in-flight-n", &[id(8)]));
        assert!(
            arrived_actions
                .iter()
                .any(|a| matches!(a, Action::Lane(A, p, Some(B), _) if *p == id(7)))
        );
        let _ = router.lane_left(A, serial);
        let done_actions = router.release_done(B, id(2), vec![message("in-flight-n", &[id(8)])]);
        assert!(
            done_actions
                .iter()
                .any(|a| matches!(a, Action::Lane(A, p, None, _) if *p == id(7))),
            "returning a nested port whose peer had a lane to B must revoke that lane: {done_actions:?}"
        );

        // Case 4: security rejections (duplicate nested port, self-nesting, forged ID).
        let mut router = pipe();
        assert!(router.export(A, id(10), id(9)).is_empty());
        let _ = router.arrived_at(B, &[id(10)]);
        let _ = release(&mut router, B, id(2));
        // Duplicate nested port
        assert_eq!(
            router.release_done(B, id(2), vec![message("dup", &[id(10), id(10)])]),
            [Action::Bad(B)]
        );
        // Self-nesting (`port` inside its own `PortReleaseDone`)
        assert_eq!(
            router.release_done(B, id(2), vec![message("self", &[id(2)])]),
            [Action::Bad(B)]
        );
        // Unknown forged nested port
        assert_eq!(
            router.release_done(B, id(2), vec![message("forged", &[id(99)])]),
            [Action::Bad(B)]
        );
    }

    #[test]
    fn port_routing_claim_checked_ignores_already_gone_renderer_and_prevents_double_ship() {
        let routing = PortRouting::default();
        let (a_sender, _a_comp, _a_rx) = renderer::channel();
        routing.renderer_started(A, a_sender, Arc::default());
        assert!(routing.route(|r| r.export(A, id(2), id(1))));
        assert!(routing.route(|r| r.export(A, id(4), id(3))));

        // Double-shipping `id(4)` in two queued `PostPortMessage`s is rejected
        // because the first `post` clears `id(4).carrier`.
        assert!(routing.route(|r| r.post(A, id(1), message("ship-once", &[id(4)]))));
        assert!(!routing.route(|r| r.post(A, id(1), message("ship-twice", &[id(4)]))));

        // Simulate IO-thread `renderer_gone(A)` arriving before a stale
        // UI-thread `RouteMessageEvent` carrying `id(2)`: must return
        // `RendererGone` (not `Bad`) until UI calls `forget_gone_renderer(A)`.
        routing.renderer_gone(A);
        assert_eq!(
            routing.claim_checked(A, &[id(2)]),
            ClaimResult::RendererGone
        );
        routing.forget_gone_renderer(A);
        assert_eq!(routing.claim_checked(A, &[id(2)]), ClaimResult::Bad);
    }
}
