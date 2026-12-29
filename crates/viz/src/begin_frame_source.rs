//! `BeginFrameSource`: who gets `BeginFrame`s, and when the next may go out
//! (cc's `BeginFrameSource` with Viz's `CompositorFrameSinkSupport` side
//! of it).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use ipc::TimeTicks;
use protocol::viz::{
    BeginFrameArgs, CompositorFrameSinkMsg, DEFAULT_BEGIN_FRAME_INTERVAL_MS, FrameSinkId,
};
use viz_platform::DEFAULT_VSYNC_INTERVAL;

/// Delivers a `BeginFrame` to one client: Viz wires it to the client's end
/// (`FrameSinkClient`, `OnBeginFrame`), which the browser made for the
/// renderer's compositor thread, so Viz needs no renderer types.
pub type BeginFrameClient = Box<dyn FnMut(BeginFrameArgs) + Send>;

struct Client {
    send: BeginFrameClient,
    /// It asked for `BeginFrame`s (`SetNeedsBeginFrame(true)`).
    needs: bool,
    /// It got one and hasn't answered yet (with a frame or
    /// `DidNotProduceFrame`): it gets no other until it does.
    pending: Option<Pending>,
    /// Its last frame waits for what it draws to be drawn
    /// ([`BeginFrameSource::set_awaiting_images`]): it gets no `BeginFrame` till
    /// that is shown, as the frame it would make takes the place of that one, and
    /// waits in its turn.
    awaits_images: bool,
}

impl Client {
    fn wants_begin_frame(&self) -> bool {
        self.needs && self.pending.is_none() && !self.awaits_images
    }
}

/// A `BeginFrame` a client hasn't answered.
#[derive(Clone, Copy)]
struct Pending {
    sent: Instant,
    /// The `BeginFrame`'s number.
    sequence: u64,
    /// It has been told of as unanswered ([`BeginFrameSource::take_unanswered`]).
    told: bool,
}

/// The clients that may ask for `BeginFrame`s. What paces them is up to
/// the owner: a window sends one per display frame, headless and tests
/// send the next as soon as every client has answered, on a clock of their
/// own.
#[derive(Default)]
pub struct BeginFrameSource {
    clients: HashMap<FrameSinkId, Client>,
    /// The next `BeginFrame`'s number, from 0: one a frame, a `u64` lasts.
    sequence: SequenceNumber<u64>,
}

