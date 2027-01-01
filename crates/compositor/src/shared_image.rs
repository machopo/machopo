//! The compositor's side of shared images (Chromium's
//! `gpu::SharedImageInterfaceProxy` and `ClientSharedImage`): a tile's
//! pixels go to Viz in a message as soon as they are drawn, under a number
//! of the compositor's own, and the frames that show the tile name the
//! number alone.
//!
//! The pixels are copied once on their way to the GPU, by Viz: a tile is
//! drawn straight into a buffer ([`PixelBuffer`]) that the message shares
//! rather than copies, and that is drawn into again once Viz has the
//! pixels on the GPU. Within the browser's process the buffer is one of
//! the pool here, which Viz hands back. From a process of the renderer's
//! own it is a region of shared memory the browser gave its channel,
//! free again when Viz lets go of it; when none is free the thread that
//! rasters waits for one (Chromium's one-copy raster waits for its
//! staging buffers the same way, past their limit), so a Viz that is
//! behind slows the raster, and the pixels on their way to it are never
//! more than the regions.
//!
//! A video's pictures go the same way ([`SharedImages::create_video`]),
//! from whatever thread its player has them on, and Viz is told which of
//! them the video shows and when ([`crate::VideoStream`]): no frame of the
//! compositor's names them. One its decoder has put on the GPU already goes
//! by its name there, with no pixels ([`SharedImages::create_decoded`]), and
//! so does what WebGL draws ([`SharedImages::create_webgl`]). The pictures of 2D
//! canvases that the GPU process draws are no compositor's ([`GpuCanvases`]).

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use base::AtomicSequenceNumber;
use bytes::Bytes;
use gfx::Size;
use protocol::control_channel::SendError;
use protocol::viz::{
    CompositorFrameSinkMsg, DecodedPictureId, I420Layout, MAX_VIDEO_IMAGE_BYTES, Mailbox, NoRegion,
    SharedImage, SharedImageFormat, SharedImageOf, VIDEO_IMAGES_PER_PROCESS,
    VIDEO_MEMORY_PER_PROCESS, YuvColorSpace,
};
use protocol::webgl::WebGlPictureId;
use protocol::{RegionBuffer, SharedBufferWriter};

use crate::GpuCanvases;
use crate::video_stream::Videos;

/// How many buffers the pool keeps for the next tiles: more than a frame
/// rasters at once come back to it, and the ones that came first are let
/// go.
const POOL_BUFFERS: usize = 64;
/// And how many bytes of them: that many of a tile's, with several of a
/// video's pictures.
const POOL_BYTES: usize = 64 << 20;

/// A buffer the compositor's alone: a tile is drawn into it.
pub struct PixelBuffer(Buffer);

enum Buffer {
    /// One of the pool's.
    Pooled(Arc<[u8]>),
    /// A region of the channel to Viz.
    Region(SharedBufferWriter),
}

impl PixelBuffer {
    pub fn pixels(&self) -> &[u8] {
        match &self.0 {
            Buffer::Pooled(buffer) => buffer,
            Buffer::Region(region) => region.bytes(),
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        match &mut self.0 {
            Buffer::Pooled(buffer) => {
                Arc::get_mut(buffer).expect("a buffer taken from the pool is held by no one else")
            }
            Buffer::Region(region) => region.bytes_mut(),
        }
    }
}

/// Where a region of shared memory to draw so many bytes in comes from,
/// waiting for one to be free.
type WaitRegion = Box<dyn Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync>;

/// How a message goes to Viz.
type SendToViz = Box<dyn Fn(CompositorFrameSinkMsg) -> Result<(), SendError> + Send + Sync>;

/// The buffer as the bytes of a message: shared, not copied.
struct Lent(Arc<[u8]>);

impl AsRef<[u8]> for Lent {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Default)]
struct Pool {
    /// Buffers no one else holds, the last to come back last.
    free: Vec<Arc<[u8]>>,
    /// The buffers Viz has, by the shared image each went with, until it
    /// says it holds one no more.
    lent: HashMap<Mailbox, Arc<[u8]>>,
    /// How many buffers were made, for tests: a pool that works makes few.
    made: usize,
}

/// A compositor's shared images: makes them, and keeps the pool their
/// pixels are drawn into. Shared by the threads that raster.
pub struct SharedImages {
    send: SendToViz,
    /// For a compositor whose messages may cross to another process.
    wait_region: Option<WaitRegion>,
    mailboxes: AtomicSequenceNumber<u64>,
    pool: Mutex<Pool>,
    pub(crate) videos: Videos,
}

impl SharedImages {
    /// `send` takes each message to Viz, in the order the frames go.
    pub fn new(
        send: impl Fn(CompositorFrameSinkMsg) -> Result<(), SendError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::make(Box::new(send), None)
    }

    /// As [`new`](Self::new), for a compositor that may be in a process
    /// apart from Viz's: `wait_region` gives a region of the channel
    /// `send` writes to, to draw a tile's pixels in, waiting for one to be
    /// free; or says there are none within a process, or that the channel
    /// is over.
    pub fn with_regions(
        send: impl Fn(CompositorFrameSinkMsg) -> Result<(), SendError> + Send + Sync + 'static,
        wait_region: impl Fn(usize) -> Result<SharedBufferWriter, NoRegion> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::make(Box::new(send), Some(Box::new(wait_region)))
    }

    fn make(send: SendToViz, wait_region: Option<WaitRegion>) -> Arc<Self> {
        Arc::new(Self {
            send,
            wait_region,
            mailboxes: AtomicSequenceNumber::<u64>::starting_at(1),
            pool: Mutex::new(Pool::default()),
            videos: Videos::default(),
        })
    }

