//! The control channel between the browser and a renderer in a process of
//! its own (the pipe Chromium's `mojo::core::Channel` is, with its
//! associated interfaces): which of an end's destinations takes which
//! kind of message, and the renderer's way to send the browser one,
//! whichever kind of renderer it is.
//!
//! A renderer that is a thread of the browser's has no such channel: its
//! messages are moved, not serialized.

use crossbeam_channel::Sender;
use ipc::core::channel::MAX_QUEUED_BYTES;
use ipc::endpoint::{Config, Link, SendError as LinkError};

use crate::LocalFrameToken;
use crate::frame_sink_channel::VIDEO_REGIONS;
use crate::message_name::Named;
use crate::renderer::{RendererHostMsg, Routed};
use crate::request::{ReplyWay, RequestFailure, RequestOwner};

/// The channel's end, as a process's threads send by it.
pub type ChannelLink = Link<ipc::platform::Channel>;

/// The destinations at a renderer's end: what the browser's messages are
/// for.
pub mod to_renderer {
    /// [`crate::renderer::RendererMsg`], in its envelope ([`Routed`]), for
    /// the main thread; the first message is the renderer's `ChildInit`.
    pub const MAIN: u32 = 0;
    /// [`crate::renderer::CompositorMsg`], in its envelope ([`Routed`]),
    /// for the compositor thread.
    pub const COMPOSITOR: u32 = 1;
    /// [`crate::frame_sink_channel::FromBrowser`], for the IO thread: with
    /// Viz in a GPU process, the renderer's way to it.
    pub const VIZ: u32 = 2;
    /// [`crate::memory_instrumentation::MemoryDumpRequest`], for the IO
    /// thread.
    pub const MEMORY: u32 = 3;
    /// How many there are.
    pub const COUNT: u32 = 4;
}

/// The destinations at the browser's end: what a renderer's messages are
/// for.
pub mod to_browser {
    /// [`crate::renderer::RendererHostMsg`], in its envelope ([`Routed`]).
    pub const HOST: u32 = 0;
    /// [`crate::viz::ToSink`], for Viz, while it is threads of the
    /// browser's process (from the start, or in place of a GPU process
    /// that can't run any more): names the frame sink of the local root it
    /// is from, which the browser's IO thread checks can be right and Viz
    /// that the browser gave the process. With Viz in a GPU process a
    /// renderer sends it by its channel there (`crate::frame_sink_channel`),
    /// and one sent here is a bad message.
    pub const FRAME_SINK: u32 = 1;
    /// `u64`: `AckFrameLifecycleEpoch` again, for Viz, after what the
    /// renderer sent its sinks, while Viz is threads of the browser's. With
    /// Viz in a GPU process it goes as
    /// `crate::frame_sink_channel::to_gpu::ACK_RETIRED`, and one sent here
    /// is a bad message, as [`FRAME_SINK`] is.
    pub const ACK_RETIRED: u32 = 2;
    /// [`crate::memory_instrumentation::MemoryDumpAnswer`], once for each
    /// [`super::to_renderer::MEMORY`].
    pub const MEMORY: u32 = 3;
    /// How many there are.
    pub const COUNT: u32 = 4;
}

/// The most bytes of shared memory one end of a channel writes large
/// data into (the regions kept to be used again): past it, large data
/// goes in the message. A renderer's are the browser's to make, and it
/// makes no more than this however many are asked for, but for its
/// videos' pictures' ([`VIDEO_REGIONS`]).
const REGION_LIMIT: usize = 64 << 20;

/// The most bytes of the rings the browser writes a renderer's pipes'
/// bytes into (its bodies' data pipes), held at once: past it, a load
/// fails. High, as they are held only while that many pipes are open.
const RING_LIMIT: usize = 256 << 20;

/// The most bytes of free rings the browser keeps for a renderer's pipes
/// to come: what it holds for a renderer at rest. A ring a pipe is done
/// with past it is let go, and made again when one is needed.
const RING_SPARE: usize = 8 << 20;

/// The most bytes of the rings the browser reads what it pulls of a
/// renderer's getters (its uploads' bodies) through, held at once: past
/// it, a pull fails. Each is a pull's while its body is read.
const PULLED_RING_LIMIT: usize = 64 << 20;

