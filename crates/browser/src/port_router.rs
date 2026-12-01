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

use std::collections::{HashMap, VecDeque};

use protocol::PortId;
use protocol::renderer::{RendererMsg, TransferableMessage};

use crate::RendererId;

/// What one port's messages may hold of the browser's memory while they
/// wait for it to arrive somewhere.
pub(crate) const PORT_QUEUE_LIMIT: usize = 64 << 20;
/// What one renderer's messages may hold of it, over every port they wait
/// for: many ports don't get past the first limit.
pub(crate) const SENDER_QUEUE_LIMIT: usize = 256 << 20;

/// What a call asks of its caller.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// A message for the end with the renderer (`RendererMsg::PortMessage`).
    Message(RendererId, PortId, TransferableMessage),
    /// The end with the renderer has no other end any more (`PortClosed`).
    Closed(RendererId, PortId),
    /// The renderer gets no more of the end it gives back (`PortReleased`).
    Released(RendererId, PortId),
    /// The renderer asked what it may not: it is ended.
    Bad(RendererId),
    /// The renderer's messages filled a pipe nobody reads, which is
    /// closed: its console is told.
    OverLimit(RendererId),
}

/// A message that waits, and whose memory it counts as.
struct Queued {
    message: TransferableMessage,
    sender: RendererId,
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
    /// The end it is entangled with is closed: told as it arrives.
    peer_gone: bool,
    queue: VecDeque<Queued>,
    queued: usize,
}

impl Port {
    fn new(peer: PortId) -> Self {
        Self {
            peer,
            home: None,
            carrier: None,
            held: None,
            peer_gone: false,
            queue: VecDeque::new(),
            queued: 0,
        }
    }

    /// Whether `renderer` has anything of it.
    fn concerns(&self, renderer: RendererId) -> bool {
        self.home == Some(renderer) || self.carrier == Some(renderer) || self.held == Some(renderer)
    }
}

