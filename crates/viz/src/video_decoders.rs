//! The decoders that the renderer processes have in the GPU process for their
//! videos (Chromium's `media::MojoVideoDecoderService`, and the
//! `GpuMojoMediaClient` that makes what it decodes with): the packets come
//! from a renderer, still compressed, and the pictures stay on the device that
//! Viz draws with, for the renderer to make images of
//! ([`crate::decoded_pictures`]).
//!
//! Each has a thread of its own, as a driver may take seconds over a call, or
//! never come back from one: the other videos, and Viz, go on meanwhile. The IO
//! thread, which reads what the renderers send, never waits for any of them.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::SequenceNumber;
use base::memory::{self, Part};
use bytes::Bytes;
use gfx::Size;
use ipc::LiveTicks;
#[cfg(windows)]
use media_platform::D3d11Device;
use protocol::BoundedBigBuffer;
use protocol::gpu_raster::LentVideo;
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, FromVideoDecoder, MAX_BYTES_ON_THE_WAY, MAX_PACKETS_ON_THE_WAY,
    MAX_PICTURES_HELD, PictureSamples, ToVideoDecoder, VideoCodec, VideoDecoderClientMsg,
    VideoDecoderConfig, VideoDecoderMsg,
};
use protocol::viz::{ChildProcessId, DecodedPictureId, HeldForRaster, VideoDecoderId};

use crate::decoded_pictures::{DecodedPicture, DecodingDevice};
use crate::wgpu_renderer::GpuSharedImages;

/// How many decoders there may be in the process, of all renderers, and as many
/// that use no hardware: a page that has more videos than this decodes the rest by
/// itself. Chromium has 128, and
/// says that 99 in 100 users have no more than 24. NVIDIA's driver is known to
/// lose the device as a process makes its 51st queue that decodes, and each
/// decoder has one.
pub(crate) const MOST_DECODERS: usize = 32;

/// How many pictures of a decoder the GPU may be at before its thread waits for
/// the first: with the next one there already, the GPU has no gap between them,
/// and more make it no faster (Ladybird's `MAX_FRAMES_DECODING`; Chromium's
/// `D3DVideoDecoder` takes four packets).
pub(crate) const MOST_UNFINISHED: usize = 2;

/// A driver that hasn't come back from a call for so long may never: no video
/// is given to it any more, till it does.
const STUCK: Duration = Duration::from_secs(5);

/// Why a decoder can't go on, or not even start, for the log. Its client then
/// goes on with another, if there is one.
pub type CantDecode = Box<dyn std::error::Error + Send + Sync>;

/// Why a decoder doesn't take a packet that another may: the pictures are of
/// another size from there on, and it only knows how to go on from those of its own
/// (Chromium's `AcceleratedVideoDecoder::kConfigChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeChanged;

impl std::fmt::Display for SizeChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the pictures are of another size from here on")
    }
}

impl std::error::Error for SizeChanged {}

/// What decodes on the GPU (Chromium's `media::VideoDecoder`, as
/// `MojoVideoDecoderService` has one), asked by the one thread that it is made
/// on. After an error it is of no use.
///
/// It isn't told of a seek: another is made in its place, as some drivers go
/// wrong when one goes on after that.
pub trait PictureDecoder {
    /// Takes the next packet, which isn't empty, after it was asked for all the
    /// pictures of the one before. If it fails with [`SizeChanged`], another is made
    /// in its place, and sent the packet again.
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode>;

    /// There are no more packets: it gives the pictures that it has left.
    fn finish(&mut self) -> Result<(), CantDecode>;

    /// The next picture, in the order that they are shown in, whose samples may
    /// be yet to come. None if it takes another packet to give one.
    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode>;
}

/// A picture that the GPU was given to decode, and may still be at: what decodes
/// may be sent another packet meanwhile, or dropped, and so may this.
pub trait UnfinishedPicture {
    /// The picture, once its samples are all there.
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode>;
}

/// One whose samples are all there already.
impl UnfinishedPicture for Decoded {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        Ok(*self)
    }
}

/// A picture that was decoded.
pub struct Decoded {
    pub picture: DecodedPicture,
    /// Its packet's: none if it isn't shown.
    pub time: Option<Duration>,
    pub info: DecodedPictureInfo,
}

/// `error`, which a packet came to with a decoder of FFmpeg's, as whoever may make
/// another decoder for it knows it.
#[cfg(any(windows, target_os = "linux", test))]
pub(crate) fn why_not_sent(error: media_ffmpeg::Error) -> CantDecode {
    match error {
        media_ffmpeg::Error::SizeChanged => SizeChanged.into(),
        _ => error.into(),
    }
}