/// The most bytes of free rings for pulls the browser keeps for a
/// renderer's pulls to come.
const PULLED_RING_SPARE: usize = 8 << 20;

/// How the browser's end of a renderer's channel is made (`browser`), and
/// the renderer's. Only the browser attaches handles, so it makes the
/// shared memory both ways and is the one that opens pipes; a renderer is
/// trusted with neither.
pub const fn config(browser: bool) -> Config {
    Config {
        destinations: if browser {
            to_browser::COUNT
        } else {
            to_renderer::COUNT
        },
        may_attach: browser,
        peer_may_attach: !browser,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: !browser,
        region_limit: REGION_LIMIT,
        ring_limit: if browser { RING_LIMIT } else { 0 },
        ring_spare: if browser { RING_SPARE } else { 0 },
        pulled_ring_limit: PULLED_RING_LIMIT,
        pulled_ring_spare: if browser { PULLED_RING_SPARE } else { 0 },
        peer_region_limit: if browser { REGION_LIMIT } else { 0 },
        // With Viz threads of the browser's, the renderer's pictures of
        // videos come by here, as its tiles do.
        large_regions: Some(VIDEO_REGIONS),
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// Why a message wasn't sent, by any of the ways between the browser, a
/// renderer and Viz (the channel's, or a queue within one process); it is
/// dropped either way. What follows differs: a message that is waited for
/// fails, and what a way that is gone was for is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// The other end has gone, or the way to it: nothing sent by this way
    /// gets there from now on.
    Gone,
    /// This message wasn't sent (it doesn't serialize, or is longer than a
    /// message may be: this end's own mistake), and the way goes on, with
    /// nothing of it missing but this message.
    Refused,
}

/// A renderer's way to send the browser a message (a `mojo::Remote` to
/// the browser's interfaces), from any of its threads, without waiting.
/// One bound to a local root ([`bound`](Self::bound)) is that local root's
/// (a remote of its frame's or widget's interfaces): its messages say so;
/// one that isn't is the renderer's own.
#[derive(Clone)]
pub struct BrowserSender {
    way: Way,
    local_root: Option<LocalFrameToken>,
}

#[derive(Clone)]
enum Way {
    /// A renderer in the browser's process: the message is moved.
    Local(Sender<Routed<RendererHostMsg>>),
    /// A renderer in its own: the message is written to its channel.
    Channel(ChannelLink),
}

impl BrowserSender {
    /// For a renderer in a process of its own, whose channel `link` is.
    pub fn over(link: ChannelLink) -> Self {
        Self {
            way: Way::Channel(link),
            local_root: None,
        }
    }

    /// The same way, bound to the local root whose token `local_root` is:
    /// what is sent by it is of that local root.
    #[must_use]
    pub fn bound(&self, local_root: LocalFrameToken) -> Self {
        Self {
            way: self.way.clone(),
            local_root: Some(local_root),
        }
    }

    /// The local root it is bound to, if it is.
    pub fn local_root(&self) -> Option<LocalFrameToken> {
        self.local_root
    }

    /// Fails once the browser's end has gone, or if the channel refuses
    /// the message; it is dropped.
    pub fn send(&self, msg: RendererHostMsg) -> Result<(), SendError> {
        self.send_in_lane(msg, None)
    }

    /// [`send`](Self::send), with the message's large bytes in the shared
    /// memory of `lane`, which one other renderer reads: for a message
    /// that is for that renderer and nobody else (the browser says which
    /// lane a port's messages go in: `RendererMsg::PortLane`).
    pub fn send_in_lane(&self, msg: RendererHostMsg, lane: Option<u32>) -> Result<(), SendError> {
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        let routed = Routed {
            local_root: self.local_root,
            msg,
        };
        match &self.way {
            // Moved, not serialized: nothing is refused.
            Way::Local(sender) => sender.send(routed).map_err(|_| SendError::Gone),
            Way::Channel(link) => send_over_in_lane(link, to_browser::HOST, &routed, lane),
        }
    }
}

/// A renderer answers the browser's requests by its sender
/// (`protocol::request::Responder`), of the local root it is bound to; a
/// request's failure goes the same way, and the browser's IO thread takes
/// it whatever its local root (one already gone, or retired, too) to the
/// thread that keeps the request (`owner`).
impl ReplyWay for BrowserSender {
    type Msg = RendererHostMsg;
    type Route = RequestOwner;

    fn send_reply(&self, _owner: &RequestOwner, msg: RendererHostMsg) -> Result<(), SendError> {
        self.send(msg)
    }

    fn request_failed(id: u64, owner: &RequestOwner, reason: RequestFailure) -> RendererHostMsg {
        RendererHostMsg::RequestFailed {
            id,
            owner: *owner,
            reason,
        }
    }
}

/// For a renderer in the browser's process, and the tests that stand in
/// for a browser.
impl From<Sender<Routed<RendererHostMsg>>> for BrowserSender {
    fn from(sender: Sender<Routed<RendererHostMsg>>) -> Self {
        Self {
            way: Way::Local(sender),
            local_root: None,
        }
    }
}

impl std::fmt::Debug for BrowserSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.way {
            Way::Local(_) => "BrowserSender(local)",
            Way::Channel(_) => "BrowserSender(channel)",
        })
    }
}