    fn pool(&self) -> std::sync::MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `msg` to Viz. Gone, the renderer is ending, and nothing is drawn
    /// again. Refused is this end's mistake (a message that can't cross,
    /// which a tile's never is): a test fails, and a user's page is
    /// missing the tile till it is drawn again.
    pub(crate) fn send(&self, msg: CompositorFrameSinkMsg) {
        match (self.send)(msg) {
            Ok(()) | Err(SendError::Gone) => {}
            Err(SendError::Refused) => {
                if cfg!(debug_assertions) {
                    panic!("a message to Viz about a shared image was refused");
                }
                tracing::error!("a message to Viz about a shared image was refused");
            }
        }
    }

    /// A buffer of `len` bytes to draw a tile into: a region of the
    /// channel's, waited for when none is free, from a process apart from
    /// Viz's; else one of the pool's of that length, or a new one. What
    /// it holds is whatever was drawn there before. `None` when the
    /// channel to Viz is over: the tile goes nowhere.
    pub fn take_buffer(&self, len: usize) -> Option<PixelBuffer> {
        self.take_buffer_of(len, len)
    }

    /// As [`take_buffer`](Self::take_buffer): a region of `region_len`
    /// bytes, or a buffer of the pool's of `len`.
    fn take_buffer_of(&self, region_len: usize, len: usize) -> Option<PixelBuffer> {
        match self.wait_region.as_ref().map(|wait| wait(region_len)) {
            Some(Ok(region)) => return Some(PixelBuffer(Buffer::Region(region))),
            Some(Err(NoRegion::Gone)) => return None,
            Some(Err(NoRegion::WithinAProcess)) | None => {}
        }
        let mut pool = self.pool();
        let found = pool
            .free
            .iter()
            .position(|buffer| buffer.len() == len && Arc::strong_count(buffer) == 1);
        Some(match found {
            Some(index) => PixelBuffer(Buffer::Pooled(pool.free.remove(index))),
            None => {
                pool.made = pool.made.saturating_add(1);
                PixelBuffer(Buffer::Pooled(Arc::from(vec![0; len])))
            }
        })
    }

    /// A buffer not sent after all (its tile came out one color) is the
    /// pool's again, or its channel's.
    pub fn recycle(&self, buffer: PixelBuffer) {
        match buffer.0 {
            Buffer::Pooled(buffer) => self.put(buffer),
            // Dropped, a region is free.
            Buffer::Region(_) => {}
        }
    }

    fn put(&self, buffer: Arc<[u8]>) {
        let mut pool = self.pool();
        pool.free.push(buffer);
        // The first are the likeliest of a size no longer drawn (a video's
        // that ended).
        let bytes = |free: &[Arc<[u8]>]| {
            free.iter()
                .fold(0, |bytes, one| usize::saturating_add(bytes, one.len()))
        };
        while pool.free.len() > POOL_BUFFERS || bytes(&pool.free) > POOL_BYTES {
            pool.free.remove(0);
        }
    }

    /// The pixels in `buffer` as a shared image of `size`: told to Viz
    /// now, with the buffer itself. One of the pool's comes back to it
    /// when Viz says so ([`pixels_returned`](Self::pixels_returned)); a
    /// region is its channel's again when Viz lets go of it, with nothing
    /// said here.
    pub fn create(self: &Arc<Self>, size: Size, buffer: PixelBuffer) -> ClientSharedImage {
        self.create_in(size, SharedImageFormat::Rgba8Premul, buffer, None)
    }