impl BeginFrameSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// `sink` may ask for `BeginFrame`s; they go to `send`.
    pub fn add_client(&mut self, sink: FrameSinkId, send: BeginFrameClient) {
        self.clients.insert(
            sink,
            Client {
                send,
                needs: false,
                pending: None,
                awaits_images: false,
            },
        );
    }

    /// Which clients' frames wait for images that are yet to be drawn, as `awaits`
    /// says.
    pub(crate) fn set_awaiting_images(&mut self, awaits: impl Fn(FrameSinkId) -> bool) {
        for (&sink, client) in &mut self.clients {
            client.awaits_images = awaits(sink);
        }
    }

    /// `sink` has gone: it gets no more `BeginFrame`s, and an answer it
    /// owed holds up no other.
    pub fn remove_client(&mut self, sink: FrameSinkId) {
        self.clients.remove(&sink);
    }

    /// What `sink` sent Viz: whether it wants `BeginFrame`s, or its answer
    /// to the last one. Messages from other sinks are ignored.
    pub fn did_receive(&mut self, sink: FrameSinkId, msg: &CompositorFrameSinkMsg) {
        let Some(client) = self.clients.get_mut(&sink) else {
            return;
        };
        match msg {
            CompositorFrameSinkMsg::SetNeedsBeginFrame(needs) => client.needs = *needs,
            CompositorFrameSinkMsg::SubmitCompositorFrame { .. }
            | CompositorFrameSinkMsg::DidNotProduceFrame => {
                client.pending = None;
            }
            CompositorFrameSinkMsg::CreateSharedImage { .. }
            | CompositorFrameSinkMsg::CreateDecodedImage { .. }
            | CompositorFrameSinkMsg::CreateWebGlImage { .. }
            | CompositorFrameSinkMsg::DestroySharedImage { .. }
            | CompositorFrameSinkMsg::SetVideoFrames { .. }
            | CompositorFrameSinkMsg::RemoveVideo { .. } => {}
        }
    }

    /// Whether some client wants a `BeginFrame` and has answered the last.
    pub fn wants_begin_frame(&self) -> bool {
        self.clients.values().any(Client::wants_begin_frame)
    }

    /// Whether any client currently has `SetNeedsBeginFrame(true)`, even if it
    /// is still answering the previous `BeginFrame`. Used to keep hardware
    /// VSync steady across continuous animations without per-frame start/stop
    /// churn.
    pub fn has_clients_needing_begin_frame(&self) -> bool {
        self.clients.values().any(|c| c.needs)
    }

    /// Whether a client is still working on a `BeginFrame`.
    pub fn is_pending(&self) -> bool {
        self.clients.values().any(|c| c.pending.is_some())
    }

    /// Whether a client is still working on the last `BeginFrame` sent, not
    /// one before it: one that is behind by more isn't waited for. Or what a
    /// client's frame shows is still being drawn.
    pub(crate) fn is_last_pending(&self) -> bool {
        self.clients.values().any(|c| {
            c.awaits_images
                || c.pending.is_some_and(|pending| {
                    pending.sequence.checked_add(1) == Some(self.sequence.peek())
                })
        })
    }

    /// When a client's `BeginFrame` not yet told of will have gone
    /// unanswered for `limit`: the soonest, for the owner to wake then.
    pub fn next_unanswered(&self, limit: Duration) -> Option<Instant> {
        self.clients
            .values()
            .filter_map(|c| c.pending.filter(|pending| !pending.told))
            .filter_map(|pending| pending.sent.checked_add(limit))
            .min()
    }

    /// The clients whose `BeginFrame` has gone unanswered for `limit` by
    /// `now`, and for how long, each once a `BeginFrame`: only that client
    /// waits on it (the others get theirs), and sending it another would
    /// only queue one more behind a compositor that isn't reading.
    pub fn take_unanswered(
        &mut self,
        now: Instant,
        limit: Duration,
    ) -> Vec<(FrameSinkId, Duration)> {
        let mut unanswered = Vec::new();
        for (sink, client) in &mut self.clients {
            let Some(pending) = client.pending.as_mut() else {
                continue;
            };
            let waited = now.saturating_duration_since(pending.sent);
            if !pending.told && waited >= limit {
                pending.told = true;
                unanswered.push((*sink, waited));
            }
        }
        unanswered
    }

    /// Sends a `BeginFrame` for `frame_time` (ms) at the default 60 Hz
    /// interval, which is seen that long from now, to every client that
    /// wants one and has answered the last. Returns how many got it.
    pub fn issue(&mut self, frame_time: f64) -> usize {
        let now = TimeTicks::now();
        let seen_at = now.checked_add(DEFAULT_VSYNC_INTERVAL).unwrap_or(now);
        self.issue_seen_at(frame_time, DEFAULT_BEGIN_FRAME_INTERVAL_MS, seen_at)
    }

    /// Sends a `BeginFrame` for `frame_time` (ms) carrying the display's
    /// nominal `interval_ms`, and its refresh at which the frame is seen, to
    /// every client that wants one and has answered the last. Returns how
    /// many got it.
    pub fn issue_seen_at(
        &mut self,
        frame_time: f64,
        interval_ms: f64,
        seen_at: TimeTicks,
    ) -> usize {
        let args = BeginFrameArgs {
            sequence: self.sequence.peek(),
            frame_time,
            interval_ms,
            seen_at,
        };
        let now = Instant::now();
        let mut sent: usize = 0;
        for client in self
            .clients
            .values_mut()
            .filter(|client| client.wants_begin_frame())
        {
            (client.send)(args);
            client.pending = Some(Pending {
                sent: now,
                sequence: args.sequence,
                told: false,
            });
            sent = sent.saturating_add(1);
        }
        if sent > 0 {
            self.sequence.get_next();
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use crossbeam_channel::unbounded;

    use super::*;

    fn sink(id: u32) -> FrameSinkId {
        FrameSinkId {
            client_id: id,
            sink_id: 1,
        }
    }

    #[test]
    fn begin_frames_go_to_clients_that_ask_once_they_have_answered() {
        let (tx, rx) = unbounded();
        let mut source = BeginFrameSource::new();
        source.add_client(sink(1), Box::new(move |args| tx.send(args).unwrap()));
        assert!(!source.wants_begin_frame(), "nobody asked");
        assert!(!source.is_last_pending());

        source.did_receive(sink(1), &CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        assert!(source.wants_begin_frame());
        let interval_on = || TimeTicks::now().checked_add(DEFAULT_VSYNC_INTERVAL);
        let before = interval_on().unwrap();
        assert_eq!(source.issue(0.0), 1);
        let first = rx.try_recv().unwrap();
        assert_eq!(first.sequence, 0);
        assert!((before..=interval_on().unwrap()).contains(&first.seen_at));
        assert!(!source.wants_begin_frame(), "the first is unanswered");
        assert_eq!(source.issue(16.0), 0);

        source.did_receive(sink(1), &CompositorFrameSinkMsg::DidNotProduceFrame);
        let seen_at = before;
        assert_eq!(source.issue_seen_at(16.0, 8.0, seen_at), 1);
        assert_eq!(
            rx.try_recv().unwrap(),
            BeginFrameArgs {
                sequence: 1,
                frame_time: 16.0,
                interval_ms: 8.0,
                seen_at,
            }
        );

        source.did_receive(sink(1), &CompositorFrameSinkMsg::SetNeedsBeginFrame(false));
        source.did_receive(sink(1), &CompositorFrameSinkMsg::DidNotProduceFrame);
        assert!(!source.wants_begin_frame(), "it stopped asking");
        // Another sink's messages change nothing.
        source.did_receive(sink(2), &CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        assert!(!source.wants_begin_frame());
    }

    /// One whose frame waits for what it draws gets no other till that is drawn, though it
    /// answered, and is waited for as one that didn't.
    #[test]
    fn a_client_whose_frame_waits_for_images_gets_no_begin_frame() {
        let (tx, rx) = unbounded();
        let mut source = BeginFrameSource::new();
        for id in [1, 2] {
            let tx = tx.clone();
            source.add_client(sink(id), Box::new(move |_| tx.send(id).unwrap()));
            source.did_receive(sink(id), &CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        }
        source.set_awaiting_images(|of| of == sink(1));
        assert!(source.wants_begin_frame() && source.is_last_pending());
        assert_eq!(source.issue(0.0), 1);
        source.did_receive(sink(2), &CompositorFrameSinkMsg::DidNotProduceFrame);
        assert!(source.is_last_pending());
        source.did_receive(sink(2), &CompositorFrameSinkMsg::SetNeedsBeginFrame(false));
        assert!(!source.wants_begin_frame());
        source.set_awaiting_images(|_| false);
        assert!(source.wants_begin_frame() && !source.is_last_pending());
        assert_eq!(source.issue(16.0), 1);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn a_client_that_doesnt_answer_is_told_of_once_and_holds_up_only_itself() {
        const LIMIT: Duration = Duration::from_secs(1);
        let (tx, rx) = unbounded();
        let mut source = BeginFrameSource::new();
        for id in [1, 2] {
            let tx = tx.clone();
            source.add_client(sink(id), Box::new(move |args| tx.send((id, args)).unwrap()));
            source.did_receive(sink(id), &CompositorFrameSinkMsg::SetNeedsBeginFrame(true));
        }
        assert_eq!(source.next_unanswered(LIMIT), None, "none sent");
        let before = Instant::now();
        assert_eq!(source.issue(0.0), 2);
        let after = Instant::now();
        let first = source.next_unanswered(LIMIT).unwrap();
        assert!(first >= before + LIMIT && first <= after + LIMIT);
        assert!(
            source.take_unanswered(before, LIMIT).is_empty(),
            "not yet unanswered for long"
        );

        // Sink 1 answers and gets the next; sink 2 doesn't, and is told of
        // once, as it waits on its first.
        source.did_receive(sink(1), &CompositorFrameSinkMsg::DidNotProduceFrame);
        assert_eq!(source.issue(16.0), 1);
        let late = Instant::now() + LIMIT;
        let mut unanswered = source.take_unanswered(late, LIMIT);
        unanswered.sort_by_key(|(sink, _)| sink.client_id);
        assert_eq!(
            unanswered.iter().map(|(sink, _)| *sink).collect::<Vec<_>>(),
            [sink(1), sink(2)],
            "each sink's own BeginFrame"
        );
        assert!(
            unanswered
                .iter()
                .all(|(_, waited)| *waited <= late - before)
        );
        assert!(
            source.take_unanswered(late + LIMIT, LIMIT).is_empty(),
            "told once"
        );
        assert_eq!(source.next_unanswered(LIMIT), None);
        let got: Vec<u32> = rx.try_iter().map(|(id, _)| id).collect();
        assert_eq!(
            got.iter().filter(|&&id| id == 2).count(),
            1,
            "no other went to sink 2"
        );

        assert!(source.is_last_pending(), "sink 1's");
        source.did_receive(sink(1), &CompositorFrameSinkMsg::DidNotProduceFrame);
        assert!(source.is_pending() && !source.is_last_pending());

        // An answer and the next BeginFrame start it over.
        source.did_receive(sink(2), &CompositorFrameSinkMsg::DidNotProduceFrame);
        assert_eq!(source.issue(32.0), 2);
        assert!(source.next_unanswered(LIMIT).is_some());
        // A sink that goes holds up nothing.
        source.remove_client(sink(1));
        source.remove_client(sink(2));
        assert_eq!(source.next_unanswered(LIMIT), None);
        assert!(!source.is_pending());
    }
}