/// Writes `msg` to the channel for `destination`. A message the channel
/// refuses (one that doesn't serialize, or is longer than a message may
/// be) is this end's own mistake: it is dropped and said so, the sender
/// is told ([`SendError::Refused`]), and the channel goes on.
pub fn send_over<T: serde::Serialize>(
    link: &ChannelLink,
    destination: u32,
    msg: &T,
) -> Result<(), SendError> {
    send_over_in_lane(link, destination, msg, None)
}

/// [`send_over`], with the message's large bytes in the shared memory of
/// `lane` (`Link::send_in_lane`).
pub fn send_over_in_lane<T: serde::Serialize>(
    link: &ChannelLink,
    destination: u32,
    msg: &T,
    lane: Option<u32>,
) -> Result<(), SendError> {
    let sent = match lane {
        Some(lane) => link.send_in_lane(destination, msg, lane),
        None => link.send(destination, msg),
    };
    told::<T>(sent, destination)
}

/// What the sender of a `T` to `destination` is told the channel did with
/// it. A refusal is logged here, where the message's type is known.
pub(crate) fn told<T>(sent: Result<(), LinkError>, destination: u32) -> Result<(), SendError> {
    match sent {
        Ok(()) => Ok(()),
        Err(LinkError::Gone(_)) => Err(SendError::Gone),
        Err(LinkError::Refused) => {
            tracing::error!(
                destination,
                kind = std::any::type_name::<T>(),
                "a message the channel refused was dropped"
            );
            Err(SendError::Refused)
        }
    }
}

#[cfg(test)]
mod tests {
    use ipc::core::channel::Gone;
    use ipc::core::frame::BadMessage;

    use super::*;

    #[test]
    fn a_refused_message_is_told_as_refused_and_an_ended_channel_as_gone() {
        assert_eq!(told::<()>(Ok(()), to_renderer::MAIN), Ok(()));
        assert_eq!(
            told::<()>(Err(LinkError::Refused), to_renderer::MAIN),
            Err(SendError::Refused),
            "the channel goes on: only this message wasn't sent"
        );
        for gone in [
            Gone::PeerClosed,
            Gone::BadMessage(BadMessage::HandlesNotAllowed),
            Gone::QueueFull,
            Gone::Closed,
        ] {
            assert_eq!(
                told::<()>(Err(LinkError::Gone(gone)), to_renderer::MAIN),
                Err(SendError::Gone)
            );
        }
    }

    /// In the browser's process the message is moved, never refused: only
    /// a browser that has gone fails it.
    #[test]
    fn a_browser_in_this_process_fails_a_message_only_once_gone() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let sender = BrowserSender::from(tx);
        assert_eq!(sender.send(RendererHostMsg::RendererReady), Ok(()));
        drop(rx);
        assert_eq!(
            sender.send(RendererHostMsg::RendererReady),
            Err(SendError::Gone)
        );
    }
}