    /// A video's picture of `size` as a shared image, for the video to show
    /// ([`crate::VideoStream::set_frames`]): `planes` are the rows,
    /// from the top, of its samples of Y, and of U and V (whose sides are
    /// half its own, rounded up), copied once, into what Viz copies them to
    /// the GPU from. It is `memory`'s till the image is let go.
    ///
    /// Waits, as a tile's pixels do, while Viz has every region for one:
    /// not to be called by a thread that has more to do.
    pub fn create_video<'a, P>(
        self: &Arc<Self>,
        memory: &Arc<VideoMemory>,
        size: Size,
        color_space: YuvColorSpace,
        planes: [P; 3],
    ) -> Result<ClientSharedImage, NoVideoImage>
    where
        P: IntoIterator<Item = &'a [u8]>,
    {
        let (layout, bytes) =
            I420Layout::for_size(size, color_space).ok_or(NoVideoImage::NotAPicture)?;
        let format = SharedImageFormat::I420(layout);
        let charge = format
            .texture_bytes(size)
            .and_then(|bytes| memory.take(bytes))
            .ok_or(NoVideoImage::NoMemory)?;
        // Every region a video's picture goes in is as long, whatever its
        // size: asked for any other length, one of the tiles' would come.
        let mut buffer = self
            .take_buffer_of(MAX_VIDEO_IMAGE_BYTES, bytes)
            .ok_or(NoVideoImage::Gone)?;
        let _write = trace_event::trace_event!("SharedImages::WriteVideo");
        if write_planes(buffer.pixels_mut(), &layout, size, planes).is_none() {
            self.recycle(buffer);
            return Err(NoVideoImage::NotAPicture);
        }
        Ok(self.create_in(size, format, buffer, Some(charge)))
    }

    /// The picture that a decoder of this process's, in Viz's process, left
    /// on the GPU as `picture`, as a shared image for its video to show as
    /// one of [`create_video`](Self::create_video)'s: the first made of it,
    /// alone. Nothing is copied: the decoder has its textures again once the
    /// image is let go and drawn no more. Their bytes are its to count; the
    /// image is one of `memory`'s all the same, as it is one of Viz's.
    ///
    /// `held` is what the picture is the video's by, and gives it back to the
    /// decoder as it is dropped: once Viz is told that the image is let go.
    /// Before that, the decoder might hear of it first, by a way of its own, and
    /// have the picture again while Viz has yet to make the image.
    pub fn create_decoded(
        self: &Arc<Self>,
        memory: &Arc<VideoMemory>,
        picture: DecodedPictureId,
        color_space: YuvColorSpace,
        held: impl Send + Sync + 'static,
    ) -> Result<ClientSharedImage, NoVideoImage> {
        let charge = memory.take(0).ok_or(NoVideoImage::NoMemory)?;
        let mailbox = Mailbox(self.mailboxes.get_next());
        self.send(CompositorFrameSinkMsg::CreateDecodedImage {
            mailbox,
            picture,
            color_space,
        });
        Ok(self.made(mailbox, Some(charge), Some(Box::new(held))))
    }

    /// An image of `picture`, which a WebGL context of this process draws in Viz's: it
    /// was asked to show it before, and may be yet to have drawn it. A frame that draws
    /// the image is shown once it has.
    pub fn create_webgl(self: &Arc<Self>, picture: WebGlPictureId) -> ClientSharedImage {
        let mailbox = Mailbox(self.mailboxes.get_next());
        self.send(CompositorFrameSinkMsg::CreateWebGlImage { mailbox, picture });
        self.made(mailbox, None, None)
    }

    fn create_in(
        self: &Arc<Self>,
        size: Size,
        format: SharedImageFormat,
        buffer: PixelBuffer,
        charge: Option<VideoCharge>,
    ) -> ClientSharedImage {
        let mailbox = Mailbox(self.mailboxes.get_next());
        let pixels = match buffer.0 {
            Buffer::Pooled(buffer) => {
                self.pool().lent.insert(mailbox, buffer.clone());
                Bytes::from_owner(Lent(buffer)).into()
            }
            Buffer::Region(region) => region.into(),
        };
        self.send_create(mailbox, size, format, pixels, charge)
    }

    fn send_create(
        self: &Arc<Self>,
        mailbox: Mailbox,
        size: Size,
        format: SharedImageFormat,
        pixels: RegionBuffer,
        charge: Option<VideoCharge>,
    ) -> ClientSharedImage {
        self.send(CompositorFrameSinkMsg::CreateSharedImage {
            mailbox,
            size,
            format,
            pixels,
        });
        self.made(mailbox, charge, None)
    }

    /// The number of an image that isn't there yet, for the GPU process to draw
    /// it as.
    pub(crate) fn next_mailbox(&self) -> Mailbox {
        Mailbox(self.mailboxes.get_next())
    }

    /// The image that Viz has as `mailbox` once the GPU process, which was told
    /// to, has drawn it (`protocol::gpu_raster::TileBatch`).
    pub(crate) fn drawn_in_viz(self: &Arc<Self>, mailbox: Mailbox) -> ClientSharedImage {
        self.made(mailbox, None, None)
    }

    /// The image Viz was told of as `mailbox`.
    fn made(
        self: &Arc<Self>,
        mailbox: Mailbox,
        charge: Option<VideoCharge>,
        held: Option<Box<dyn Any + Send + Sync>>,
    ) -> ClientSharedImage {
        ClientSharedImage(Arc::new(Owned {
            mailbox,
            maker: Maker::Compositor(self.clone()),
            sent: None,
            _charge: charge,
            _held: held,
        }))
    }

    /// Viz holds the buffer that went with `mailbox` no more
    /// (`CompositorMsg::SharedImagePixelsReturned`): it is the pool's.
    pub fn pixels_returned(&self, mailbox: Mailbox) {
        let returned = self.pool().lent.remove(&mailbox);
        if let Some(buffer) = returned {
            self.put(buffer);
        }
    }

    /// How many buffers the pool has made.
    pub fn buffers_made(&self) -> usize {
        self.pool().made
    }
}

/// A shared image of the compositor's, or a canvas's picture, held by what shows it (a
/// tile): cloned, it is the same one, and Viz is told it is done
/// with (`DestroySharedImage`) when the last holder lets go.
#[derive(Clone)]
pub struct ClientSharedImage(Arc<Owned>);

struct Owned {
    mailbox: Mailbox,
    maker: Maker,
    /// Whether Viz was told of it, if another thread is to.
    sent: Option<Arc<Sending>>,
    // Both are given back after Viz is told (`Drop::drop` comes before the
    // fields).
    /// What takes its place comes to Viz after it has gone.
    _charge: Option<VideoCharge>,
    /// What a decoder's picture is held by.
    _held: Option<Box<dyn Any + Send + Sync>>,
}

/// Who made an image, and tells Viz that it is done with.
enum Maker {
    Compositor(Arc<SharedImages>),
    Canvases(Arc<GpuCanvases>),
}

/// Whether Viz was told of an image, and else who waits for that. A thread has it told
/// and another shows it, so a lock.
struct Sending(Mutex<Option<Vec<OnSent>>>);

type OnSent = Box<dyn FnOnce() + Send>;

impl Default for Sending {
    fn default() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }
}