/// `time` for what gives the pictures back with a number: its microseconds, or
/// less than none.
pub(crate) fn timestamp_of(time: Option<Duration>) -> i64 {
    time.map_or(-1, |time| {
        i64::try_from(time.as_micros()).unwrap_or(i64::MAX)
    })
}

/// What [`timestamp_of`] is `timestamp`.
pub(crate) fn time_of(timestamp: i64) -> Option<Duration> {
    u64::try_from(timestamp).ok().map(Duration::from_micros)
}

/// Makes what decodes on the GPU (Chromium's
/// `media::GpuMojoMediaClient::CreateVideoDecoder`), or leaves its pictures there.
pub trait PictureDecoderFactory: Send + Sync {
    /// How many there may be at once on `gpu`, of any codec, for there to be
    /// another of `_codec`: as many as anywhere, but for a driver that is known to go
    /// wrong (`gpu_driver_bug_list`), or to have no decoder of it.
    fn most(&self, _gpu: &wgpu::AdapterInfo, _codec: VideoCodec) -> usize {
        MOST_DECODERS
    }

    /// Whether its driver is another than what draws, or has a device of its own, and is
    /// to be [opened](Self::open) before there is a decoder: the process may be in a
    /// sandbox by then, where there are no files, and no device can be made.
    fn has_driver_to_open(&self) -> bool {
        false
    }

    /// Loads that driver, for the GPU of `_device`, which Viz draws with. Called once at
    /// the most, before any decoder is asked for.
    fn open(&self, _device: &DecodingDevice) {}

    /// The device of its own that it decodes on once it is [open](Self::open), if that is one
    /// that WebGL can be drawn by.
    #[cfg(windows)]
    fn d3d11_device(&self) -> Option<Arc<D3d11Device>> {
        None
    }

    /// Whether a device of its own is lost that it decodes on, whatever became of Viz's.
    fn is_lost(&self) -> bool {
        false
    }

    /// One for a track like `config`, whose pictures are left on `device`, or why
    /// there is none, as for a codec that they aren't for. On the thread that is
    /// to decode by it.
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode>;
}

/// What makes the decoders of a process: none where there are none.
#[derive(Default)]
pub struct PictureDecoderFactories {
    pub hardware: Option<Box<dyn PictureDecoderFactory>>,
    pub software: Option<Box<dyn PictureDecoderFactory>>,
}

/// All decoders of the process, by what they decode by: each has as many as there may
/// be, and one that is stuck keeps no one from the others.
#[derive(Default, Clone)]
pub struct AllVideoDecoders {
    pub hardware: Option<Arc<VideoDecoders>>,
    pub software: Option<Arc<VideoDecoders>>,
}

impl AllVideoDecoders {
    /// Those that `factories` make, as [`VideoDecoders::new`] has them.
    pub fn new(
        images: &Arc<GpuSharedImages>,
        factories: PictureDecoderFactories,
        says_it_decodes: impl Fn(bool) + Clone + Send + Sync + 'static,
    ) -> Self {
        let made = |by, factory: Option<_>| {
            let says_it_decodes = says_it_decodes.clone();
            Some(VideoDecoders::new(
                Arc::clone(images),
                by,
                factory?,
                says_it_decodes,
            ))
        };
        let PictureDecoderFactories { hardware, software } = factories;
        Self {
            hardware: made(DecodedBy::Hardware, hardware),
            software: made(DecodedBy::Software, software),
        }
    }

    fn that_decode(&self, by: DecodedBy) -> Option<&Arc<VideoDecoders>> {
        match by {
            DecodedBy::Hardware => self.hardware.as_ref(),
            DecodedBy::Software => self.software.as_ref(),
        }
    }

    /// Where their pictures are: in one place, whichever it was.
    pub(crate) fn images(&self) -> Option<&Arc<GpuSharedImages>> {
        let any = self.hardware.as_ref().or(self.software.as_ref())?;
        Some(&any.images)
    }
}

/// All decoders of the process that decode by one thing.
pub struct VideoDecoders {
    images: Arc<GpuSharedImages>,
    /// If it isn't the hardware, the GPU's driver has no part in it: whatever became of
    /// that doesn't matter, and it is never said that something is decoded.
    by: DecodedBy,
    factory: Box<dyn PictureDecoderFactory>,
    /// Told that something is decoded on the GPU, before anything is, and that
    /// nothing is any more: not if the GPU was lost meanwhile.
    says_it_decodes: Box<dyn Fn(bool) + Send + Sync>,
    stuck: Duration,
    // Each decoder's thread takes it before and after a call to the driver.
    // Nothing is done while it is held but to say that something is decoded, or
    // that nothing is, so that the last that is said is so.
    state: Mutex<InProcess>,
}

