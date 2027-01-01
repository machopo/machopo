//! A renderer process's channel to Viz in the GPU process (Chromium's
//! `CompositorFrameSink` and `CompositorFrameSinkClient` pipes, a pair for
//! each sink there; here one channel for the process, as between any two
//! processes): its local roots' messages to their sinks go straight to the
//! GPU process, and what Viz tells their clients comes back the same way.
//! What the renderer has the GPU process decode goes by it too, and what the
//! decoders there say ([`crate::video_decoder`]); and so do its pages' WebGL,
//! and what is said of that ([`crate::webgl`]).
//! The browser makes it (`Link::direct_channel`) as the renderer starts,
//! and the regions the renderer draws its tiles into: the renderer has each
//! to write, and the GPU process only to read. Neither of the two sends the
//! other a handle, takes one from it, or trusts it with anything: a GPU
//! process taken over has what the renderers draw, and no way into them.
//!
//! Viz takes a renderer's messages as the browser let the process
//! ([`SinkGrant`](crate::viz::SinkGrant)), which the browser tells the GPU
//! process on a channel of its own, and the renderer what they allow on
//! another: nothing orders the two. So the browser numbers what it tells
//! Viz a process may do
//! ([`SinkGrant::is_numbered`](crate::viz::SinkGrant::is_numbered)) and
//! tells the renderer how many there are before what they allow
//! ([`FromBrowser::GrantsUpTo`]); the GPU process tells the renderer how
//! many it has given Viz ([`to_renderer::GRANTED`]); and while the renderer
//! knows of more than that, what it sends Viz waits in the renderer
//! ([`VizChannel`]). Viz takes what would come early as the renderer's bad
//! message, so one that doesn't wait is refused.
//!
//! A GPU process gone and another started in its place, the browser tells
//! the new one the process's grants again and gives the renderer another
//! channel, with how many there are ([`FromBrowser::Channel`]): what the
//! renderer sent the one before and what it says are lost with it, and
//! its sinks' clients hear their context is lost.
//!
//! With Viz threads of the browser's process there is no such channel: a
//! renderer process's messages to its sinks go by its channel to the
//! browser, and the grants to Viz's queue before them. A renderer whose
//! GPU process can't run any more (it has gone too often lately), with
//! Viz threads of the browser's in its place, is told so
//! ([`FromBrowser::ViaBrowser`]) after the grants are told those threads
//! again: what it sends its sinks goes by its channel to the browser from
//! then on, as it does when it starts with them, and its sinks' clients
//! hear their context is lost.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use ipc::core::channel::MAX_QUEUED_BYTES;
use ipc::core::region::MIN_REGION_LEN;
use ipc::endpoint::{DirectChannel, DirectConfig, DirectEnd, LargeRegions, Limits, Link, Platform};
use ipc::platform::Channel;
use serde::{Deserialize, Serialize};

use crate::MaxWireLen;
use crate::control_channel::{ChannelLink, SendError, send_over, to_browser, told};
use crate::gpu_raster::ToGpuRaster;
use crate::video_decoder::ToVideoDecoder;
use crate::viz::{MAX_SHARED_IMAGE_BYTES, MAX_VIDEO_IMAGE_BYTES, ToSink};
use crate::webgl::ToWebGl;

/// The destinations at the GPU process's end: what a renderer's messages
/// are for.
pub mod to_gpu {
    /// [`crate::viz::ToSink`]: a local root's message to its sink.
    pub const FRAME_SINK: u32 = 0;
    /// `u64`: `AckFrameLifecycleEpoch` again, for Viz, after what the
    /// renderer sent its sinks: its local roots gone up to that epoch
    /// send nothing more, and their sinks are let go.
    pub const ACK_RETIRED: u32 = 1;
    /// [`crate::video_decoder::ToVideoDecoder`]: what the renderer has one of
    /// its decoders there do.
    pub const VIDEO_DECODER: u32 = 2;
    /// [`crate::webgl::ToWebGl`]: what the renderer has one of its WebGL
    /// contexts there do.
    pub const WEBGL: u32 = 3;
    /// [`crate::gpu_raster::ToGpuRaster`]: tiles for the GPU to draw. One of the
    /// process's recorders', whichever of its sinks they are for, as they are
    /// drawn with one glyph cache, each batch after the one before it.
    pub const GPU_RASTER: u32 = 4;
    /// How many there are.
    pub const COUNT: u32 = 5;
}

/// The destinations at a renderer's end: what the GPU process's messages
/// are for.
pub mod to_renderer {
    /// [`crate::gpu_channel::ToClient`]: what Viz tells a sink's client.
    pub const CLIENT: u32 = 0;
    /// `u64`: how many of what the browser lets the process do (the
    /// numbered [`crate::viz::SinkGrant`]s) the GPU process has given Viz,
    /// before whatever the renderer sends after it reads this.
    pub const GRANTED: u32 = 1;
    /// [`crate::video_decoder::FromVideoDecoder`]: what a decoder there says.
    pub const VIDEO_DECODER: u32 = 2;
    /// [`crate::video_decoder::PictureSamples`]: a picture of a decoder's there, which
    /// the renderer asked for.
    pub const PICTURE_SAMPLES: u32 = 3;
    /// [`crate::webgl::FromWebGl`]: what a WebGL context there says.
    pub const WEBGL: u32 = 4;
    /// [`crate::gpu_raster::GpuRasterClientMsg`]: whether the GPU process
    /// draws the process's tiles.
    pub const GPU_RASTER: u32 = 5;
    /// [`crate::gpu_raster::CanvasRows`]: what the renderer asked to read of one of its
    /// canvases that the GPU process draws.
    pub const CANVAS_ROWS: u32 = 6;
    /// How many there are.
    pub const COUNT: u32 = 7;
}

/// The most bytes of shared memory a renderer's tiles are drawn into for
/// Viz, whichever channel takes them: past it, it waits for Viz to let go
/// of one. Its videos' pictures are apart ([`VIDEO_REGIONS`]).
const REGION_LIMIT: usize = 64 << 20;

/// How many regions a renderer's tiles are drawn into the channel that
/// takes them to Viz starts with: enough for a frame's worth of new tiles,
/// so their pixels cross without being copied; with none free it asks for
/// more.
pub const TILE_REGIONS: usize = 16;