impl Sending {
    fn waiting(&self) -> std::sync::MutexGuard<'_, Option<Vec<OnSent>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the thread that has Viz told of an image has till then. Dropped, nobody waits
/// for it any more: a frame that is sent from now on comes after, or there will never
/// be such an image.
pub(crate) struct ToCome(Arc<Sending>);

impl Drop for ToCome {
    fn drop(&mut self) {
        let waiting = self.0.waiting().take();
        for told in waiting.into_iter().flatten() {
            told();
        }
    }
}

/// Why a video's picture isn't a shared image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoVideoImage {
    /// Not one Viz draws: too large, of no size, or planes that aren't of
    /// its size.
    NotAPicture,
    /// The process's videos' pictures take all the memory they may: the
    /// video keeps showing the one it has, and another may fit once some
    /// are let go.
    NoMemory,
    /// The channel to Viz is over: nothing is drawn again.
    Gone,
}

/// The memory on the GPU a renderer process's videos' pictures take, every
/// video's of every one of its compositors, within the half of what Viz
/// takes from a process that it keeps itself to.
pub struct VideoMemory {
    used: Mutex<VideoMemoryUsed>,
    most_bytes: u64,
    most_images: usize,
}

#[derive(Default)]
struct VideoMemoryUsed {
    bytes: u64,
    images: usize,
}

/// What a video's picture takes of a [`VideoMemory`], given back when it is
/// dropped.
struct VideoCharge {
    bytes: u64,
    memory: Arc<VideoMemory>,
}

impl VideoMemory {
    /// A process's: it has one.
    pub fn new() -> Arc<Self> {
        Self::of(VIDEO_MEMORY_PER_PROCESS, VIDEO_IMAGES_PER_PROCESS)
    }

    fn of(most_bytes: u64, most_images: usize) -> Arc<Self> {
        Arc::new(Self {
            used: Mutex::default(),
            most_bytes,
            most_images,
        })
    }

    fn used(&self) -> std::sync::MutexGuard<'_, VideoMemoryUsed> {
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(self: &Arc<Self>, bytes: u64) -> Option<VideoCharge> {
        let mut used = self.used();
        let after = used.bytes.checked_add(bytes)?;
        if after > self.most_bytes || used.images >= self.most_images {
            return None;
        }
        used.bytes = after;
        used.images = used.images.saturating_add(1);
        Some(VideoCharge {
            bytes,
            memory: self.clone(),
        })
    }
}

impl Drop for VideoCharge {
    fn drop(&mut self) {
        let mut used = self.memory.used();
        used.bytes = used.bytes.saturating_sub(self.bytes);
        used.images = used.images.saturating_sub(1);
    }
}

/// Each of `planes`' rows where `layout` has it in `into`; `None` if they
/// aren't the rows of a picture of `size`.
fn write_planes<'a, P>(
    into: &mut [u8],
    layout: &I420Layout,
    size: Size,
    planes: [P; 3],
) -> Option<()>
where
    P: IntoIterator<Item = &'a [u8]>,
{
    for (from, (plane, size)) in planes.into_iter().zip(layout.planes(size)) {
        let (width, height) = (
            usize::try_from(size.width).ok()?,
            usize::try_from(size.height).ok()?,
        );
        let stride = usize::try_from(plane.stride).ok()?;
        let into = into.get_mut(usize::try_from(plane.offset).ok()?..)?;
        let mut from = from.into_iter();
        for to in into.chunks_mut(stride).take(height) {
            let row = from.next().filter(|row| row.len() == width)?;
            to.get_mut(..width)?.copy_from_slice(row);
        }
        if from.next().is_some() {
            return None;
        }
    }
    Some(())
}

impl ClientSharedImage {
    /// The picture that the GPU process, which was told to, has drawn a canvas as.
    pub(crate) fn of_canvas(canvases: &Arc<GpuCanvases>, mailbox: Mailbox) -> Self {
        Self::of_canvas_once(None, canvases, mailbox, None)
    }

    /// The picture that the GPU process, which was told to, has of what WebGL drew. `held` is
    /// let go of with it, once Viz is told.
    pub(crate) fn of_webgl(
        canvases: &Arc<GpuCanvases>,
        mailbox: Mailbox,
        held: impl Send + Sync + 'static,
    ) -> Self {
        Self::of_canvas_once(None, canvases, mailbox, Some(Box::new(held)))
    }

    /// One that another thread is to have it draw, and what that has till it did, or never
    /// will. `held` is let go of with the picture, once Viz is told.
    pub(crate) fn of_canvas_to_come(
        canvases: &Arc<GpuCanvases>,
        mailbox: Mailbox,
        held: impl Send + Sync + 'static,
    ) -> (Self, ToCome) {
        let sent = Arc::<Sending>::default();
        let to_come = ToCome(sent.clone());
        let held = Some(Box::new(held) as _);
        let image = Self::of_canvas_once(Some(sent), canvases, mailbox, held);
        (image, to_come)
    }

    fn of_canvas_once(
        sent: Option<Arc<Sending>>,
        canvases: &Arc<GpuCanvases>,
        mailbox: Mailbox,
        held: Option<Box<dyn Any + Send + Sync>>,
    ) -> Self {
        Self(Arc::new(Owned {
            mailbox,
            maker: Maker::Canvases(canvases.clone()),
            sent,
            _charge: None,
            _held: held,
        }))
    }

    pub fn mailbox(&self) -> Mailbox {
        self.0.mailbox
    }

    /// As a frame names it.
    pub(crate) fn shared_image(&self) -> SharedImage {
        let of = match self.0.maker {
            Maker::Compositor(_) => SharedImageOf::Sink,
            Maker::Canvases(_) => SharedImageOf::Canvases,
        };
        let mailbox = self.mailbox();
        SharedImage { mailbox, of }
    }