#[derive(Default)]
struct InProcess {
    slots: SequenceNumber<u64>,
    /// How many [`Slot`]s are taken.
    decoders: usize,
    /// How many of them have something on the GPU.
    decoding: usize,
    /// The GPU was lost as something was decoded on it. That may be why, and
    /// Windows itself ends if that happens a few times in a minute: nothing is
    /// decoded here any more.
    lost_the_gpu: bool,
    /// Since when each slot's thread is in a call that the driver has a part
    /// in.
    calls: HashMap<u64, LiveTicks>,
}

impl VideoDecoders {
    /// What `factory` makes decodes the renderers' videos `by` that, and leaves the
    /// pictures on the device that `images` are on. `says_it_decodes` is told
    /// before the driver first has anything to decode, and again once it has
    /// nothing left, if the device is still there: whoever hears of the device,
    /// or of the process, that it has gone then knows what it was doing.
    pub fn new(
        images: Arc<GpuSharedImages>,
        by: DecodedBy,
        factory: Box<dyn PictureDecoderFactory>,
        says_it_decodes: impl Fn(bool) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            images,
            by,
            factory,
            says_it_decodes: Box::new(says_it_decodes),
            stuck: STUCK,
            state: Mutex::default(),
        })
    }

    /// Has the driver loaded that decodes for the device that Viz draws with, if there
    /// is one to load, before the process enters its sandbox. A driver may take the
    /// process down there, as it may when it decodes: so this is said to be that.
    pub fn open_driver(&self) {
        if !self.factory.has_driver_to_open() {
            return;
        }
        let Some(device) = self.images.decoding_device() else {
            return;
        };
        (self.says_it_decodes)(true);
        self.factory.open(&device);
        (self.says_it_decodes)(false);
    }

    /// The device that the driver decodes on, once it is [open](Self::open_driver), for WebGL
    /// to be drawn by it too.
    #[cfg(windows)]
    pub fn d3d11_device(&self) -> Option<Arc<D3d11Device>> {
        self.factory.d3d11_device()
    }

    /// Whether the GPU's driver decodes by it.
    fn has_a_driver(&self) -> bool {
        self.by == DecodedBy::Hardware
    }

    fn state(&self) -> MutexGuard<'_, InProcess> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for one more decoder, of `codec` and pictures of `size`, or why
    /// there is none.
    fn admit(self: &Arc<Self>, codec: VideoCodec, size: Size) -> Result<Slot, &'static str> {
        if !self.by.is_for(codec, size) {
            return Err("its pictures are too small, or too large");
        }
        let gpu = self.images.gpu().ok_or("there is no GPU")?;
        let most = self.factory.most(&gpu.adapter.get_info(), codec);
        if most == 0 {
            return Err("the GPU's driver has no decoder of it, or one known to go wrong");
        }
        let now = LiveTicks::now();
        let mut state = self.state();
        if state.lost_the_gpu {
            return Err("the GPU was lost as it decoded");
        }
        if state
            .calls
            .values()
            .any(|since| now.saturating_since(*since) >= self.stuck)
        {
            return Err("the driver doesn't come back from a call");
        }
        if state.decoders >= most {
            return Err("there are as many as there may be");
        }
        state.decoders = state.decoders.saturating_add(1);
        Ok(Slot {
            number: state.slots.get_next(),
            all: Arc::clone(self),
        })
    }
}

/// One of the decoders that there may be in the process: another's once this
/// one has let go of the GPU, and its client of the pictures that it made no
/// images of.
struct Slot {
    number: u64,
    all: Arc<VideoDecoders>,
}

impl Slot {
    /// `call`, which may take the driver long, or for ever.
    fn call<T>(&self, call: impl FnOnce() -> T) -> T {
        self.all.state().calls.insert(self.number, LiveTicks::now());
        let returned = call();
        self.all.state().calls.remove(&self.number);
        returned
    }