/// How long each is: a tile.
pub const TILE_REGION_LEN: usize = MAX_SHARED_IMAGE_BYTES;

/// The regions a renderer's videos' pictures are written into for Viz,
/// whichever channel takes them, made as it asks for them: all its videos
/// take turns with these, as Viz lets go of one once the picture in it is
/// on the GPU. Of one length, so that a video that changes size never asks
/// for another; and apart from the tiles', so that neither waits for one
/// the other will never give back.
pub const VIDEO_REGIONS: LargeRegions = LargeRegions {
    len: MAX_VIDEO_IMAGE_BYTES,
    count: 3,
};

/// All of a renderer's: what the browser makes for its channel to the GPU
/// process, as it asks for them, and what the renderer may wait for there.
pub const REGIONS: Limits = Limits {
    bytes: REGION_LIMIT,
    large: Some(VIDEO_REGIONS),
};

const _: () = assert!(
    VIDEO_REGIONS.len.is_power_of_two() && VIDEO_REGIONS.len >= MIN_REGION_LEN,
    "a length regions are made at"
);

/// How the GPU process's end of a renderer's channel is made (`gpu`), and
/// the renderer's, which writes the regions; what the GPU process sends a
/// renderer goes in the message. What waits for a renderer is the GPU
/// process's memory, which every tab's frames need: no more of it than of any
/// channel's, whatever a renderer may ask for at a time. One that reads has far
/// less waiting, as its IO thread takes each message as it comes, whatever its
/// other threads do.
pub const fn config(gpu: bool) -> DirectConfig {
    DirectConfig {
        destinations: if gpu {
            to_gpu::COUNT
        } else {
            to_renderer::COUNT
        },
        regions: REGIONS,
        queue_limit: MAX_QUEUED_BYTES,
    }
}

/// Browser -> a renderer process's IO thread
/// (`control_channel::to_renderer::VIZ`), with Viz in a GPU process: its
/// way to Viz.
#[derive(Debug, Serialize, Deserialize, MaxWireLen)]
pub enum FromBrowser {
    /// Its end of its channel to the GPU process: as it starts, and again
    /// each time a GPU process is started in place of one gone, which the
    /// browser has told `grants` of the process's grants already (none,
    /// as it starts); what the renderer sends by it waits till the GPU
    /// process says it has as many.
    /// @boundary size=fixed; auth=browser->renderer
    Channel {
        end: DirectEnd<Channel>,
        grants: u64,
        /// Whether a driver draws WebGL there: else no context is asked for.
        webgl: bool,
    },
    /// The browser has told Viz this many of what it lets the process do
    /// (the numbered `SinkGrant`s): what it tells the renderer next may
    /// rely on them all.
    GrantsUpTo(u64),
    /// No GPU process runs from now on: Viz is threads of the browser's,
    /// which the browser has told the process's grants again. What the
    /// renderer sends its sinks goes by its channel to the browser from
    /// now on, without waiting for grants, and the browser gives it
    /// regions there for its tiles; no channel to a GPU process comes
    /// again.
    ViaBrowser,
}

/// A renderer's end of its new channel to the GPU process, which has the
/// other (`VizSender::connect_renderer`): the browser's to give it.
#[must_use = "the renderer has no channel to Viz till it is given its end"]
pub struct RendererEnd {
    pub(crate) renderer: ChannelLink,
    pub(crate) end: DirectEnd<Channel>,
    pub(crate) channel: DirectChannel,
    pub(crate) webgl: bool,
}

impl RendererEnd {
    /// Gives the renderer its end, the browser having told the GPU process
    /// `grants` of the process's; then regions for a frame's worth of new
    /// tiles, as it has on its channel to the browser with Viz threads of
    /// the browser's. Fails if the renderer has gone.
    pub fn give(self, grants: u64) -> Result<(), SendError> {
        let Self {
            renderer,
            end,
            channel,
            webgl,
        } = self;
        send_over(
            &renderer,
            crate::control_channel::to_renderer::VIZ,
            &FromBrowser::Channel { end, grants, webgl },
        )?;
        for _ in 0..TILE_REGIONS {
            renderer.grant_direct(channel, TILE_REGION_LEN);
        }
        Ok(())
    }
}

/// A renderer process's way to Viz in the GPU process, which its threads
/// send its local roots' messages to their sinks by (through
/// `CompositorFrameSinkSender`): what is sent waits here while the channel
/// hasn't come, or while the renderer knows of grants the GPU process
/// hasn't given Viz, and goes in order once it may. Its IO thread tells it
/// the channel came ([`connect`](Self::connect)), how many grants the
/// browser told Viz ([`grants_up_to`](Self::grants_up_to)) and how many
/// the GPU process gave it ([`granted`](Self::granted)). Each channel has
/// a number, as the IO thread hears of each by a handler of its own: what
/// one says once another has come is of a GPU process gone. Once no GPU
/// process runs, what is sent goes by the renderer's channel to the
/// browser, at once ([`via_browser`](Self::via_browser)).
// Shared by the threads that send (the compositor thread its sinks'
// messages, the main thread its acks, the raster threads for regions) and
// the IO thread that lets what waits go. In a lock, taken once a message,
// which sends what may go while it is held, so nothing sent after
// overtakes what waited; a send queues on the channel and doesn't wait,
// so neither does whoever waits for the lock.
pub struct VizChannel<P: Platform>(Arc<Shared<P>>);

impl<P: Platform> Clone for VizChannel<P> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

struct Shared<P: Platform> {
    state: Mutex<State<P>>,
    /// Told when the channel comes, or never will: who waits for a region
    /// waits for the channel first.
    connected: Condvar,
}

struct State<P: Platform> {
    way: Way<P>,
    /// The number of the channel that came last: 0 before any.
    channel: u64,
    /// Whether a driver draws WebGL at the other end of that.
    webgl: bool,
    /// How many grants the browser told the renderer it told Viz.
    known: u64,
    /// How many the GPU process told the renderer it gave Viz.
    granted: u64,
    /// The latest `AckFrameLifecycleEpoch` sent Viz: 0 before any.
    acked: u64,
    /// What was sent while it couldn't go, in order. Only this renderer's
    /// own memory, and only till the GPU process answers: what Viz drew
    /// asks for more frames.
    waiting: VecDeque<Waiting>,
    /// How many times a region was waited for while the channel was
    /// coming: a test knows from it that one waits.
    #[cfg(test)]
    waited_for_channel: usize,
}