    /// Has `on_sent` called once Viz was told of it, by the thread that has it told: false,
    /// if it was already, or never will be.
    pub(crate) fn when_sent(&self, on_sent: impl FnOnce() + Send + 'static) -> bool {
        let Some(sent) = &self.0.sent else {
            return false;
        };
        let mut waiting = sent.waiting();
        if let Some(waiting) = &mut *waiting {
            waiting.push(Box::new(on_sent));
        }
        waiting.is_some()
    }

    /// Has `and_then` called once Viz was told of it, or never will be, by the thread that
    /// has it told; or now, if it was: what it sends comes after the image.
    pub(crate) fn once_sent(&self, and_then: impl FnOnce() + Send + 'static) {
        if let Some(sent) = &self.0.sent
            && let Some(waiting) = &mut *sent.waiting()
        {
            waiting.push(Box::new(and_then));
            return;
        }
        and_then();
    }

    /// Waits till Viz was told of it, or never will be: what has it there is sent after.
    pub(crate) fn wait_until_sent(&self) {
        let (on_sent, sent) = mpsc::channel();
        if self.when_sent(move || on_sent.send(()).unwrap_or_default()) {
            // Nobody else has it: called, or dropped with the thread's end.
            sent.recv().ok();
        }
    }

    /// How many wait for it to be sent. For tests.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        let sent = self.0.sent.as_ref().expect("one to come");
        sent.waiting().as_ref().map_or(0, Vec::len)
    }

    /// Whether `images` made it.
    pub(crate) fn is_of(&self, images: &Arc<SharedImages>) -> bool {
        matches!(&self.0.maker, Maker::Compositor(its) if Arc::ptr_eq(its, images))
    }
}

/// Whether they are one image.
impl PartialEq for ClientSharedImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for ClientSharedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClientSharedImage({:?})", self.mailbox())
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        let mailbox = self.mailbox;
        match &self.maker {
            Maker::Compositor(images) => {
                // A buffer Viz never said it gave back isn't kept past its image.
                images.pool().lent.remove(&mailbox);
                images.send(CompositorFrameSinkMsg::DestroySharedImage { mailbox });
            }
            Maker::Canvases(canvases) => canvases.destroy(mailbox),
        }
    }
}

#[cfg(test)]
mod tests {
    use protocol::viz::{YuvMatrix, YuvRange};

    use super::*;

    type Sent = Arc<Mutex<Vec<CompositorFrameSinkMsg>>>;