    /// The driver is about to have something to decode on `device`, till this
    /// is dropped.
    fn decoding_on(&self, device: DecodingDevice) -> Decoding {
        let mut state = self.all.state();
        if state.decoding == 0 && self.all.has_a_driver() {
            (self.all.says_it_decodes)(true);
        }
        state.decoding = state.decoding.saturating_add(1);
        Decoding {
            all: Arc::clone(&self.all),
            device,
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.all.state();
        state.decoders = state.decoders.saturating_sub(1);
    }
}

/// A decoder has something on the GPU, or may have.
struct Decoding {
    all: Arc<VideoDecoders>,
    device: DecodingDevice,
}

impl Decoding {
    /// It can't go on. Said before it is dropped: that it is then isn't that
    /// all went well.
    fn failed(&self) {
        if self.all.has_a_driver() && (self.device.is_lost() || self.all.factory.is_lost()) {
            self.all.state().lost_the_gpu = true;
        }
    }
}

impl Drop for Decoding {
    fn drop(&mut self) {
        let mut state = self.all.state();
        state.decoding = state.decoding.saturating_sub(1);
        if state.decoding == 0 && !state.lost_the_gpu && self.all.has_a_driver() {
            (self.all.says_it_decodes)(false);
        }
    }
}

/// How a client is told what its decoders say.
type Tell = Arc<dyn Fn(FromVideoDecoder) + Send + Sync>;

/// How it is given the samples that it asks for.
type Give = Arc<dyn Fn(PictureSamples) + Send + Sync>;

/// A client had one of its decoders do what it can't have, as it knows itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastRoom;

/// The decoders of one renderer process, as the IO thread has them: they are
/// gone once this is dropped, and with them the pictures that the renderer made
/// no images of.
pub struct ClientVideoDecoders {
    process: ChildProcessId,
    all: AllVideoDecoders,
    tell: Tell,
    give: Give,
    /// It has yet to be given what it asked for.
    is_reading: Arc<AtomicBool>,
    /// Those that can go on, and some that can't any more.
    decoders: HashMap<VideoDecoderId, Arc<Decoder>>,
}

/// A client's picture is read, and the client given its samples, if any, as this is
/// dropped: whatever comes of it, it doesn't wait for ever.
struct Reading {
    picture: DecodedPictureId,
    samples: Option<Vec<u8>>,
    give: Give,
    is_reading: Arc<AtomicBool>,
}

impl Reading {
    fn done(mut self, samples: Option<Vec<u8>>) {
        self.samples = samples;
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let samples = self.samples.take();
        // Before it hears, as it may ask for the next at once.
        self.is_reading.store(false, Ordering::Release);
        (self.give)(PictureSamples {
            picture: self.picture,
            samples: samples.and_then(|samples| BoundedBigBuffer::try_new(samples).ok()),
        });
    }
}

impl ClientVideoDecoders {
    /// Of `process`, which `tell` tells what they say, and `give` gives the samples
    /// of their pictures that it asks for.
    pub fn new(
        process: ChildProcessId,
        all: AllVideoDecoders,
        tell: impl Fn(FromVideoDecoder) + Send + Sync + 'static,
        give: impl Fn(PictureSamples) + Send + Sync + 'static,
    ) -> Self {
        Self {
            process,
            all,
            tell: Arc::new(tell),
            give: Arc::new(give),
            is_reading: Arc::default(),
            decoders: HashMap::new(),
        }
    }

    /// Has a decoder do what the renderer says.
    pub fn received(&mut self, msg: ToVideoDecoder) -> Result<(), PastRoom> {
        let ToVideoDecoder { decoder: id, msg } = msg;
        match msg {
            VideoDecoderMsg::Create(config) => return self.create(id, config),
            VideoDecoderMsg::Release { picture } => {
                if let Some(images) = self.all.images() {
                    let id = DecodedPictureId {
                        decoder: id,
                        number: picture,
                    };
                    images.release_decoded_picture(self.process, id);
                }
            }
            VideoDecoderMsg::Read { picture } => {
                return self.read(DecodedPictureId {
                    decoder: id,
                    number: picture,
                });
            }
            VideoDecoderMsg::Decode { time, data } => {
                if let Some(decoder) = self.decoders.get(&id) {
                    let data = data.into_bytes();
                    return decoder.send(Packet { time, data });
                }
            }
            VideoDecoderMsg::Finish => {
                if let Some(decoder) = self.decoders.get(&id) {
                    decoder.finish();
                }
            }
            VideoDecoderMsg::Reset => {
                if let Some(decoder) = self.decoders.get(&id) {
                    decoder.reset();
                }
            }
            VideoDecoderMsg::Close => {
                if let Some(decoder) = self.decoders.remove(&id) {
                    decoder.end();
                }
            }
        }
        Ok(())
    }

