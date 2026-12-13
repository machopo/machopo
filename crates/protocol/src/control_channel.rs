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
use ipc::endpoint::{Config, Link, SendError};

use crate::LocalFrameToken;
use crate::message_name::Named;
use crate::renderer::{RendererHostMsg, Routed};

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
    /// How many there are.
    pub const COUNT: u32 = 2;
}

/// The destinations at the browser's end: what a renderer's messages are
/// for.
pub mod to_browser {
    /// [`crate::renderer::RendererHostMsg`], in its envelope ([`Routed`]).
    pub const HOST: u32 = 0;
    /// [`crate::viz::ToSink`], for Viz: names the frame sink of the local
    /// root it is from, which the browser's IO thread checks it gave the
    /// renderer.
    pub const FRAME_SINK: u32 = 1;
    /// How many there are.
    pub const COUNT: u32 = 2;
}

/// The most bytes of shared memory one end of a channel writes large
/// data into (the regions kept to be used again): past it, large data
/// goes in the message. A renderer's are the browser's to make, and it
/// makes no more than this however many are asked for.
const REGION_LIMIT: usize = 64 << 20;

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
        peer_may_open_pipes: !browser,
        region_limit: REGION_LIMIT,
        peer_region_limit: if browser { REGION_LIMIT } else { 0 },
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// The browser has gone, or the way to it: the message is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserGone;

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

    /// Fails once the browser's end has gone; the message is dropped.
    pub fn send(&self, msg: RendererHostMsg) -> Result<(), BrowserGone> {
        self.send_in_lane(msg, None)
    }

    /// [`send`](Self::send), with the message's large bytes in the shared
    /// memory of `lane`, which one other renderer reads: for a message
    /// that is for that renderer and nobody else (the browser says which
    /// lane a port's messages go in: `RendererMsg::PortLane`).
    pub fn send_in_lane(&self, msg: RendererHostMsg, lane: Option<u32>) -> Result<(), BrowserGone> {
        let _span = trace_event::trace_event!("Send", message = %Named(&msg));
        let routed = Routed {
            local_root: self.local_root,
            msg,
        };
        match &self.way {
            Way::Local(sender) => sender.send(routed).map_err(|_| BrowserGone),
            Way::Channel(link) => {
                send_over_in_lane(link, to_browser::HOST, &routed, lane).map_err(|_| BrowserGone)
            }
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

/// The channel is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelGone;

/// Writes `msg` to the channel for `destination`. A message the channel
/// refuses (one that doesn't serialize, or is longer than a message may
/// be) is this end's own mistake: it is dropped and said so, and the
/// channel goes on.
pub fn send_over<T: serde::Serialize>(
    link: &ChannelLink,
    destination: u32,
    msg: &T,
) -> Result<(), ChannelGone> {
    send_over_in_lane(link, destination, msg, None)
}

/// [`send_over`], with the message's large bytes in the shared memory of
/// `lane` (`Link::send_in_lane`).
pub fn send_over_in_lane<T: serde::Serialize>(
    link: &ChannelLink,
    destination: u32,
    msg: &T,
    lane: Option<u32>,
) -> Result<(), ChannelGone> {
    let sent = match lane {
        Some(lane) => link.send_in_lane(destination, msg, lane),
        None => link.send(destination, msg),
    };
    match sent {
        Ok(()) => Ok(()),
        Err(SendError::Gone(_)) => Err(ChannelGone),
        Err(SendError::Refused) => {
            tracing::error!(
                destination,
                kind = std::any::type_name::<T>(),
                "a message the channel refused was dropped"
            );
            Ok(())
        }
    }
}