pub(crate) struct PortRouter {
    ports: HashMap<PortId, Port>,
    /// What each renderer's waiting messages hold.
    queued_by: HashMap<RendererId, usize>,
    /// `PORT_QUEUE_LIMIT` and `SENDER_QUEUE_LIMIT` (less in a test).
    port_limit: usize,
    sender_limit: usize,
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
        }
    }

    /// `ExportPort`: `renderer` made a pipe's ends the router's, `peer`
    /// staying with it and `port` leaving in its next message.
    pub(crate) fn export(
        &mut self,
        renderer: RendererId,
        port: PortId,
        peer: PortId,
    ) -> Vec<Action> {
        if port == peer || self.ports.contains_key(&port) || self.ports.contains_key(&peer) {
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
    /// carrier), and none twice.
    pub(crate) fn ships(&self, renderer: RendererId, ports: &[PortId]) -> bool {
        ports.iter().enumerate().all(|(at, id)| {
            self.ports
                .get(id)
                .is_some_and(|port| port.carrier == Some(renderer))
                && !ports.iter().take(at).any(|before| before == id)
        })
    }

    /// `PostPortMessage`: `renderer` posted `message` through `from`.
    pub(crate) fn post(
        &mut self,
        renderer: RendererId,
        from: PortId,
        message: TransferableMessage,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(port) = self.ports.get(&from) else {
            // Closed since (the other end's renderer went): it hasn't
            // heard yet. What the message ships goes with it.
            if !self.ships(renderer, &message.ports) {
                return vec![Action::Bad(renderer)];
            }
            self.close_all(&message.ports, &mut actions);
            return actions;
        };
        // One it is giving back isn't with it any more.
        if port.home != Some(renderer) || !self.ships(renderer, &message.ports) {
            return vec![Action::Bad(renderer)];
        }
        let to = port.peer;
        self.deliver(to, message, renderer, &mut actions);
        actions
    }

    /// `message` for the end `to`: sent to the renderer it is with, kept
    /// while it is with none, dropped if it is closed.
    fn deliver(
        &mut self,
        to: PortId,
        message: TransferableMessage,
        sender: RendererId,
        actions: &mut Vec<Action>,
    ) {
        let Some(port) = self.ports.get_mut(&to) else {
            self.close_all(&message.ports, actions);
            return;
        };
        if let Some(home) = port.home.filter(|_| port.held.is_none()) {
            let shipped = message.ports.clone();
            actions.push(Action::Message(home, to, message));
            self.arrived(home, &shipped, actions);
            return;
        }
        let size = message.size();
        let by_sender = self.queued_by.get(&sender).copied().unwrap_or(0);
        if port.queued.saturating_add(size) > self.port_limit
            || by_sender.saturating_add(size) > self.sender_limit
        {
            // A pipe filling with what nobody takes: over, both ends.
            let peer = port.peer;
            actions.push(Action::OverLimit(sender));
            self.close_all(&message.ports, actions);
            self.close_end(to, actions);
            self.close_end(peer, actions);
            return;
        }
        port.queued = port.queued.saturating_add(size);
        port.queue.push_back(Queued { message, sender });
        self.queued_by
            .insert(sender, by_sender.saturating_add(size));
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
                // Closed on its way: the renderer made an end for it as
                // the message came, which hears so.
                actions.push(Action::Closed(renderer, id));
                continue;
            };
            port.home = Some(renderer);
            port.carrier = None;
            if port.held.is_none() {
                self.flush(id, actions);
            }
        }
    }

    /// What waits for the end `id`, now with a renderer that takes it:
    /// sent, in order; then that the other end is closed, if it is.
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
        for Queued { message, sender } in queue {
            self.unqueue(sender, message.size());
            let shipped = message.ports.clone();
            actions.push(Action::Message(home, id, message));
            self.arrived(home, &shipped, actions);
        }
        if peer_gone {
            actions.push(Action::Closed(home, id));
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
        self.close_all(ports, &mut actions);
        actions
    }

    /// `ReleasePort`: `renderer` ships the end `port`, which is with it,
    /// in its next message.
    pub(crate) fn release(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
        let Some(found) = self.ports.get_mut(&port) else {
            // Closed since: nothing comes for it, and what it gives back
            // is dropped.
            return vec![Action::Released(renderer, port)];
        };
        if found.home != Some(renderer) || found.held.is_some() {
            return vec![Action::Bad(renderer)];
        }
        found.home = None;
        found.carrier = Some(renderer);
        found.held = Some(renderer);
        vec![Action::Released(renderer, port)]
    }

    /// `PortReleaseDone`: what reached `renderer` for `port` and no script
    /// took, in order: before whatever came since.
    pub(crate) fn release_done(
        &mut self,
        renderer: RendererId,
        port: PortId,
        pending: Vec<TransferableMessage>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        // The ports those shipped were this renderer's: on their way
        // again, with their messages.
        let shipped: Vec<PortId> = pending
            .iter()
            .flat_map(|message| message.ports.iter().copied())
            .collect();
        let owned = shipped.iter().all(|id| {
            self.ports
                .get(id)
                .is_none_or(|found| found.home == Some(renderer) && found.held.is_none())
        });
        let Some(found) = self.ports.get_mut(&port) else {
            if !owned {
                return vec![Action::Bad(renderer)];
            }
            self.close_all(&shipped, &mut actions);
            return actions;
        };
        if found.held != Some(renderer) || !owned {
            return vec![Action::Bad(renderer)];
        }
        found.held = None;
        let mut size = 0usize;
        for message in pending.into_iter().rev() {
            size = size.saturating_add(message.size());
            found.queue.push_front(Queued {
                message,
                sender: renderer,
            });
        }
        found.queued = found.queued.saturating_add(size);
        if size > 0 {
            let by_sender = self.queued_by.get(&renderer).copied().unwrap_or(0);
            self.queued_by
                .insert(renderer, by_sender.saturating_add(size));
        }
        for id in &shipped {
            if let Some(nested) = self.ports.get_mut(id) {
                nested.home = None;
                nested.carrier = None;
            }
        }
        self.flush(port, &mut actions);
        actions
    }

    /// `ClosePort`: `renderer` closed the end `port`.
    pub(crate) fn close(&mut self, renderer: RendererId, port: PortId) -> Vec<Action> {
        let Some(found) = self.ports.get(&port) else {
            return Vec::new();
        };
        if !found.concerns(renderer) {
            return vec![Action::Bad(renderer)];
        }
        let mut actions = Vec::new();
        self.close_end(port, &mut actions);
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
        self.close_all(&ports, &mut actions);
        // Nothing is sent to one that is gone.
        actions.retain(|action| {
            !matches!(
                action,
                Action::Message(to, ..) | Action::Closed(to, _) | Action::Released(to, _)
                    if *to == renderer
            )
        });
        actions
    }

    fn close_all(&mut self, ports: &[PortId], actions: &mut Vec<Action>) {
        for &id in ports {
            self.close_end(id, actions);
        }
    }

    /// The end `id` is closed: what waited for it is dropped (with what
    /// those messages shipped), and the other end hears, now or as it
    /// arrives.
    fn close_end(&mut self, id: PortId, actions: &mut Vec<Action>) {
        let Some(port) = self.ports.remove(&id) else {
            return;
        };
        for Queued { message, sender } in port.queue {
            self.unqueue(sender, message.size());
            self.close_all(&message.ports, actions);
        }
        let Some(peer) = self.ports.get_mut(&port.peer) else {
            return;
        };
        peer.peer_gone = true;
        if let Some(home) = peer.home.filter(|_| peer.held.is_none()) {
            actions.push(Action::Closed(home, port.peer));
        }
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
    /// The way to each renderer that is running.
    renderers: HashMap<RendererId, renderer::RendererSender>,
}