    /// Has the samples of the picture `id` read for the client, on a thread of its
    /// own, as that waits for the GPU.
    fn read(&self, id: DecodedPictureId) -> Result<(), PastRoom> {
        if self.is_reading.swap(true, Ordering::AcqRel) {
            return Err(PastRoom);
        }
        let reading = Reading {
            picture: id,
            samples: None,
            give: Arc::clone(&self.give),
            is_reading: Arc::clone(&self.is_reading),
        };
        let images = self.all.images();
        if let Some(picture) =
            images.and_then(|images| images.decoded_picture_to_read(self.process, id))
        {
            let thread = std::thread::Builder::new().name("VideoReadback".into());
            let spawned = thread.spawn(move || {
                let _part = memory::part(Part::Media);
                reading.done(picture.read())
            });
            if let Err(error) = spawned {
                tracing::warn!(%error, "viz: no thread to read a video's picture");
            }
        }
        Ok(())
    }

    /// The pictures of `videos`, which the client may say next that it is done with.
    pub(crate) fn hold(&self, videos: &[LentVideo]) -> HeldForRaster {
        let images = self.all.images();
        let held = |video: &LentVideo| {
            let picture = images?.decoded_picture_to_read(self.process, video.picture)?;
            let picture: Arc<dyn Any + Send + Sync> = Arc::new(picture);
            Some(picture)
        };
        HeldForRaster(videos.iter().map(held).collect())
    }

    fn create(&mut self, id: VideoDecoderId, config: VideoDecoderConfig) -> Result<(), PastRoom> {
        self.decoders.retain(|_, decoder| !decoder.is_over());
        if self.decoders.contains_key(&id) {
            return Err(PastRoom);
        }
        match self.start(id, config) {
            Ok(decoder) => {
                self.decoders.insert(id, decoder);
            }
            Err(reason) => {
                tracing::info!(process = ?self.process, decoder = ?id, reason, "viz: a video isn't decoded here");
                (self.tell)(FromVideoDecoder {
                    decoder: id,
                    msg: VideoDecoderClientMsg::Lost,
                });
            }
        }
        Ok(())
    }

    /// The decoder `id`, on its thread, or why there is none.
    fn start(
        &self,
        id: VideoDecoderId,
        config: VideoDecoderConfig,
    ) -> Result<Arc<Decoder>, &'static str> {
        let all = self.all.that_decode(config.by);
        let all = all.ok_or("no video is, in this process")?;
        let slot = all.admit(config.codec, config.size)?;
        let decoder = Arc::new(Decoder::default());
        all.images.decodes(&decoder);
        let (process, tell) = (self.process, Arc::clone(&self.tell));
        let its_own = Arc::clone(&decoder);
        std::thread::Builder::new()
            .name("VideoDecoder".into())
            .spawn(move || {
                let _part = memory::part(Part::Media);
                let thread = DecoderThread {
                    process,
                    id,
                    config,
                    decoder: its_own,
                    slot: Arc::new(slot),
                    tell,
                    made: None,
                    pictures: SequenceNumber::new(),
                };
                thread.run();
            })
            .map_err(|_| "there is no thread for it")?;
        Ok(decoder)
    }
}

impl Drop for ClientVideoDecoders {
    fn drop(&mut self) {
        for decoder in self.decoders.values() {
            decoder.end();
        }
        if let Some(images) = self.all.images() {
            images.release_decoded_pictures_of(self.process);
        }
    }
}

struct Packet {
    time: Option<Duration>,
    data: Bytes,
}

/// A decoder, as the threads know it that have to do with it: the IO thread
/// brings its packets, its own takes them, and those that let its pictures go
/// give it room for others.
#[derive(Default)]
pub(crate) struct Decoder {
    // Nothing is done while it is held, but to put a picture where its client
    // finds it.
    state: Mutex<State>,
    /// `state` changed in a way that the decoder's thread may wait for.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// Those that its thread has yet to take.
    packets: VecDeque<Packet>,
    /// How long each packet is that the client wasn't told it is done with, the
    /// oldest first: those above, and before them the one that its thread is at
    /// and those that a reset had it drop.
    on_the_way: VecDeque<usize>,
    /// It is done with so many of those, the first.
    done: usize,
    /// How many times it was reset.
    epoch: u64,
    end: End,
    /// How many of its pictures its client has, or Viz has yet to draw.
    held: usize,
    /// It decodes nothing more: its client has closed it, or it can't go on.
    is_over: bool,
    /// The device is gone that its pictures are on.
    is_device_lost: bool,
}