enum Way<P: Platform> {
    /// The channel hasn't come.
    Coming,
    Open(Link<P>),
    /// It is over, or never comes.
    Gone,
    /// No GPU process runs: by the renderer's channel to the browser,
    /// whose end this is, for good.
    Browser(Link<P>),
}

/// What waits to be sent, as it will be.
enum Waiting {
    Sink(ToSink),
    GpuRaster(ToGpuRaster),
    AckRetired(u64),
}

impl<P: Platform> Default for VizChannel<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Platform> VizChannel<P> {
    /// With no channel yet: what is sent waits for it.
    pub fn new() -> Self {
        Self(Arc::new(Shared {
            state: Mutex::new(State {
                way: Way::Coming,
                channel: 0,
                known: 0,
                acked: 0,
                webgl: false,
                granted: 0,
                waiting: VecDeque::new(),
                #[cfg(test)]
                waited_for_channel: 0,
            }),
            connected: Condvar::new(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State<P>> {
        // A thread that panicked holding it left the state whole: each
        // change is one assignment, or a message sent and taken off.
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a local root's message to its sink, or keeps it till it may
    /// go. Fails once the channel is over; a message the channel refuses
    /// is dropped, and so told if it went at once.
    pub fn send_sink(&self, to_sink: ToSink) -> Result<(), SendError> {
        self.send(Waiting::Sink(to_sink))
    }

    /// Sends the GPU process tiles to draw, in order with what is sent the
    /// sinks (the frames that show them come after), or keeps them as that is
    /// kept. Fails once there is no GPU process, too: with Viz in the browser's
    /// nothing else draws them.
    pub fn send_gpu_raster(&self, to_raster: ToGpuRaster) -> Result<(), SendError> {
        self.send(Waiting::GpuRaster(to_raster))
    }

    /// As [`Self::send_gpu_raster`], to the GPU process at the other end of channel
    /// `channel`: fails once that is over, whatever came in its place.
    pub fn send_gpu_raster_to(
        &self,
        channel: u64,
        to_raster: ToGpuRaster,
    ) -> Result<(), SendError> {
        let mut state = self.state();
        if state.channel != channel {
            return Err(SendError::Gone);
        }
        state.send(Waiting::GpuRaster(to_raster))
    }

    /// Sends `AckFrameLifecycleEpoch` again, for Viz, after what was sent
    /// before it. The latest is told a GPU process started again too, or
    /// Viz threads of the browser's in place of one, which the browser told
    /// of the sinks retired as of it (it may not have heard it yet), first.
    pub fn ack_retired(&self, epoch: u64) -> Result<(), SendError> {
        let mut state = self.state();
        state.acked = state.acked.max(epoch);
        state.send(Waiting::AckRetired(epoch))
    }

    fn send(&self, msg: Waiting) -> Result<(), SendError> {
        self.state().send(msg)
    }

    /// The number of the channel if it is open: there is a GPU process at its
    /// other end, which may have decoders for this one.
    pub fn open_channel(&self) -> Option<u64> {
        let state = self.state();
        matches!(state.way, Way::Open(_)).then_some(state.channel)
    }

    /// The number of the channel, once it is open, if a driver draws WebGL at its other
    /// end: waits for it while the browser hasn't said yet whether there is a GPU process,
    /// and not for another in place of one that is over. Not on the IO thread, as
    /// [`Self::wait_region`].
    pub fn wait_for_webgl(&self) -> Option<u64> {
        let state = self.come();
        (state.webgl && matches!(state.way, Way::Open(_))).then_some(state.channel)
    }

    /// Whether there is a GPU process for this one, though its channel may be
    /// still to come, or its next: not once what is sent goes by the browser.
    pub fn is_to_gpu_process(&self) -> bool {
        !matches!(self.state().way, Way::Browser(_))
    }

    /// Sends a decoder of this process's, in the GPU process at the other end
    /// of channel `channel`, what it is to do. That goes at once: nothing that
    /// waits here has to come before it. Fails once that channel is over: its
    /// decoders went with it.
    pub fn send_video_decoder(&self, channel: u64, msg: &ToVideoDecoder) -> Result<(), SendError> {
        self.send_at_once(channel, to_gpu::VIDEO_DECODER, msg)
    }

    /// As [`Self::send_video_decoder`], to a WebGL context of this process's.
    pub fn send_webgl(&self, channel: u64, msg: &ToWebGl) -> Result<(), SendError> {
        self.send_at_once(channel, to_gpu::WEBGL, msg)
    }

    fn send_at_once<T: Serialize>(
        &self,
        channel: u64,
        destination: u32,
        msg: &T,
    ) -> Result<(), SendError> {
        let link = {
            let state = self.state();
            match &state.way {
                Way::Open(link) if state.channel == channel => link.clone(),
                _ => return Err(SendError::Gone),
            }
        };
        // Not while the lock is held: it may be megabytes to copy.
        told::<T>(link.send(destination, msg), destination)
    }

    /// A region of the channel's to draw `len` bytes of pixels in, for a
    /// shared image's message: [`Link::wait_region`], once the channel has
    /// come, or of the channel to the browser once what is sent goes by
    /// it. `None` once it is over. Not on the IO thread, which brings the
    /// channel and frees the regions.
    pub fn wait_region(&self, len: usize) -> Option<ipc::shared_buffer::Writer> {
        let link = match &self.come().way {
            Way::Open(link) | Way::Browser(link) => link.clone(),
            Way::Gone | Way::Coming => return None,
        };
        link.wait_region(len)
    }

    /// Once it is known by which way what is sent goes.
    fn come(&self) -> MutexGuard<'_, State<P>> {
        let mut state = self.state();
        while matches!(state.way, Way::Coming) {
            #[cfg(test)]
            {
                state.waited_for_channel = state.waited_for_channel.saturating_add(1);
            }
            state = self
                .0
                .connected
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state
    }

    /// A channel came (on the IO thread), the browser having told the GPU
    /// process at its other end `grants` of the process's: what waited goes,
    /// as far as they let it. Its number is returned, which what the IO
    /// thread hears of it is told with. One that comes in place of another
    /// is of a GPU process started again: what waited for the one before
    /// is dropped (it named what that one had), the grants are counted
    /// again from what the browser says, and the one before is closed, as
    /// its process has gone. Once what is sent goes by the browser, no
    /// GPU process is started again, and the browser gives none: one that
    /// comes anyway is closed, and changes nothing.
    pub fn connect(&self, link: Link<P>, grants: u64, webgl: bool) -> u64 {
        let mut state = self.state();
        if matches!(state.way, Way::Browser(_)) {
            link.close();
            return state.channel;
        }
        // One a GPU process started: never near the end of a `u64`.
        state.channel = state.channel.saturating_add(1);
        state.webgl = webgl;
        if let Way::Open(before) = std::mem::replace(&mut state.way, Way::Open(link)) {
            before.close();
        }
        if state.channel > 1 {
            state.waiting.clear();
            state.granted = 0;
            state.known = grants;
            if state.acked > 0 {
                let acked = state.acked;
                state.waiting.push_back(Waiting::AckRetired(acked));
            }
        } else {
            state.known = state.known.max(grants);
        }
        self.0.connected.notify_all();
        state.let_go();
        state.channel
    }

    /// The browser has told Viz `count` grants (on the IO thread, before
    /// it posts what they allow): what is sent from now on waits till the
    /// GPU process has given Viz as many.
    pub fn grants_up_to(&self, count: u64) {
        let mut state = self.state();
        state.known = state.known.max(count);
    }

    /// The GPU process at the other end of channel `channel` has given Viz
    /// `count` grants (on the IO thread): what waited for them goes. One
    /// gone since says nothing.
    pub fn granted(&self, channel: u64, count: u64) {
        let mut state = self.state();
        if state.channel != channel {
            return;
        }
        state.granted = state.granted.max(count);
        state.let_go();
    }

    /// No GPU process runs from now on (on the IO thread, as the browser
    /// says so): what is sent goes by the renderer's channel to the
    /// browser, whose end `link` is, at once, as Viz is threads of the
    /// browser's, which the browser told the grants before it said so.
    /// The channel to the GPU process, if one is open, is closed; what
    /// waited for it is dropped (it named what that one had), and the
    /// latest `AckFrameLifecycleEpoch` goes first, for what the browser
    /// told Viz of the sinks retired as of it.
    pub fn via_browser(&self, link: Link<P>) {
        let mut state = self.state();
        let acked = state.acked;
        if acked > 0
            && let Err(error) = Waiting::AckRetired(acked).send_to_browser(&link)
        {
            tracing::debug!(?error, "an ack for Viz after the channel to the browser");
        }
        if let Way::Open(before) = std::mem::replace(&mut state.way, Way::Browser(link)) {
            before.close();
        }
        state.waiting.clear();
        self.0.connected.notify_all();
    }

    /// Channel `channel` is over, or none comes (0): what waits is
    /// dropped, and whoever waits for a region is told there is none. What
    /// is sent from now on is dropped, till another comes. One that came
    /// in place of `channel` goes on, and so does the way by the browser
    /// (which is over with the renderer's channel to the browser: the
    /// renderer ends).
    pub fn gone(&self, channel: u64) {
        let mut state = self.state();
        if state.channel != channel || matches!(state.way, Way::Browser(_)) {
            return;
        }
        state.way = Way::Gone;
        state.waiting.clear();
        self.0.connected.notify_all();
    }

    /// The number of the channel that came last: 0 before any.
    pub fn channel(&self) -> u64 {
        self.state().channel
    }
}

impl<P: Platform> State<P> {
    fn send(&mut self, msg: Waiting) -> Result<(), SendError> {
        match &self.way {
            Way::Gone => Err(SendError::Gone),
            // Viz is the browser's, which had the grants before it said
            // so: nothing waits for them.
            Way::Browser(link) => msg.send_to_browser(link),
            // Nothing waits while it may go: what waited went as soon as
            // it could.
            Way::Open(link) if self.granted >= self.known => {
                debug_assert!(self.waiting.is_empty(), "what waited went first");
                let sent = msg.send_on(link);
                if sent == Err(SendError::Gone) {
                    self.way = Way::Gone;
                }
                sent
            }
            Way::Open(_) | Way::Coming => {
                self.waiting.push_back(msg);
                Ok(())
            }
        }
    }

    /// Sends what waits, in order, while the channel is open and the GPU
    /// process has given Viz every grant the renderer knows of. A message
    /// the channel refuses is dropped (`told` says so), and the rest go
    /// on; once the channel is over, nothing waits any more.
    fn let_go(&mut self) {
        let Way::Open(link) = &self.way else {
            return;
        };
        while self.granted >= self.known
            && let Some(msg) = self.waiting.pop_front()
        {
            if msg.send_on(link) == Err(SendError::Gone) {
                self.way = Way::Gone;
                self.waiting.clear();
                return;
            }
        }
    }
}

impl Waiting {
    fn send_on<P: Platform>(&self, link: &Link<P>) -> Result<(), SendError> {
        match self {
            Self::Sink(to_sink) => {
                told::<ToSink>(link.send(to_gpu::FRAME_SINK, to_sink), to_gpu::FRAME_SINK)
            }
            Self::GpuRaster(to_raster) => {
                told::<ToGpuRaster>(link.send(to_gpu::GPU_RASTER, to_raster), to_gpu::GPU_RASTER)
            }
            Self::AckRetired(epoch) => {
                told::<u64>(link.send(to_gpu::ACK_RETIRED, epoch), to_gpu::ACK_RETIRED)
            }
        }
    }

    /// As [`Self::send_on`], by the renderer's channel to the browser.
    fn send_to_browser<P: Platform>(&self, link: &Link<P>) -> Result<(), SendError> {
        match self {
            Self::Sink(to_sink) => told::<ToSink>(
                link.send(to_browser::FRAME_SINK, to_sink),
                to_browser::FRAME_SINK,
            ),
            // The renderer is told that no GPU process draws its tiles, but
            // may not have heard it yet.
            Self::GpuRaster(_) => Err(SendError::Gone),
            Self::AckRetired(epoch) => told::<u64>(
                link.send(to_browser::ACK_RETIRED, epoch),
                to_browser::ACK_RETIRED,
            ),
        }
    }
}

#[cfg(test)]
impl<P: Platform> VizChannel<P> {
    /// How many messages wait to be sent.
    fn waiting(&self) -> usize {
        self.state().waiting.len()
    }

    /// Returns once a thread waits for a region till the channel comes.
    fn until_one_waits_for_the_channel(&self) {
        let start = std::time::Instant::now();
        while self.state().waited_for_channel == 0 {
            assert!(start.elapsed() < tests::TIMEOUT, "no one waits");
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ipc::core::channel::Gone;
    use ipc::core::frame::BadMessage;
    use ipc::endpoint::{self, Handler, IoLoop, Received};
    use ipc::local::{self, Local};

    use super::*;
    use crate::gpu_raster::{GpuRasterMsg, RasterRecorder};
    use crate::video_decoder::VideoDecoderMsg;
    use crate::viz::{CompositorFrameSinkMsg, FrameSinkId, VideoDecoderId};
    use crate::webgl::{WebGlContextId, WebGlMsg};

    /// Longer than anything here takes on a machine as busy as it gets.
    pub(super) const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

    const SINK: FrameSinkId = FrameSinkId {
        client_id: 1,
        sink_id: 1,
    };

    /// What the GPU process's end reads, as it reads it.
    #[derive(Debug, PartialEq)]
    enum Read {
        Sink(bool),
        AckRetired(u64),
        VideoDecoder(VideoDecoderId),
        WebGl(WebGlContextId),
        /// The first bytes of a batch's commands, or none that it lets go.
        GpuRaster(Option<[u8; 2]>),
    }

    struct GpuEnd(mpsc::Sender<Read>);

    impl Handler<Local> for GpuEnd {
        fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
            let read = match message.destination() {
                to_gpu::FRAME_SINK => match message.decode::<ToSink>()?.msg {
                    CompositorFrameSinkMsg::SetNeedsBeginFrame(needs) => Read::Sink(needs),
                    _ => return Err(BadMessage::Rejected),
                },
                to_gpu::ACK_RETIRED => Read::AckRetired(message.decode()?),
                to_gpu::VIDEO_DECODER => {
                    Read::VideoDecoder(message.decode::<ToVideoDecoder>()?.decoder)
                }
                to_gpu::WEBGL => Read::WebGl(message.decode::<ToWebGl>()?.context),
                to_gpu::GPU_RASTER => Read::GpuRaster(match message.decode::<ToGpuRaster>()?.msg {
                    GpuRasterMsg::Draw(batch) => {
                        let mut first = [0; 2];
                        assert!(batch.commands[0].as_buffer().copy_to(0, &mut first));
                        Some(first)
                    }
                    GpuRasterMsg::LetGo => None,
                    _ => return Err(BadMessage::Rejected),
                }),
                _ => return Err(BadMessage::Rejected),
            };
            drop(self.0.send(read));
            Ok(())
        }

        fn gone(&mut self, _: Gone) {}
    }

    /// What stands in for the renderer's IO thread, which heeds nothing.
    struct Deaf;

    impl Handler<Local> for Deaf {
        fn message(&mut self, _: Received<'_, Local>) -> Result<(), BadMessage> {
            Ok(())
        }

        fn gone(&mut self, _: Gone) {}
    }

    /// What stands in for the browser, which made a renderer's channel to a
    /// GPU process and makes its regions.
    struct Browser {
        renderer: local::Child,
        channel: DirectChannel,
    }

    impl Browser {
        /// Gives the channel a region the renderer didn't ask for.
        fn grant(&self, len: usize) {
            self.renderer.host().grant_direct(self.channel, len);
        }
    }

    /// A renderer's end of a channel to what stands in for a GPU process,
    /// where what comes is `gpu`'s, and the browser that made it.
    fn made(gpu: impl Handler<Local> + Send + 'static) -> (Link<Local>, Browser) {
        let (io, handle) = IoLoop::<Local>::new().unwrap();
        std::thread::spawn(move || io.run());
        let gpu_process = local::Child::new(&handle, None);
        let renderer = local::Child::new(&handle, None);
        let ends = renderer
            .host()
            .direct_channel(gpu_process.host(), REGIONS)
            .unwrap();
        let reader = gpu_process.given(ends.reader).unwrap();
        let (_, gpu_endpoint) = reader.into_endpoint(config(true)).unwrap();
        handle.serve(gpu_endpoint, gpu);
        let writer = renderer.given(ends.writer).unwrap();
        let (link, endpoint) = writer.into_endpoint(config(false)).unwrap();
        handle.serve(endpoint, Deaf);
        let browser = Browser {
            renderer,
            channel: ends.channel,
        };
        (link, browser)
    }

    /// A renderer's way to Viz not yet connected, its end of a channel to
    /// what stands in for the GPU process, which reads what comes to
    /// `read`, and the browser that made the channel.
    fn channel() -> (
        VizChannel<Local>,
        Link<Local>,
        mpsc::Receiver<Read>,
        Browser,
    ) {
        let (renderer_link, read, browser) = ends();
        (VizChannel::new(), renderer_link, read, browser)
    }

    /// The renderer's end of a channel to what stands in for a GPU
    /// process, which reads what comes to `read`, and the browser that made
    /// it.
    fn ends() -> (Link<Local>, mpsc::Receiver<Read>, Browser) {
        let (told, read) = mpsc::channel();
        let (link, browser) = made(GpuEnd(told));
        (link, read, browser)
    }

    fn sink(needs: bool) -> ToSink {
        ToSink {
            frame_sink_id: SINK,
            msg: CompositorFrameSinkMsg::SetNeedsBeginFrame(needs),
        }
    }

    fn next(read: &mpsc::Receiver<Read>) -> Read {
        read.recv_timeout(TIMEOUT)
            .expect("the GPU process reads it in time")
    }

    /// Whether `viz` gives a region, asked on a thread of its own, which
    /// waits for the channel by the time this returns: the answer comes on
    /// the receiver returned.
    fn asked_for_a_region(viz: &VizChannel<Local>) -> mpsc::Receiver<bool> {
        let (answer, answered) = mpsc::channel();
        let waiting = viz.clone();
        std::thread::spawn(move || answer.send(waiting.wait_region(TILE_REGION_LEN).is_some()));
        viz.until_one_waits_for_the_channel();
        answered
    }

    fn answer(answered: &mpsc::Receiver<bool>) -> bool {
        answered
            .recv_timeout(TIMEOUT)
            .expect("the one waiting for a region is answered in time")
    }

    #[test]
    fn what_is_sent_before_the_channel_comes_waits_for_it() {
        let (viz, link, read, _browser) = channel();
        viz.send_sink(sink(true)).unwrap();
        viz.ack_retired(3).unwrap();
        assert_eq!(viz.waiting(), 2);
        assert_eq!(viz.connect(link, 0, true), 1);
        assert_eq!(viz.waiting(), 0);
        viz.send_sink(sink(false)).unwrap();
        assert_eq!(viz.waiting(), 0, "nothing waits: it goes");
        assert_eq!(next(&read), Read::Sink(true));
        assert_eq!(next(&read), Read::AckRetired(3));
        assert_eq!(next(&read), Read::Sink(false));
    }

    #[test]
    fn what_is_sent_waits_till_the_gpu_process_has_the_grants_the_renderer_knows_of() {
        let (viz, link, read, _browser) = channel();
        let channel = viz.connect(link, 0, true);
        viz.grants_up_to(2);
        viz.send_sink(sink(true)).unwrap();
        viz.granted(channel, 1);
        viz.ack_retired(1).unwrap();
        assert_eq!(viz.waiting(), 2, "one of two grants isn't enough");
        // Told of fewer than it knows: what it knows stands.
        viz.grants_up_to(1);
        viz.granted(channel, 1);
        assert_eq!(viz.waiting(), 2);
        viz.granted(channel, 2);
        assert_eq!(viz.waiting(), 0);
        viz.send_sink(sink(false)).unwrap();
        assert_eq!(viz.waiting(), 0);
        // The GPU process may have them before the renderer is told; told
        // of fewer, what it has stands too.
        viz.granted(channel, 4);
        viz.granted(channel, 3);
        viz.grants_up_to(4);
        viz.ack_retired(2).unwrap();
        assert_eq!(viz.waiting(), 0);
        assert_eq!(next(&read), Read::Sink(true));
        assert_eq!(next(&read), Read::AckRetired(1));
        assert_eq!(next(&read), Read::Sink(false));
        assert_eq!(next(&read), Read::AckRetired(2));
    }

    #[test]
    fn decoders_and_webgl_belong_to_the_channel_that_they_were_made_by() {
        let (viz, link, read, _browser) = channel();
        let to = |channel, decoder| {
            let msg = ToVideoDecoder {
                decoder: VideoDecoderId(decoder),
                msg: VideoDecoderMsg::Finish,
            };
            viz.send_video_decoder(channel, &msg)
        };
        let to_webgl = |channel, context| {
            let msg = ToWebGl {
                context: WebGlContextId(context),
                msg: WebGlMsg::Close,
            };
            viz.send_webgl(channel, &msg)
        };
        assert_eq!(viz.open_channel(), None);
        assert!(viz.is_to_gpu_process(), "one is coming");
        assert_eq!(to(0, 1), Err(SendError::Gone), "none has come");
        assert_eq!(to_webgl(0, 1), Err(SendError::Gone));
        let first = viz.connect(link, 0, true);
        assert_eq!(viz.open_channel(), Some(first));
        // Grants are the sinks' to wait for.
        viz.grants_up_to(1);
        viz.send_sink(sink(true)).unwrap();
        to(first, 2).unwrap();
        to_webgl(first, 2).unwrap();
        assert_eq!(viz.waiting(), 1);
        viz.granted(first, 1);
        assert_eq!(next(&read), Read::VideoDecoder(VideoDecoderId(2)));
        assert_eq!(next(&read), Read::WebGl(WebGlContextId(2)));
        assert_eq!(next(&read), Read::Sink(true));
        // The decoders went with the GPU process.
        viz.gone(first);
        assert_eq!(viz.open_channel(), None);
        assert!(viz.is_to_gpu_process(), "another is coming");
        assert_eq!(to(first, 3), Err(SendError::Gone));
        let (link, read_again, _browser_again) = ends();
        let second = viz.connect(link, 0, true);
        assert_eq!(viz.open_channel(), Some(second));
        assert_eq!(to(first, 4), Err(SendError::Gone));
        assert_eq!(to_webgl(first, 4), Err(SendError::Gone));
        to(second, 5).unwrap();
        assert_eq!(next(&read_again), Read::VideoDecoder(VideoDecoderId(5)));
        // The browser's process decodes nothing by a driver.
        let (link, _read, _browser) = browser_ends();
        assert!(viz.is_to_gpu_process());
        viz.via_browser(link);
        assert!(!viz.is_to_gpu_process());
        assert_eq!(viz.open_channel(), None);
        assert_eq!(to(second, 6), Err(SendError::Gone));
    }

    /// What stands in for the browser's end of the renderer's channel to
    /// it: what the renderer sends Viz there comes to `.0`, as it is read.
    struct BrowserEnd(mpsc::Sender<Read>);

    impl Handler<Local> for BrowserEnd {
        fn message(&mut self, mut message: Received<'_, Local>) -> Result<(), BadMessage> {
            let read = match message.destination() {
                to_browser::FRAME_SINK => match message.decode::<ToSink>()?.msg {
                    CompositorFrameSinkMsg::SetNeedsBeginFrame(needs) => Read::Sink(needs),
                    _ => return Err(BadMessage::Rejected),
                },
                to_browser::ACK_RETIRED => Read::AckRetired(message.decode()?),
                _ => return Err(BadMessage::Rejected),
            };
            drop(self.0.send(read));
            Ok(())
        }

        fn gone(&mut self, _: Gone) {}
    }

    /// The renderer's end of its channel to what stands in for the
    /// browser, which reads what the renderer sends Viz to `read`, and
    /// that end's link.
    fn browser_ends() -> (Link<Local>, mpsc::Receiver<Read>, Link<Local>) {
        let (io, handle) = IoLoop::<Local>::new().unwrap();
        std::thread::spawn(move || io.run());
        let (browser, renderer) = local::pair(None);
        let (browser_link, browser_endpoint) =
            endpoint::endpoint(browser, crate::control_channel::config(true));
        let (renderer_link, renderer_endpoint) =
            endpoint::endpoint(renderer, crate::control_channel::config(false));
        let (told, read) = mpsc::channel();
        handle.serve(browser_endpoint, BrowserEnd(told));
        handle.serve(renderer_endpoint, Deaf);
        (renderer_link, read, browser_link)
    }

    /// What stands in for a GPU process's end that only notes its
    /// channel is over (`.0`).
    struct NotesItsEnd(mpsc::Sender<()>);

    impl Handler<Local> for NotesItsEnd {
        fn message(&mut self, _: Received<'_, Local>) -> Result<(), BadMessage> {
            Ok(())
        }

        fn gone(&mut self, _: Gone) {
            // The test gone, nobody hears.
            self.0.send(()).unwrap_or_default();
        }
    }

    /// The renderer's end of a channel to a GPU process's that tells
    /// `ended` once the channel is over.
    fn ends_noting_their_end() -> (Link<Local>, mpsc::Receiver<()>) {
        let (told, ended) = mpsc::channel();
        (made(NotesItsEnd(told)).0, ended)
    }

    /// Once no GPU process runs, what is sent goes by the channel to the
    /// browser at once: the latest ack first, as the browser told Viz of
    /// the sinks retired as of it; what waited for the GPU process is
    /// dropped, and nothing waits for grants, which Viz had before the
    /// renderer heard. The GPU process's channel is closed, and what it
    /// says after ends nothing.
    #[test]
    fn once_no_gpu_process_runs_what_is_sent_goes_by_the_browser_at_once() {
        let viz = VizChannel::<Local>::new();
        let (link, closed) = ends_noting_their_end();
        let channel = viz.connect(link, 0, true);
        viz.grants_up_to(1);
        viz.send_sink(sink(true)).unwrap();
        viz.ack_retired(2).unwrap();
        viz.ack_retired(1).unwrap();
        assert_eq!(viz.waiting(), 3);
        let (to_browser, read, _browser) = browser_ends();
        viz.via_browser(to_browser);
        assert_eq!(viz.waiting(), 0, "what waited for the GPU process");
        closed
            .recv_timeout(TIMEOUT)
            .expect("the GPU process's channel is closed");
        viz.send_sink(sink(false)).unwrap();
        viz.ack_retired(3).unwrap();
        assert_eq!(viz.waiting(), 0);
        viz.granted(channel, 1);
        viz.gone(channel);
        viz.send_sink(sink(true)).unwrap();
        assert_eq!(next(&read), Read::AckRetired(2));
        assert_eq!(next(&read), Read::Sink(false));
        assert_eq!(next(&read), Read::AckRetired(3));
        assert_eq!(next(&read), Read::Sink(true));
    }

    /// Tiles for the GPU to draw go in order with what the sinks are sent, their
    /// commands in regions that the browser made, once the GPU process has the
    /// grants that the renderer knows of. The browser takes none.
    #[test]
    fn tiles_for_the_gpu_go_in_order_with_what_the_sinks_are_sent() {
        let (viz, link, read, _browser) = channel();
        let channel = viz.connect(link, 0, true);
        let tiles = |msg| ToGpuRaster {
            recorder: RasterRecorder::Tiles,
            msg,
        };
        let batch = |first: [u8; 2]| {
            let mut region = viz.wait_region(TILE_REGION_LEN).unwrap();
            region.bytes_mut()[..2].copy_from_slice(&first);
            tiles(GpuRasterMsg::Draw(crate::gpu_raster::TileBatch {
                sink: Some(SINK),
                tiles: Default::default(),
                images: Default::default(),
                lent: Default::default(),
                videos: Default::default(),
                words: 0,
                commands: crate::BoundedVec::try_new(vec![region.into()]).unwrap(),
            }))
        };
        viz.grants_up_to(1);
        viz.send_gpu_raster(batch([1, 2])).unwrap();
        viz.send_sink(sink(true)).unwrap();
        viz.send_gpu_raster(tiles(GpuRasterMsg::LetGo)).unwrap();
        assert_eq!(viz.waiting(), 3);
        viz.granted(channel, 1);
        viz.send_gpu_raster(batch([3, 4])).unwrap();
        assert_eq!(viz.waiting(), 0);
        assert_eq!(next(&read), Read::GpuRaster(Some([1, 2])));
        assert_eq!(next(&read), Read::Sink(true));
        assert_eq!(next(&read), Read::GpuRaster(None));
        assert_eq!(next(&read), Read::GpuRaster(Some([3, 4])));
        // What is for this GPU process alone waits as they do.
        viz.grants_up_to(2);
        viz.send_gpu_raster_to(channel, batch([5, 6])).unwrap();
        let other = viz.send_gpu_raster_to(channel + 1, batch([7, 8]));
        assert_eq!(other, Err(SendError::Gone));
        assert_eq!(viz.waiting(), 1);
        viz.granted(channel, 2);
        assert_eq!(next(&read), Read::GpuRaster(Some([5, 6])));

        let (to_browser, read, _browser) = browser_ends();
        viz.via_browser(to_browser);
        let sent = viz.send_gpu_raster(tiles(GpuRasterMsg::LetGo));
        assert_eq!(sent, Err(SendError::Gone));
        viz.send_sink(sink(false)).unwrap();
        assert_eq!(next(&read), Read::Sink(false));
    }

    /// Before any channel to a GPU process has come, the browser saying
    /// none runs is all the same: whoever waits for a region waits for
    /// one of the channel to the browser, which the browser gives. A
    /// channel to a GPU process that comes after is closed, and what is
    /// sent goes by the browser still.
    #[test]
    fn once_no_gpu_process_runs_the_regions_are_the_browsers_and_no_channel_comes() {
        let viz = VizChannel::<Local>::new();
        let answered = asked_for_a_region(&viz);
        let (to_browser, read, browser) = browser_ends();
        viz.via_browser(to_browser);
        browser.grant_to_peer(TILE_REGION_LEN);
        assert!(answer(&answered), "a region of the channel to the browser");
        let (link, closed) = ends_noting_their_end();
        assert_eq!(viz.connect(link, 0, true), 0);
        closed
            .recv_timeout(TIMEOUT)
            .expect("the channel that came is closed");
        viz.gone(0);
        viz.send_sink(sink(true)).unwrap();
        assert_eq!(next(&read), Read::Sink(true));
    }

    /// Whoever draws WebGL is told the number of the first channel that comes, or that none
    /// does, or that no driver draws it there: it doesn't wait for the next.
    #[test]
    fn the_first_channel_is_waited_for() {
        for comes in ["a channel", "one without", "none", "the browser's"] {
            let (viz, link, _read, _browser) = channel();
            let (answer, answered) = mpsc::channel();
            let waiting = viz.clone();
            std::thread::spawn(move || answer.send(waiting.wait_for_webgl()));
            viz.until_one_waits_for_the_channel();
            assert!(answered.try_recv().is_err());
            let number = match comes {
                "a channel" => Some(viz.connect(link, 0, true)),
                "one without" => {
                    viz.connect(link, 0, false);
                    None
                }
                "none" => {
                    viz.gone(0);
                    None
                }
                _ => {
                    viz.via_browser(link);
                    None
                }
            };
            assert_eq!(answered.recv_timeout(TIMEOUT), Ok(number), "{comes}");
            assert_eq!(viz.wait_for_webgl(), number, "{comes}: it is known by now");
        }
    }

    #[test]
    fn a_region_is_waited_for_till_the_channel_comes() {
        let (viz, link, _read, browser) = channel();
        browser.grant(TILE_REGION_LEN);
        let answered = asked_for_a_region(&viz);
        viz.connect(link, 0, true);
        assert!(answer(&answered), "a region of the channel that came");
    }

    /// The regions a renderer's tiles are drawn into and those its videos'
    /// pictures are written into are apart, by either way to Viz: with all
    /// of one taken there are those of the other, and one of either is
    /// never waited for once one of its kind is let go.
    #[test]
    fn a_renderers_tiles_and_videos_leave_each_other_their_regions() {
        let (direct, _read, _made) = ends();
        let (by_the_browser, _read, _browser) = browser_ends();
        for link in [direct, by_the_browser] {
            let tile = || link.wait_region(TILE_REGION_LEN).unwrap();
            let picture = || link.wait_region(VIDEO_REGIONS.len).unwrap();
            let mut tiles: Vec<_> = (0..REGION_LIMIT / TILE_REGION_LEN)
                .map(|_| tile())
                .collect();
            assert!(link.take_region(TILE_REGION_LEN).is_none());
            // The videos' are there all the same.
            let mut pictures: Vec<_> = (0..VIDEO_REGIONS.count).map(|_| picture()).collect();
            assert!(
                pictures
                    .iter()
                    .all(|to| to.bytes().len() == VIDEO_REGIONS.len)
            );
            assert!(link.take_region(VIDEO_REGIONS.len).is_none());
            // One free is a picture's, not a tile's, however long a tile
            // waits.
            pictures.pop();
            assert!(link.take_region(TILE_REGION_LEN).is_none());
            pictures.push(picture());
            tiles.pop();
            assert!(link.take_region(VIDEO_REGIONS.len).is_none());
            tiles.push(tile());
        }
    }

    #[test]
    fn once_the_channel_is_over_nothing_waits_till_another_comes() {
        let (viz, link, read, _browser) = channel();
        viz.grants_up_to(1);
        viz.send_sink(sink(true)).unwrap();
        let answered = asked_for_a_region(&viz);
        viz.gone(0);
        assert!(!answer(&answered), "no region: the channel never comes");
        assert_eq!(viz.waiting(), 0, "what waited is dropped");
        assert_eq!(viz.send_sink(sink(false)), Err(SendError::Gone));
        assert_eq!(viz.ack_retired(1), Err(SendError::Gone));
        // One comes after all: what is sent goes, as the GPU process has
        // the grants.
        let channel = viz.connect(link, 0, true);
        viz.granted(channel, 1);
        viz.ack_retired(2).unwrap();
        viz.gone(channel);
        assert_eq!(viz.ack_retired(3), Err(SendError::Gone));
        assert_eq!(
            next(&read),
            Read::AckRetired(2),
            "only what went while it was open"
        );
        assert!(read.try_recv().is_err());
    }

    #[test]
    fn a_channel_in_place_of_another_counts_its_grants_again() {
        let (viz, first, read_first, _browser_first) = channel();
        let before = viz.connect(first, 0, true);
        viz.grants_up_to(5);
        viz.granted(before, 5);
        viz.ack_retired(1).unwrap();
        assert_eq!(next(&read_first), Read::AckRetired(1));
        // A grant on its way to the GPU process when it went: what waits
        // for it names what that one had, and is dropped.
        viz.grants_up_to(6);
        viz.send_sink(sink(true)).unwrap();
        assert_eq!(viz.waiting(), 1);
        let (second, read_second, _browser_second) = ends();
        // The GPU process started again has three of the process's grants:
        // what is sent waits for all three, by the new channel's count,
        // after the latest ack, which the grants may retire sinks as of.
        let again = viz.connect(second, 3, true);
        assert_eq!((before, again, viz.channel()), (1, 2, 2));
        assert_eq!(
            viz.waiting(),
            1,
            "what waited for the one before is dropped"
        );
        viz.send_sink(sink(false)).unwrap();
        // What the one before says once it has been replaced is of a
        // process gone: it lets nothing go, and doesn't end the new one.
        viz.granted(before, 6);
        viz.gone(before);
        assert_eq!(viz.waiting(), 2);
        viz.granted(again, 2);
        assert_eq!(viz.waiting(), 2, "two of three grants aren't enough");
        viz.granted(again, 3);
        assert_eq!(viz.waiting(), 0);
        assert_eq!(next(&read_second), Read::AckRetired(1));
        assert_eq!(next(&read_second), Read::Sink(false));
        assert!(
            read_first.try_recv().is_err(),
            "nothing more goes to the one before"
        );
    }
}