impl PortRouting {
    /// `renderer` is running, reached by `to_renderer`.
    pub(crate) fn renderer_started(
        &self,
        renderer: RendererId,
        to_renderer: renderer::RendererSender,
    ) {
        self.lock().renderers.insert(renderer, to_renderer);
    }

    /// `renderer` is gone: its ports are closed.
    pub(crate) fn renderer_gone(&self, renderer: RendererId) {
        let mut routing = self.lock();
        routing.renderers.remove(&renderer);
        let actions = routing.router.renderer_gone(renderer);
        routing.act(actions);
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

    /// Whether `renderer` may ship `ports` in a message (`PortRouter::ships`).
    pub(crate) fn ships(&self, renderer: RendererId, ports: &[PortId]) -> bool {
        self.lock().router.ships(renderer, ports)
    }
}

impl Routing {
    fn send(&self, to: RendererId, msg: RendererMsg) {
        // One gone since: its ports are being closed.
        if let Some(to_renderer) = self.renderers.get(&to) {
            let _ = to_renderer.send(None, msg);
        }
    }

    fn act(&self, actions: Vec<Action>) -> bool {
        let mut fine = true;
        for action in actions {
            match action {
                Action::Message(to, port, message) => {
                    self.send(to, RendererMsg::PortMessage { to: port, message });
                }
                Action::Closed(to, port) => self.send(to, RendererMsg::PortClosed { port }),
                Action::Released(to, port) => self.send(to, RendererMsg::PortReleased { port }),
                Action::Bad(_) => fine = false,
                Action::OverLimit(renderer) => {
                    tracing::warn!(
                        ?renderer,
                        "a message port's messages waited past the limit: the pipe is closed"
                    );
                }
            }
        }
        fine
    }
}

#[cfg(test)]
mod tests {
    use protocol::BigBuffer;

    use super::*;

    const A: RendererId = RendererId(1);
    const B: RendererId = RendererId(2);
    const C: RendererId = RendererId(3);

    fn id(byte: u8) -> PortId {
        PortId([byte; 16])
    }

    fn message(text: &str, ports: &[PortId]) -> TransferableMessage {
        TransferableMessage {
            data: BigBuffer::copy_from_slice(text.as_bytes()),
            array_buffers: Vec::new(),
            ports: ports.to_vec(),
            locked_to_agent_cluster: false,
        }
    }