/// Whether more packets come before the next reset.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum End {
    #[default]
    NotYet,
    /// None do, which its thread has yet to hear.
    Said,
    Heard,
}

/// What a decoder's thread has to do next.
enum Next {
    /// To tell the client that it is done with so many packets, which it
    /// dropped.
    TellDone(u32),
    /// To let go of what it decoded by before the last reset.
    Forget,
    Decode {
        packet: Packet,
        epoch: u64,
    },
    Finish {
        epoch: u64,
    },
    /// To wait for the picture that the GPU is at, as there is nothing else to
    /// give it.
    Give {
        epoch: u64,
    },
    LoseDevice,
    End,
}

impl State {
    /// Takes those off the way that the decoder is done with: how many they
    /// are.
    fn take_done(&mut self) -> u32 {
        let done = std::mem::take(&mut self.done).min(self.on_the_way.len());
        self.on_the_way.drain(..done);
        // No more than may be on the way.
        u32::try_from(done).unwrap_or(u32::MAX)
    }

    fn drop_packets(&mut self) {
        self.done = self.done.saturating_add(self.packets.len());
        self.packets.clear();
    }

    /// Whether its client is to have the pictures of `epoch`.
    fn has_use_for(&self, epoch: u64) -> bool {
        !self.is_over && !self.is_device_lost && self.epoch == epoch
    }
}

impl Decoder {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets its thread see what `change` made of its state.
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.changed.notify_one();
    }

    fn send(&self, packet: Packet) -> Result<(), PastRoom> {
        let mut state = self.state();
        // Its client has yet to hear.
        if state.is_over {
            return Ok(());
        }
        let bytes = state
            .on_the_way
            .iter()
            .fold(packet.data.len(), |bytes, len| bytes.saturating_add(*len));
        if state.end != End::NotYet
            || state.on_the_way.len() >= MAX_PACKETS_ON_THE_WAY
            || bytes > MAX_BYTES_ON_THE_WAY
        {
            return Err(PastRoom);
        }
        state.on_the_way.push_back(packet.data.len());
        state.packets.push_back(packet);
        drop(state);
        self.changed.notify_one();
        Ok(())
    }

    fn finish(&self) {
        self.change(|state| {
            if state.end == End::NotYet {
                state.end = End::Said;
            }
        });
    }

    fn reset(&self) {
        self.change(|state| {
            state.drop_packets();
            state.end = End::NotYet;
            // One a message: never near the end of a `u64`.
            state.epoch = state.epoch.saturating_add(1);
        });
    }

    /// It decodes nothing more. Whether it was to, until now.
    fn end(&self) -> bool {
        let mut was_over = false;
        self.change(|state| {
            was_over = std::mem::replace(&mut state.is_over, true);
            state.drop_packets();
        });
        !was_over
    }

    fn is_over(&self) -> bool {
        self.state().is_over
    }

    /// Has its thread let go of the device, which is lost, for Viz to make
    /// another.
    pub(crate) fn lose_device(&self) {
        self.change(|state| state.is_device_lost = true);
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// What its thread has to do next, which has `made` what decodes, or
    /// nothing.
    fn next(&self, made: Option<&Made>) -> Next {
        let mut state = self.state();
        loop {
            if state.is_over {
                return Next::End;
            }
            if state.is_device_lost {
                return Next::LoseDevice;
            }
            let epoch = state.epoch;
            if made.is_some_and(|made| made.epoch != epoch) {
                return Next::Forget;
            }
            if state.done > 0 {
                return Next::TellDone(state.take_done());
            }
            if let Some(packet) = state.packets.pop_front() {
                return Next::Decode { packet, epoch };
            }
            if state.end == End::Said {
                state.end = End::Heard;
                return Next::Finish { epoch };
            }
            if made.is_some_and(|made| !made.unfinished.is_empty()) {
                return Next::Give { epoch };
            }
            state = self.wait(state);
        }
    }

    /// Waits till its client has fewer pictures than it may. False if there is
    /// no use for another of `epoch`.
    fn wait_for_room(&self, epoch: u64) -> bool {
        let mut state = self.state();
        loop {
            if !state.has_use_for(epoch) {
                return false;
            }
            if state.held < MAX_PICTURES_HELD {
                return true;
            }
            state = self.wait(state);
        }
    }

    /// Its thread is done with so many of the packets that it took. How many
    /// that makes, with those behind them that a reset had it drop.
    fn done_with(&self, packets: usize) -> u32 {
        let mut state = self.state();
        state.done = state.done.saturating_add(packets);
        state.take_done()
    }

    /// Its thread has forgotten so many of the packets that it took, which it
    /// is yet to say.
    fn forgot(&self, packets: usize) {
        let mut state = self.state();
        state.done = state.done.saturating_add(packets);
    }
}