    /// What `images` sends with: to `sent`, or failing as `fails` says.
    fn sender(
        sent: &Sent,
        fails: Option<SendError>,
    ) -> impl Fn(CompositorFrameSinkMsg) -> Result<(), SendError> + Send + Sync + 'static {
        let to = sent.clone();
        move |msg| match fails {
            Some(error) => Err(error),
            None => {
                to.lock().unwrap().push(msg);
                Ok(())
            }
        }
    }

    fn images() -> (Arc<SharedImages>, Sent) {
        let sent = Sent::default();
        (SharedImages::new(sender(&sent, None)), sent)
    }

    /// A tile drawn into a buffer of the pool goes to Viz as that buffer,
    /// not a copy of it; the buffer is drawn into again once Viz has
    /// handed it back, and not before. The image is destroyed when its
    /// last holder lets go.
    #[test]
    fn a_tiles_pixels_are_the_pools_buffer_and_come_back_to_it() {
        let (images, sent) = images();
        let take = |len| images.take_buffer(len).expect("within a process");
        let mut buffer = take(8);
        buffer.pixels_mut().copy_from_slice(&[7; 8]);
        let drawn_at = buffer.pixels().as_ptr();
        let image = images.create(Size::new(2, 1), buffer);
        let held = image.clone();
        let sent_pixels = match sent.lock().unwrap().pop() {
            Some(CompositorFrameSinkMsg::CreateSharedImage {
                mailbox,
                size,
                format: SharedImageFormat::Rgba8Premul,
                pixels,
            }) => {
                assert_eq!((mailbox, size), (image.mailbox(), Size::new(2, 1)));
                pixels.as_bytes().expect("the process's own").clone()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(sent_pixels.as_ptr(), drawn_at, "the buffer itself");
        assert_eq!(&sent_pixels[..], [7; 8]);

        // Viz still has it: the next tile gets another.
        let other = take(8);
        assert_ne!(other.pixels().as_ptr(), drawn_at);
        assert_eq!(images.buffers_made(), 2);
        // Told it came back while Viz still holds it (a Viz that lies):
        // not drawn into all the same, with no other buffer to take.
        images.pixels_returned(image.mailbox());
        let again = take(8);
        assert_ne!(again.pixels().as_ptr(), drawn_at);
        assert_eq!(images.buffers_made(), 3);
        drop(sent_pixels);
        let mut back = take(8);
        assert_eq!(back.pixels().as_ptr(), drawn_at);
        back.pixels_mut()[0] = 1;
        assert_eq!(images.buffers_made(), 3);
        images.recycle(other);
        images.recycle(again);
        // A buffer of another length isn't one of these.
        assert_eq!(take(4).pixels().len(), 4);
        assert_eq!(images.buffers_made(), 4);

        drop(image);
        assert!(sent.lock().unwrap().is_empty(), "a holder is left");
        let mailbox = held.mailbox();
        drop(held);
        assert!(matches!(
            sent.lock().unwrap()[..],
            [CompositorFrameSinkMsg::DestroySharedImage { mailbox: destroyed }] if destroyed == mailbox
        ));
    }

    /// A compositor whose messages cross to another process draws a tile
    /// in a region of its channel, waited for, and that region is the
    /// message's pixels: none of the pool's is made or lent for it. Within
    /// a process it draws in the pool's; with the channel over, nowhere.
    #[test]
    fn a_tile_is_drawn_in_a_region_of_the_channels_waited_for() {
        let sent = Sent::default();
        let regions = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (free, asks) = (regions.clone(), asked.clone());
        let images = SharedImages::with_regions(sender(&sent, None), move |len| {
            asks.lock().unwrap().push(len);
            free.lock().unwrap().pop().unwrap_or(Err(NoRegion::Gone))
        });
        let pixels_of = |sent: &Sent| match sent.lock().unwrap().pop() {
            Some(CompositorFrameSinkMsg::CreateSharedImage { pixels, .. }) => pixels,
            other => panic!("{other:?}"),
        };
        let region = || Ok(ipc::local::writer(8).unwrap());

        regions.lock().unwrap().push(region());
        let mut buffer = images.take_buffer(8).unwrap();
        buffer.pixels_mut().copy_from_slice(&[7; 8]);
        assert_eq!(buffer.pixels(), [7; 8]);
        let image = images.create(Size::new(2, 1), buffer);
        let pixels = pixels_of(&sent);
        assert!(pixels.as_bytes().is_none(), "the region, not bytes of ours");
        assert_eq!(pixels.len(), 8);
        assert_eq!(images.buffers_made(), 0);
        // Viz saying it has the pixels puts nothing in the pool: the
        // region comes back by its channel.
        images.pixels_returned(image.mailbox());
        assert!(images.pool().free.is_empty() && images.pool().lent.is_empty());

        // A region taken for a tile that came out one color is let go.
        regions.lock().unwrap().push(region());
        let buffer = images.take_buffer(8).unwrap();
        images.recycle(buffer);
        assert!(images.pool().free.is_empty());
        assert_eq!(images.buffers_made(), 0);

        // Within a process: the pool's, shared with the message as it is.
        regions.lock().unwrap().push(Err(NoRegion::WithinAProcess));
        let mut buffer = images.take_buffer(8).unwrap();
        buffer.pixels_mut().copy_from_slice(&[9; 8]);
        let drawn_at = buffer.pixels().as_ptr();
        let _image = images.create(Size::new(2, 1), buffer);
        let pixels = pixels_of(&sent);
        assert_eq!(pixels.as_bytes().unwrap().as_ptr(), drawn_at);
        assert_eq!(images.buffers_made(), 1);

        // The channel over: no buffer, and nothing sent.
        assert!(images.take_buffer(8).is_none());
        assert_eq!(images.buffers_made(), 1);
        assert!(sent.lock().unwrap().is_empty());
        assert_eq!(asked.lock().unwrap()[..], [8, 8, 8, 8]);
        // A compositor in Viz's process asks for none.
        let (images, _sent) = super::tests::images();
        drop(images.take_buffer(8));
        assert_eq!(images.buffers_made(), 1);
    }

    /// The pool keeps the buffers that came back last, so many and so many
    /// bytes of them: a size no longer drawn doesn't keep the next one out.
    #[test]
    fn the_pool_lets_go_of_the_buffers_that_came_first() {
        let (images, _sent) = images();
        let take = |len| images.take_buffer(len).expect("within a process");
        let free = || -> Vec<usize> { images.pool().free.iter().map(|b| b.len()).collect() };
        let taken: Vec<_> = (1..=POOL_BUFFERS + 1).map(take).collect();
        for buffer in taken {
            images.recycle(buffer);
        }
        assert_eq!(free(), (2..=POOL_BUFFERS + 1).collect::<Vec<_>>());
        let half = POOL_BYTES / 2;
        for len in [half, half + 1, half - 1] {
            images.recycle(take(len));
        }
        assert_eq!(free(), [half + 1, half - 1]);
        // One taken is the pool's no more.
        let first = take(half + 1);
        images.recycle(take(5));
        assert_eq!(free(), [half - 1, 5]);
        drop(first);
        images.recycle(take(POOL_BYTES + 1));
        assert_eq!(free(), [0usize; 0], "more than it keeps");
        // The rest stay in order.
        for buffer in [5, 6, 7].map(take) {
            images.recycle(buffer);
        }
        drop(take(5));
        assert_eq!(free(), [6, 7]);
    }

    const HD: YuvColorSpace = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Limited,
    };

    /// The rows of a picture of 5 by 3, each sample its own number.
    const ROWS: [&[&[u8]]; 3] = [
        &[&[1, 2, 3, 4, 5], &[6, 7, 8, 9, 10], &[11, 12, 13, 14, 15]],
        &[&[21, 22, 23], &[24, 25, 26]],
        &[&[31, 32, 33], &[34, 35, 36]],
    ];
    const FIVE_BY_THREE: Size = Size::new(5, 3);

    fn video(
        images: &Arc<SharedImages>,
        memory: &Arc<VideoMemory>,
        size: Size,
        planes: [&[&[u8]]; 3],
    ) -> Result<ClientSharedImage, NoVideoImage> {
        let planes = planes.map(|rows| rows.iter().copied());
        images.create_video(memory, size, HD, planes)
    }

    /// A video's picture goes to Viz with its rows where its format says
    /// they are: in a region, always of the one length a video's are, or
    /// in a buffer of the pool's as long as it needs, which comes back.
    #[test]
    fn a_videos_picture_is_written_where_its_format_says() {
        let sent = Sent::default();
        let regions = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (free, asks) = (regions.clone(), asked.clone());
        let images = SharedImages::with_regions(sender(&sent, None), move |len| {
            asks.lock().unwrap().push(len);
            free.lock().unwrap().pop().unwrap_or(Err(NoRegion::Gone))
        });
        let memory = VideoMemory::new();
        let (layout, len) = I420Layout::for_size(FIVE_BY_THREE, HD).unwrap();
        for region in [true, false] {
            regions.lock().unwrap().push(if region {
                Ok(ipc::local::writer(MAX_VIDEO_IMAGE_BYTES).unwrap())
            } else {
                Err(NoRegion::WithinAProcess)
            });
            let picture = video(&images, &memory, FIVE_BY_THREE, ROWS).unwrap();
            let pixels = match sent.lock().unwrap().pop() {
                Some(CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    format,
                    pixels,
                }) => {
                    assert_eq!((mailbox, size), (picture.mailbox(), FIVE_BY_THREE));
                    assert_eq!(format, SharedImageFormat::I420(layout));
                    pixels
                }
                other => panic!("{other:?}"),
            };
            assert_eq!(pixels.as_bytes().is_none(), region);
            assert_eq!(
                pixels.len(),
                if region { MAX_VIDEO_IMAGE_BYTES } else { len }
            );
            // (A region is Viz's to read, once it is a message's.)
            if let Some(bytes) = pixels.as_bytes() {
                for ((plane, _), rows) in layout.planes(FIVE_BY_THREE).into_iter().zip(ROWS) {
                    for (at, row) in rows.iter().enumerate() {
                        let start = plane.offset as usize + at * plane.stride as usize;
                        assert_eq!(&bytes[start..start + row.len()], *row);
                    }
                }
            }
            images.pixels_returned(picture.mailbox());
        }
        assert_eq!(asked.lock().unwrap()[..], [MAX_VIDEO_IMAGE_BYTES; 2]);
        assert_eq!(images.pool().free.len(), 1, "the one of the pool's");
        // The channel over: none, and nothing said of it.
        sent.lock().unwrap().clear();
        let none = video(&images, &memory, FIVE_BY_THREE, ROWS).err();
        assert_eq!(none, Some(NoVideoImage::Gone));
        assert!(sent.lock().unwrap().is_empty());
        assert_eq!(memory.used().images, 0);
    }

    /// Rows that aren't a picture's of that size, and a size no video is,
    /// make none: nothing is sent, no memory is taken, and the buffer is
    /// the pool's again.
    #[test]
    fn what_isnt_a_picture_makes_no_video_image() {
        let (images, sent) = images();
        let memory = VideoMemory::new();
        let [y, u, v] = ROWS;
        let long: &[&[u8]] = &[&[1, 2, 3, 4, 5, 6][..]; 3];
        let more: &[&[u8]] = &[&[1, 2, 3][..]; 3];
        for (what, size, planes) in [
            ("a row too few", FIVE_BY_THREE, [&y[..2], u, v]),
            ("of a color", FIVE_BY_THREE, [y, u, &v[..1]]),
            ("rows too short", FIVE_BY_THREE, [u, u, v]),
            ("rows too long", FIVE_BY_THREE, [long, u, v]),
            ("a row too many", FIVE_BY_THREE, [y, more, v]),
            ("another size's", Size::new(5, 5), ROWS),
            ("no size", Size::new(0, 3), ROWS),
            ("too large", Size::new(8193, 3), ROWS),
            ("too many pixels", Size::new(8192, 8192), ROWS),
        ] {
            let none = video(&images, &memory, size, planes).err();
            assert_eq!(none, Some(NoVideoImage::NotAPicture), "{what}");
        }
        assert!(sent.lock().unwrap().is_empty());
        let used = memory.used();
        assert_eq!((used.bytes, used.images), (0, 0));
        assert!(images.pool().lent.is_empty());
        assert_eq!(images.pool().free.len(), 2, "one of each size it had");
    }

    /// A picture a decoder left on the GPU goes to Viz by its name there,
    /// with no pixels and no buffer for any, as an image numbered among the
    /// rest; it is one of so many of the process's videos', of no bytes. What
    /// it is held by goes last: once Viz is told that the image is gone.
    #[test]
    fn a_decoders_picture_goes_by_its_name() {
        use protocol::viz::VideoDecoderId;
        let (images, sent) = images();
        let picture = |number| DecodedPictureId {
            decoder: VideoDecoderId(4),
            number,
        };
        let memory = VideoMemory::of(27, 2);
        let used = || {
            let used = memory.used();
            (used.bytes, used.images)
        };
        /// Notes how much Viz has been told as it is dropped.
        struct Held(Sent, Arc<Mutex<Option<usize>>>);
        impl Drop for Held {
            fn drop(&mut self) {
                let told = self.0.lock().unwrap().len();
                *self.1.lock().unwrap() = Some(told);
            }
        }
        let told_as_it_went = Arc::new(Mutex::new(None));
        let held = || Held(sent.clone(), told_as_it_went.clone());

        let copied = video(&images, &memory, FIVE_BY_THREE, ROWS).unwrap();
        assert_eq!(used(), (27, 1), "all the bytes there are");
        sent.lock().unwrap().clear();
        let made = images.create_decoded(&memory, picture(9), HD, held());
        let made = made.unwrap();
        assert_ne!(made.mailbox(), copied.mailbox());
        assert!(matches!(
            sent.lock().unwrap()[..],
            [CompositorFrameSinkMsg::CreateDecodedImage { mailbox, picture: named, color_space: HD }]
                if mailbox == made.mailbox() && named == picture(9)
        ));
        assert_eq!(used(), (27, 2));
        assert_eq!(*told_as_it_went.lock().unwrap(), None, "held still");
        let none = images.create_decoded(&memory, picture(10), HD, held());
        assert_eq!(none.err(), Some(NoVideoImage::NoMemory));
        assert_eq!(sent.lock().unwrap().len(), 1, "nothing said of it");
        assert_eq!(told_as_it_went.lock().unwrap().take(), Some(1));

        let mailbox = made.mailbox();
        let shown = made.clone();
        drop(made);
        assert_eq!(sent.lock().unwrap().len(), 1, "held still");
        assert_eq!(*told_as_it_went.lock().unwrap(), None);
        drop(shown);
        assert_eq!(*told_as_it_went.lock().unwrap(), Some(2));
        assert!(matches!(
            sent.lock().unwrap()[..],
            [_, CompositorFrameSinkMsg::DestroySharedImage { mailbox: gone }] if gone == mailbox
        ));
        assert_eq!(used(), (27, 1));
        assert_eq!(images.buffers_made(), 1, "the other's");
    }

    /// Viz is told once of what WebGL draws, and once that nothing shows it any more.
    #[test]
    fn a_picture_of_webgls_has_no_pixels_here() {
        let (images, sent) = images();
        let picture = WebGlPictureId {
            context: protocol::webgl::WebGlContextId(3),
            number: 9,
        };
        let image = images.create_webgl(picture);
        let of = image.mailbox();
        let other = images.create_webgl(picture);
        assert_ne!(other.mailbox(), of);
        assert!(image == image.clone() && image != other);
        let mut told = std::mem::take(&mut *sent.lock().unwrap());
        assert_eq!(told.len(), 2);
        assert!(matches!(
            told.remove(0),
            CompositorFrameSinkMsg::CreateWebGlImage { mailbox, picture: its }
                if mailbox == of && its == picture
        ));
        drop(image.clone());
        assert!(sent.lock().unwrap().is_empty());
        drop(image);
        assert!(matches!(
            sent.lock().unwrap()[..],
            [CompositorFrameSinkMsg::DestroySharedImage { mailbox }] if mailbox == of
        ));
    }

    /// The process's videos' pictures take so much of the GPU's memory,
    /// and are so many, whichever of its compositors made them: past it
    /// there is none, till one is let go, and Viz has been told so.
    #[test]
    fn a_processs_videos_keep_to_their_memory() {
        // 5 by 3, and 3 by 2 twice: as Viz counts it.
        const ONE: u64 = 27;
        let (one, sent) = images();
        let (other, _sent) = images();
        let make = |images, memory| video(images, memory, FIVE_BY_THREE, ROWS);
        let memory = VideoMemory::of(2 * ONE, 100);
        let first = make(&one, &memory).unwrap();
        let second = make(&other, &memory).unwrap();
        let sent_before = sent.lock().unwrap().len();
        assert_eq!(make(&one, &memory).err(), Some(NoVideoImage::NoMemory));
        assert_eq!(sent.lock().unwrap().len(), sent_before);
        let held = first.clone();
        drop(first);
        assert_eq!(make(&one, &memory).err(), Some(NoVideoImage::NoMemory));
        drop(held);
        let third = make(&one, &memory).unwrap();
        drop((second, third));
        assert_eq!(memory.used().bytes, 0);
        // A byte less, and there is one.
        let memory = VideoMemory::of(2 * ONE - 1, 100);
        let first = make(&one, &memory).unwrap();
        assert_eq!(make(&one, &memory).err(), Some(NoVideoImage::NoMemory));
        drop(first);
        // So many.
        let memory = VideoMemory::of(100 * ONE, 2);
        let two = [(); 2].map(|()| make(&one, &memory).unwrap());
        assert_eq!(make(&one, &memory).err(), Some(NoVideoImage::NoMemory));
        drop(two);
        assert!(make(&one, &memory).is_ok());

        // Viz hears that one is gone before another takes its room.
        let memory = VideoMemory::of(ONE, 1);
        let at_destroy = Arc::new(Mutex::new(Vec::new()));
        let (used, seen) = (memory.clone(), at_destroy.clone());
        let images = SharedImages::new(move |msg| {
            if matches!(msg, CompositorFrameSinkMsg::DestroySharedImage { .. }) {
                seen.lock().unwrap().push(used.used().images);
            }
            Ok(())
        });
        drop(make(&images, &memory).unwrap());
        assert_eq!(*at_destroy.lock().unwrap(), [1]);
        assert_eq!(memory.used().images, 0);

        // A process's own is half of what Viz lets it have.
        let memory = VideoMemory::new();
        let half = protocol::viz::VIDEO_MEMORY_PER_CLIENT / 2;
        assert_eq!(memory.most_bytes, half);
        assert!(memory.most_images <= protocol::viz::SHARED_IMAGES_PER_CLIENT / 2);
    }

    /// The channel over, what isn't sent is nobody's concern: the
    /// renderer is ending.
    #[test]
    fn a_message_to_a_viz_that_is_gone_is_let_go() {
        let sent = Sent::default();
        let images = SharedImages::new(sender(&sent, Some(SendError::Gone)));
        let buffer = images.take_buffer(8).unwrap();
        drop(images.create(Size::new(2, 1), buffer));
        assert!(sent.lock().unwrap().is_empty());
    }

    /// A message refused is this end's mistake: a test fails.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "refused")]
    fn a_refused_message_is_a_mistake() {
        let sent = Sent::default();
        let images = SharedImages::new(sender(&sent, Some(SendError::Refused)));
        let buffer = images.take_buffer(8).unwrap();
        drop(images.create(Size::new(2, 1), buffer));
    }
}