    fn sent(to: RendererId, port: PortId, text: &str, ports: &[PortId]) -> Action {
        Action::Message(to, port, message(text, ports))
    }

    /// A pipe `A` made, one end with it (`1`) and the other (`2`) with `B`.
    fn pipe() -> PortRouter {
        let mut router = PortRouter::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.ships(A, &[id(2)]));
        assert!(router.arrived_at(B, &[id(2)]).is_empty());
        router
    }

    #[test]
    fn a_message_goes_to_the_renderer_the_other_end_is_with() {
        let mut router = pipe();
        assert_eq!(
            router.post(A, id(1), message("to b", &[])),
            [sent(B, id(2), "to b", &[])]
        );
        assert_eq!(
            router.post(B, id(2), message("to a", &[])),
            [sent(A, id(1), "to a", &[])]
        );
    }

    #[test]
    fn what_is_posted_to_an_end_on_its_way_waits_for_it_in_order() {
        let mut router = PortRouter::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.post(A, id(1), message("one", &[])).is_empty());
        assert!(router.post(A, id(1), message("two", &[])).is_empty());
        assert_eq!(
            router.arrived_at(B, &[id(2)]),
            [sent(B, id(2), "one", &[]), sent(B, id(2), "two", &[])]
        );
        // Nothing waits twice.
        assert_eq!(
            router.post(A, id(1), message("three", &[])),
            [sent(B, id(2), "three", &[])]
        );
        assert!(router.queued_by.is_empty());
    }

    #[test]
    fn a_renderer_acts_only_on_the_ends_it_has() {
        let mut router = pipe();
        // An id the router has already.
        assert_eq!(router.export(B, id(1), id(9)), [Action::Bad(B)]);
        assert_eq!(router.export(B, id(9), id(2)), [Action::Bad(B)]);
        assert_eq!(router.export(B, id(9), id(9)), [Action::Bad(B)]);
        // Another's end.
        assert_eq!(router.post(B, id(1), message("x", &[])), [Action::Bad(B)]);
        assert_eq!(router.release(B, id(1)), [Action::Bad(B)]);
        assert_eq!(router.close(C, id(1)), [Action::Bad(C)]);
        assert_eq!(router.release_done(B, id(2), Vec::new()), [Action::Bad(B)]);
        // One another renderer is giving back.
        let _ = router.release(A, id(1));
        assert_eq!(router.release_done(B, id(1), Vec::new()), [Action::Bad(B)]);
        assert!(router.release_done(A, id(1), Vec::new()).is_empty());
        assert!(router.arrived_at(A, &[id(1)]).is_empty());
        // A port that isn't on its way, or is another's to ship, or twice.
        assert!(!router.ships(A, &[id(1)]));
        assert_eq!(
            router.post(A, id(1), message("x", &[id(2)])),
            [Action::Bad(A)]
        );
        assert!(router.export(B, id(4), id(3)).is_empty());
        assert!(!router.ships(A, &[id(4)]));
        assert!(!router.ships(B, &[id(4), id(4)]));
        assert!(router.ships(B, &[id(4)]));
        // One the router has never heard of is nobody's: nothing happens.
        assert!(router.close(C, id(7)).is_empty());
    }

    #[test]
    fn a_port_shipped_through_a_port_is_its_receivers() {
        let mut router = pipe();
        assert!(router.export(A, id(4), id(3)).is_empty());
        // Posted to the new one before it left, and as it travels.
        assert!(router.post(A, id(3), message("early", &[])).is_empty());
        assert_eq!(
            router.post(A, id(1), message("carrier", &[id(4)])),
            [
                sent(B, id(2), "carrier", &[id(4)]),
                sent(B, id(4), "early", &[]),
            ]
        );
        assert_eq!(
            router.post(B, id(4), message("back", &[])),
            [sent(A, id(3), "back", &[])]
        );
    }

    #[test]
    fn an_end_that_moves_takes_what_reached_its_renderer_and_what_came_since() {
        let mut router = pipe();
        // `B` gives its end back, to ship it to `C` through another pipe.
        assert!(router.export(B, id(6), id(5)).is_empty());
        assert!(router.arrived_at(C, &[id(6)]).is_empty());
        assert_eq!(router.release(B, id(2)), [Action::Released(B, id(2))]);
        // Posted meanwhile: kept. The end reaches `C` before `B` is done:
        // still kept.
        assert!(router.post(A, id(1), message("after", &[])).is_empty());
        assert_eq!(
            router.post(B, id(5), message("carrier", &[id(2)])),
            [sent(C, id(6), "carrier", &[id(2)])]
        );
        assert!(router.post(A, id(1), message("later", &[])).is_empty());
        // `B` no longer has it.
        assert_eq!(router.post(B, id(2), message("x", &[])), [Action::Bad(B)]);
        let mut router = pipe_moving_to_c();
        assert_eq!(
            router.release_done(B, id(2), vec![message("reached b", &[])]),
            [
                sent(C, id(2), "reached b", &[]),
                sent(C, id(2), "after", &[]),
                sent(C, id(2), "later", &[]),
            ]
        );
        assert_eq!(
            router.post(C, id(2), message("from c", &[])),
            [sent(A, id(1), "from c", &[])]
        );
        assert!(router.queued_by.is_empty());
    }

    /// `pipe`, its second end released by `B` and shipped to `C`, with two
    /// messages posted to it since.
    fn pipe_moving_to_c() -> PortRouter {
        let mut router = pipe();
        assert!(router.export(B, id(6), id(5)).is_empty());
        assert!(router.arrived_at(C, &[id(6)]).is_empty());
        let _ = router.release(B, id(2));
        assert!(router.post(A, id(1), message("after", &[])).is_empty());
        let _ = router.post(B, id(5), message("carrier", &[id(2)]));
        assert!(router.post(A, id(1), message("later", &[])).is_empty());
        router
    }

    #[test]
    fn an_end_given_back_before_it_arrives_waits_for_where_it_goes() {
        let mut router = pipe();
        let _ = router.release(B, id(2));
        assert!(router.post(A, id(1), message("after", &[])).is_empty());
        // Done before its carrier is delivered: nothing to send yet.
        assert!(
            router
                .release_done(B, id(2), vec![message("reached b", &[])])
                .is_empty()
        );
        assert!(router.ships(B, &[id(2)]));
        assert_eq!(
            router.arrived_at(C, &[id(2)]),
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
        assert!(router.export(A, id(4), id(3)).is_empty());
        let _ = router.post(A, id(1), message("carrier", &[id(4)]));
        let _ = router.release(B, id(2));
        assert!(
            router
                .release_done(B, id(2), vec![message("carrier", &[id(4)])])
                .is_empty()
        );
        // Posted to the nested port while it has no renderer: kept.
        assert!(router.post(A, id(3), message("nested", &[])).is_empty());
        assert_eq!(
            router.arrived_at(C, &[id(2)]),
            [
                sent(C, id(2), "carrier", &[id(4)]),
                sent(C, id(4), "nested", &[]),
            ]
        );
        // What `B` gives back ships only ports that were its own.
        let mut router = pipe();
        let _ = router.release(B, id(2));
        assert_eq!(
            router.release_done(B, id(2), vec![message("x", &[id(1)])]),
            [Action::Bad(B)]
        );
    }

    #[test]
    fn a_closed_end_tells_the_other_and_takes_its_messages_with_it() {
        let mut router = pipe();
        assert_eq!(router.close(B, id(2)), [Action::Closed(A, id(1))]);
        // `A` hasn't heard yet: what it posts is dropped, with the port it
        // ships, whose other end hears.
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert_eq!(
            router.post(A, id(1), message("late", &[id(4)])),
            [Action::Closed(A, id(3))]
        );
        assert!(router.close(A, id(1)).is_empty());
        assert!(router.close(A, id(3)).is_empty());
        assert_eq!(router.len(), 0);
        // An end closed with a message waiting for it that ships a port:
        // that port is closed too, and its other end hears.
        let mut router = PortRouter::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.export(A, id(4), id(3)).is_empty());
        assert!(
            router
                .post(A, id(1), message("carrier", &[id(4)]))
                .is_empty()
        );
        let mut actions = router.dropped(&[id(2)]);
        actions.sort_by_key(|action| format!("{action:?}"));
        assert_eq!(
            actions,
            [Action::Closed(A, id(1)), Action::Closed(A, id(3))]
        );
        assert_eq!(router.len(), 2);
    }

    #[test]
    fn an_end_closed_on_its_way_is_closed_to_who_receives_it() {
        let mut router = PortRouter::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        // The other end closes while this one travels: told as it arrives,
        // after what was posted.
        assert!(router.post(A, id(1), message("last", &[])).is_empty());
        assert!(router.close(A, id(1)).is_empty());
        assert_eq!(
            router.arrived_at(B, &[id(2)]),
            [sent(B, id(2), "last", &[]), Action::Closed(B, id(2)),]
        );
        // The message that shipped it went nowhere: the end that stayed
        // hears.
        let mut router = PortRouter::default();
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert_eq!(router.dropped(&[id(2)]), [Action::Closed(A, id(1))]);
        // An end that was closed before its message arrived.
        assert_eq!(router.arrived_at(B, &[id(2)]), [Action::Closed(B, id(2))]);
    }

    #[test]
    fn a_renderer_that_goes_closes_every_end_it_had() {
        let mut router = pipe();
        // One it had, one it was shipping, one it was giving back.
        assert!(router.export(B, id(4), id(3)).is_empty());
        assert!(router.export(A, id(6), id(5)).is_empty());
        assert!(router.arrived_at(B, &[id(6)]).is_empty());
        let _ = router.release(B, id(6));
        assert!(router.post(A, id(5), message("kept", &[])).is_empty());
        let mut actions = router.renderer_gone(B);
        actions.sort_by_key(|action| format!("{action:?}"));
        assert_eq!(
            actions,
            [Action::Closed(A, id(1)), Action::Closed(A, id(5)),]
        );
        assert!(router.queued_by.is_empty());
        assert_eq!(router.len(), 2);
    }

    #[test]
    fn a_pipe_filled_with_what_nobody_takes_is_closed() {
        const PORT: usize = 64;
        const SENDER: usize = 256;
        let big = |size: usize| TransferableMessage {
            data: BigBuffer::copy_from_slice(&vec![0; size / 2]),
            array_buffers: vec![BigBuffer::copy_from_slice(&vec![0; size - size / 2])],
            ports: Vec::new(),
            locked_to_agent_cluster: false,
        };
        let mut router = PortRouter::with_limits(PORT, SENDER);
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.post(A, id(1), big(PORT)).is_empty());
        assert_eq!(router.queued_by.get(&A), Some(&PORT));
        assert_eq!(
            router.post(A, id(1), big(1)),
            [Action::OverLimit(A), Action::Closed(A, id(1)),]
        );
        assert!(router.queued_by.is_empty());
        // What is taken no longer counts.
        let mut router = PortRouter::with_limits(PORT, SENDER);
        assert!(router.export(A, id(2), id(1)).is_empty());
        assert!(router.post(A, id(1), big(PORT)).is_empty());
        assert_eq!(router.arrived_at(B, &[id(2)]).len(), 1);
        assert!(router.queued_by.is_empty());
        // Every port of one renderer's together.
        let mut router = PortRouter::with_limits(PORT, SENDER);
        for at in 0..u8::try_from(SENDER / PORT).unwrap() {
            assert!(router.export(A, id(at * 2 + 1), id(at * 2 + 2)).is_empty());
            assert!(router.post(A, id(at * 2 + 2), big(PORT)).is_empty());
        }
        assert!(router.export(A, id(201), id(202)).is_empty());
        assert_eq!(
            router.post(A, id(202), big(1)),
            [Action::OverLimit(A), Action::Closed(A, id(202)),]
        );
        // The limits a browser runs with.
        let router = PortRouter::default();
        assert_eq!(
            (router.port_limit, router.sender_limit),
            (64 << 20, 256 << 20)
        );
    }
}