/// A picture that a decoder's client has, or Viz has yet to draw.
struct Held(Arc<Decoder>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0
            .change(|state| state.held = state.held.saturating_sub(1));
    }
}

/// What decodes, as a decoder's thread has it.
struct Made {
    /// The epoch of the packets that it was sent.
    epoch: u64,
    /// The pictures that it gave and the client is yet to have, in turn: fewer
    /// than [`MOST_UNFINISHED`], but while the first is waited for.
    unfinished: VecDeque<Unfinished>,
    decoder: Box<dyn PictureDecoder>,
    // Dropped after what it is said of.
    decoding: Decoding,
}

struct Unfinished {
    picture: Box<dyn UnfinishedPicture>,
    /// How many packets are done with once the client has it: a packet is once
    /// all pictures are there that came of it, so that its client knows whether
    /// there are any to come.
    packets: usize,
}

/// What a decoder's thread has.
struct DecoderThread {
    process: ChildProcessId,
    id: VideoDecoderId,
    config: VideoDecoderConfig,
    decoder: Arc<Decoder>,
    slot: Arc<Slot>,
    tell: Tell,
    /// None before the first packet, and after a reset or the last picture:
    /// what is not used takes the GPU's memory all the same.
    made: Option<Made>,
    pictures: SequenceNumber<u64>,
}

impl DecoderThread {
    fn run(mut self) {
        if let Err(error) = self.decode() {
            tracing::warn!(process = ?self.process, decoder = ?self.id, error, "viz: a video's decoder can't go on");
            if let Some(made) = &self.made {
                self.slot.call(|| made.decoding.failed());
            }
            if self.decoder.end() {
                self.tell(VideoDecoderClientMsg::Lost);
            }
        }
        self.forget();
    }

    fn tell(&self, msg: VideoDecoderClientMsg) {
        (self.tell)(FromVideoDecoder {
            decoder: self.id,
            msg,
        });
    }

    /// Tells the client, if it hasn't closed the decoder.
    fn say(&self, msg: VideoDecoderClientMsg) {
        if !self.decoder.is_over() {
            self.tell(msg);
        }
    }

    /// Does what the client says till it closes the decoder.
    fn decode(&mut self) -> Result<(), CantDecode> {
        let done = self.do_all();
        if done.is_err()
            && let Some(epoch) = self.made.as_ref().map(|made| made.epoch)
        {
            // Those of before it failed are as good as any.
            self.give_all(epoch)?;
        }
        done
    }

    fn do_all(&mut self) -> Result<(), CantDecode> {
        loop {
            match self.decoder.next(self.made.as_ref()) {
                Next::End => return Ok(()),
                Next::LoseDevice => return Err("the GPU device was lost".into()),
                Next::Forget => self.forget(),
                Next::TellDone(packets) => self.say(VideoDecoderClientMsg::Taken { packets }),
                Next::Decode { packet, epoch } => {
                    self.send(packet, epoch)?;
                    self.took_packet();
                }
                Next::Finish { epoch } => {
                    if let Some(made) = &mut self.made {
                        self.slot.call(|| made.decoder.finish())?;
                        self.take_pictures(epoch)?;
                        self.give_all(epoch)?;
                    }
                    self.forget();
                    self.say(VideoDecoderClientMsg::Finished { epoch });
                }
                Next::Give { epoch } => {
                    self.give_next(epoch)?;
                }
            }
        }
    }

    /// Has the next packet decoded, and gives the client what that gives.
    fn send(&mut self, packet: Packet, epoch: u64) -> Result<(), CantDecode> {
        // What decodes would take it for the end.
        if packet.data.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.send_to_decoder(&packet, epoch) {
            if !error.is::<SizeChanged>() {
                return Err(error);
            }
            // As after a reset, but that the client has yet to have those of before.
            self.give_all(epoch)?;
            self.forget();
            if !self.decoder.state().has_use_for(epoch) {
                return Ok(());
            }
            // One that isn't made from those needs nothing else. The others fail
            // now: their client decodes them by itself. So does a new one that says
            // the same, or this would never end.
            self.send_to_decoder(&packet, epoch)?;
        }
        // It may be megabytes, and the pictures may have to wait.
        drop(packet);
        self.take_pictures(epoch)
    }

    /// Gives it to what decodes, which is made for it if there is none.
    fn send_to_decoder(&mut self, packet: &Packet, epoch: u64) -> Result<(), CantDecode> {
        let made = match &mut self.made {
            Some(made) => made,
            None => {
                let all = &self.slot.all;
                let device = all.images.decoding_device().ok_or("there is no GPU")?;
                let decoding = self.slot.decoding_on(device.clone());
                let decoder = self.slot.call(|| {
                    let made = all.factory.create(device, &self.config);
                    made.inspect_err(|_| decoding.failed())
                })?;
                self.made.insert(Made {
                    epoch,
                    unfinished: VecDeque::new(),
                    decoder,
                    decoding,
                })
            }
        };
        self.slot.call(|| {
            let _span = trace_event::trace_event!("VideoDecoder::Decode");
            made.decoder.send(&packet.data, packet.time)
        })
    }

    /// Takes the pictures that there are without another packet, and gives the
    /// client all but those that the GPU may be left at.
    fn take_pictures(&mut self, epoch: u64) -> Result<(), CantDecode> {
        while self.decoder.state().has_use_for(epoch)
            && let Some(made) = &mut self.made
            && let Some(picture) = self.slot.call(|| {
                let _span = trace_event::trace_event!("VideoDecoder::Receive");
                made.decoder.receive()
            })?
        {
            made.unfinished.push_back(Unfinished {
                picture,
                packets: 0,
            });
            if made.unfinished.len() >= MOST_UNFINISHED {
                self.give_next(epoch)?;
            }
        }
        Ok(())
    }

    /// It was sent a packet, and asked for the pictures. The client hears that
    /// it is done with it after the last of them.
    fn took_packet(&mut self) {
        let made = self.made.as_mut();
        match made.and_then(|made| made.unfinished.back_mut()) {
            Some(last) => last.packets = last.packets.saturating_add(1),
            None => self.done_with(1),
        }
    }

    fn done_with(&self, packets: usize) {
        let packets = self.decoder.done_with(packets);
        self.say(VideoDecoderClientMsg::Taken { packets });
    }

    /// Waits for the pictures that the GPU is at, and gives them to the client.
    fn give_all(&mut self, epoch: u64) -> Result<(), CantDecode> {
        while self.give_next(epoch)? {}
        Ok(())
    }

    /// Waits for the first of them, and gives it to the client. False if there
    /// is none, or no use for it.
    fn give_next(&mut self, epoch: u64) -> Result<bool, CantDecode> {
        let Some(made) = &mut self.made else {
            return Ok(false);
        };
        if made.unfinished.is_empty() || !self.decoder.wait_for_room(epoch) {
            return Ok(false);
        }
        let Some(Unfinished { picture, packets }) = made.unfinished.pop_front() else {
            return Ok(false);
        };
        let waited = self.slot.call(|| {
            let _span = trace_event::trace_event!("VideoDecoder::Wait");
            picture.wait()
        });
        // There are none after one that never comes.
        let decoded = waited.inspect_err(|_| made.unfinished.clear())?;
        self.give(decoded, epoch);
        if packets > 0 {
            self.done_with(packets);
        }
        Ok(true)
    }

    fn give(&mut self, decoded: Decoded, epoch: u64) {
        let Decoded {
            picture,
            time,
            info,
        } = decoded;
        // It was only needed to make others from.
        let Some(time) = time else {
            return;
        };
        let number = self.pictures.get_next();
        let id = DecodedPictureId {
            decoder: self.id,
            number,
        };
        // Its client is told of no picture that isn't there, and none is left
        // there that it isn't told of: not after it has gone, or has no use for
        // it.
        let mut state = self.decoder.state();
        if !state.has_use_for(epoch) {
            drop(state);
            drop(picture);
            return;
        }
        state.held = state.held.saturating_add(1);
        let picture = picture
            .and_held(Held(Arc::clone(&self.decoder)))
            .and_held_till_image(Arc::clone(&self.slot));
        let images = &self.slot.all.images;
        // One that a decoder of the same number, closed since, left as this.
        let before = images.add_decoded_picture(self.process, id, picture);
        drop(state);
        drop(before);
        self.say(VideoDecoderClientMsg::Picture {
            epoch,
            picture: number,
            time,
            info,
        });
    }

    /// Lets go of what it decodes by, if there is any.
    fn forget(&mut self) {
        if let Some(made) = self.made.take() {
            let unfinished = made.unfinished.iter();
            let packets = unfinished.fold(0, |all: usize, one| all.saturating_add(one.packets));
            self.slot.call(|| drop(made));
            self.decoder.forgot(packets);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
