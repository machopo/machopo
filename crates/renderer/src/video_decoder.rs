//! The decoders that this renderer process has in the GPU process for its
//! videos (Chromium's `media::MojoVideoDecoder`, and the
//! `GpuVideoAcceleratorFactories` that makes them): whoever plays a video sends
//! one the packets, still compressed, and asks it for the pictures. Those stay
//! on the GPU, for Viz to draw, and are known here by their names there.
//!
//! One can end at any time: no hardware may take such a video after all, a
//! driver may fail, or never come back from a call, or the GPU process may go.
//! It is [`Over`] then, and whoever plays the video has another go on: a
//! `<video>`'s player tries [what there is](GpuVideoDecoders::factories), and then
//! decodes it by itself, or waits for the next GPU process if it can't.
//!
//! What the decoders say comes on the renderer's IO thread, whatever its other
//! threads do. None of this waits for the GPU process: whoever asks is told what
//! there is, and woken once there is more.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use base::SequenceNumber;
use base::memory::{self, Part};
use bytes::Bytes;
use compositor::{ClientSharedImage, NoVideoImage, SharedImages, VideoMemory, VideoOnGpu};
use crossbeam_channel::{Sender, bounded};
use gfx::{ImageData, Size};
use ipc::endpoint::Platform;
use media::{
    DecodedInfo, LeftPixels, NoDecoder, PictureOnGpu, VideoConfig, VideoDecoderError, VideoFrame,
    VideoPacket, VideoPixels, left_picture,
};
pub use media::{Sent, Wake};
use protocol::BoundedBigBuffer;
use protocol::control_channel::SendError;
use protocol::frame_sink_channel::VizChannel;
use protocol::video_decoder::{
    DecodedBy, DecodedPictureInfo, FromVideoDecoder, MAX_BYTES_ON_THE_WAY, MAX_PACKET_BYTES,
    MAX_PACKETS_ON_THE_WAY, MAX_PICTURES_HELD, PictureSamples, ToVideoDecoder, VideoCodec,
    VideoDecoderClientMsg, VideoDecoderConfig, VideoDecoderMsg,
};
use protocol::viz::{DecodedPictureId, VideoDecoderId, YuvColorSpace};
use protocol::webgl::VideoConversion;

/// How often it is seen to that the decoders answer.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How many times in a row one may be found not to have answered: ten seconds.
/// Windows takes a GPU that hangs away from everyone after about two and a
/// half, and then the decoder says that it is lost. So this is for a driver that
/// never comes back from a call, and to be sure: whatever the computer has to do
/// besides, a picture doesn't take as long.
///
/// They are counted, not timed: while the computer sleeps, or the process is
/// stopped, no one looks, and what came meanwhile is read before the next time.
const MOST_SILENT_LOOKS: u32 = 10;

/// What a decoder answers who asks for a picture.
pub enum Received {
    Picture(GpuPicture),
    /// There is none without another packet.
    NeedsPacket,
    /// There may soon be one without another packet, though it may take more of
    /// them.
    Working,
}

/// Why a decoder gives no more pictures, though that may say nothing of the video:
/// another decoder may take over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// It can't go on, or not even start.
    Lost,
    /// The GPU process that it was in has gone, whatever it could do.
    Gone,
}

/// A picture on the GPU.
pub struct GpuPicture {
    /// When it is shown, as its packet said.
    pub time: Duration,
    pub info: DecodedPictureInfo,
    pub held: HeldPicture,
}

impl GpuPicture {
    /// As a picture of a track like `config`.
    fn of_track(self, config: &VideoConfig) -> VideoFrame {
        let Self { time, info, held } = self;
        let info = DecodedInfo {
            size: info.size,
            pixel_aspect: info.pixel_aspect,
            matrix: info.matrix,
            is_full_range: info.is_full_range,
        };
        let picture = TrackPicture {
            image: OnceLock::new(),
            held: Arc::new(held),
        };
        VideoFrame::new(config, time, &info, VideoPixels::OnGpu(Arc::new(picture)))
    }
}

/// The way to the decoders: a renderer process's to Viz ([`VizChannel`]), or a
/// test's.
pub trait DecoderChannel: Send + Sync {
    /// Whether there is a GPU process, though none of its channels may be open now.
    fn is_to_gpu_process(&self) -> bool;
    /// The number of the channel that is open, if there is one.
    fn open_channel(&self) -> Option<u64>;
    /// Sends `msg` by channel `channel`: fails once that is over, though another
    /// may have come.
    fn send(&self, channel: u64, msg: &ToVideoDecoder) -> Result<(), SendError>;
}

impl<P: Platform> DecoderChannel for VizChannel<P> {
    fn is_to_gpu_process(&self) -> bool {
        VizChannel::is_to_gpu_process(self)
    }

    fn open_channel(&self) -> Option<u64> {
        VizChannel::open_channel(self)
    }

    fn send(&self, channel: u64, msg: &ToVideoDecoder) -> Result<(), SendError> {
        self.send_video_decoder(channel, msg)
    }
}

/// The decoders of the process: it makes them, and tells each what is said to
/// it.
// Shared by those that play videos, the pictures that are out, the IO thread,
// and the thread that sees to it that the decoders answer.
#[derive(Clone)]
pub struct GpuVideoDecoders(Arc<InProcess>);

struct InProcess {
    channel: Box<dyn DecoderChannel>,
    look_every: Duration,
    // Nothing is done while it is held, and no decoder's state is locked.
    state: Mutex<ProcessState>,
    /// Held by the thread that reads a picture, till it has it: the GPU process reads
    /// one at a time.
    reads: Mutex<()>,
}

#[derive(Default)]
struct ProcessState {
    // Never used again: a picture's decoder may be long gone.
    numbers: SequenceNumber<u64>,
    /// Those that someone has.
    decoders: HashMap<VideoDecoderId, Arc<Decoder>>,
    watch: Watch,
    /// What the GPU process was asked for, and hasn't answered yet: nothing else is
    /// till then.
    reading: Option<Reading>,
    /// Those that wait for a GPU process, if they still do.
    waiting: Vec<Weak<dyn Fn() + Send + Sync>>,
}

/// A picture that is read.
struct Reading {
    channel: u64,
    picture: DecodedPictureId,
    /// To the thread that asked, which may wait no more.
    samples: Sender<Option<Bytes>>,
}

/// Whether a thread sees to it that the decoders answer. It ends by itself, so
/// that none wakes the computer for videos that are paused.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Watch {
    #[default]
    None,
    /// One does, and no decoder has had to answer since it last looked.
    Idle,
    Needed,
}

impl GpuVideoDecoders {
    pub fn new(channel: impl DecoderChannel + 'static) -> Self {
        Self::looking_every(LOOK_EVERY, channel)
    }

    fn looking_every(look_every: Duration, channel: impl DecoderChannel + 'static) -> Self {
        Self(Arc::new(InProcess {
            channel: Box::new(channel),
            look_every,
            state: Mutex::default(),
            reads: Mutex::default(),
        }))
    }

    /// What the GPU process has `image` as, if that is a picture that one of these left
    /// there, for canvases to be drawn with it: one that isn't there is read from memory.
    pub(crate) fn on_gpu(&self, image: &ImageData) -> Option<VideoOnGpu> {
        let left = left_picture(image)?;
        let LeftPixels::OnGpu(picture) = left.pixels else {
            return None;
        };
        let channel = self.0.channel.open_channel()?;
        Some(VideoOnGpu {
            picture: picture.downcast_ref::<TrackPicture>()?.id_by(channel)?,
            conversion: VideoConversion {
                color_space: left.color_space,
                rotation: left.rotation,
                is_flipped: false,
            },
            held: Box::new(picture),
        })
    }

    /// What makes the decoders of a `<video>`'s tracks, in the order that they are to
    /// be tried in: the hardware's, and the system's software where that is used.
    pub fn factories(&self) -> Vec<Arc<dyn media::VideoDecoderFactory>> {
        let that_decode = |by| -> Arc<dyn media::VideoDecoderFactory> {
            let decoders = self.clone();
            Arc::new(TrackDecoders { decoders, by })
        };
        [DecodedBy::Hardware, DecodedBy::Software]
            .map(that_decode)
            .into()
    }

    /// Whether they decode `codec` for sure, before any is made: the system's software
    /// does, where it is used. What the hardware does shows only as it is tried.
    pub fn can_decode(&self, codec: VideoCodec) -> bool {
        let Self(all) = self;
        codec.has_systems_software() && all.channel.is_to_gpu_process()
    }

    /// One for a track of `codec`, of pictures of `size`, for which the file has
    /// `extra_data` before the first packet, that decodes `by` that, if there is one to
    /// try. Whether it can do it turns out later: it is [`Lost`](Over::Lost) then. `wake`
    /// is called whenever it has another answer than before; and if there is none yet, as
    /// [`NoDecoder::Yet`] says.
    pub fn create(
        &self,
        by: DecodedBy,
        codec: VideoCodec,
        size: Size,
        extra_data: &[u8],
        wake: Wake,
    ) -> Result<GpuVideoDecoder, NoDecoder> {
        const NONE: NoDecoder = NoDecoder::Never(media::Error::NotSupported);
        let Self(all) = self;
        let there_is_one = by == DecodedBy::Hardware || codec.has_systems_software();
        if !there_is_one || !by.is_for(codec, size) {
            return Err(NONE);
        }
        let extra_data = BoundedBigBuffer::try_copy_from_slice(extra_data).map_err(|_| NONE)?;
        let config = VideoDecoderConfig {
            by,
            codec,
            extra_data,
            size,
        };
        let mut over = None;
        loop {
            let channel = all.wait_for_channel(over, &wake)?;
            let decoder = all.decoder_by(channel, Arc::clone(&wake));
            decoder.0.tell(VideoDecoderMsg::Create(config.clone()));
            if decoder.0.state().over != Some(Over::Gone) {
                return Ok(decoder);
            }
            // The IO thread has yet to hear that this one has: it isn't tried again, but
            // the next is waited for.
            over = Some(channel);
        }
    }

    /// There is a channel to a GPU process, or it is sure by now that none comes: those
    /// who wait for one hear of it.
    pub fn may_go_on(&self) {
        let Self(all) = self;
        let waiting = std::mem::take(&mut all.state().waiting);
        for wake in waiting.iter().filter_map(Weak::upgrade) {
            wake();
        }
    }

    /// What the GPU process at the other end of channel `channel` says of a
    /// decoder.
    pub fn received(&self, channel: u64, msg: FromVideoDecoder) {
        let Self(all) = self;
        let FromVideoDecoder { decoder: id, msg } = msg;
        // A decoder's pictures go back by its own channel: one that went with the
        // last GPU process is none of the next one's, whatever that says.
        let is_its = |decoder: &&Arc<Decoder>| decoder.channel == channel;
        let decoder = all.state().decoders.get(&id).filter(is_its).cloned();
        match (decoder, msg) {
            (Some(decoder), msg) => decoder.received(msg),
            // No one has it any more, which it had yet to hear.
            (None, VideoDecoderClientMsg::Picture { picture, .. }) => {
                all.release(channel, id, picture);
            }
            (None, _) => {}
        }
    }

    /// The GPU process at the other end of channel `channel` answers who
    /// [reads](HeldPicture::read) a picture.
    pub fn has_read(&self, channel: u64, samples: PictureSamples) {
        let Self(all) = self;
        let PictureSamples { picture, samples } = samples;
        let is_asked =
            |reading: &mut Reading| (reading.channel, reading.picture) == (channel, picture);
        let Some(reading) = all.state().reading.take_if(is_asked) else {
            tracing::debug!(?picture, "a picture that no one reads");
            return;
        };
        let samples = samples.map(BoundedBigBuffer::into_bytes);
        if reading.samples.send(samples).is_err() {
            tracing::debug!(?picture, "a picture took too long to read");
        }
    }

    /// Channel `channel` is over, and the decoders at its other end with it.
    pub fn gone(&self, channel: u64) {
        let reading = self
            .0
            .state()
            .reading
            .take_if(|reading| reading.channel == channel);
        // Whoever waits for it hears.
        drop(reading);
        for decoder in self.0.decoders() {
            if decoder.channel == channel {
                decoder.gone();
            }
        }
    }
}

impl InProcess {
    fn state(&self) -> MutexGuard<'_, ProcessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another decoder at the other end of channel `channel`, which has yet to be told.
    fn decoder_by(self: &Arc<Self>, channel: u64, wake: Wake) -> GpuVideoDecoder {
        let mut state = self.state();
        let id = VideoDecoderId(state.numbers.get_next());
        let decoder = Arc::new(Decoder {
            id,
            channel,
            all: Arc::clone(self),
            wake,
            state: Mutex::default(),
        });
        state.decoders.insert(id, Arc::clone(&decoder));
        GpuVideoDecoder(decoder)
    }

    /// The number of the channel that is open, if that isn't the one that is `over`. If
    /// one may yet come, `wake` is called then.
    fn wait_for_channel(&self, over: Option<u64>, wake: &Wake) -> Result<u64, NoDecoder> {
        let open = || {
            let channel = self.channel.open_channel();
            channel.filter(|channel| Some(*channel) != over)
        };
        if let Some(channel) = open() {
            return Ok(channel);
        }
        {
            let waiting = &mut self.state().waiting;
            // Many may come and go while there is none.
            waiting.retain(|wake| wake.strong_count() > 0);
            waiting.push(Arc::downgrade(wake));
        }
        // It may have come before that was noted.
        match open() {
            Some(channel) => Ok(channel),
            None if self.channel.is_to_gpu_process() => Err(NoDecoder::Yet),
            None => Err(NoDecoder::Never(media::Error::NotSupported)),
        }
    }

    fn decoders(&self) -> Vec<Arc<Decoder>> {
        self.state().decoders.values().cloned().collect()
    }

    /// The decoder `id`, at the other end of channel `channel`, has the texture
    /// of `picture` again once Viz draws it no more.
    fn release(&self, channel: u64, id: VideoDecoderId, picture: u64) {
        let msg = ToVideoDecoder {
            decoder: id,
            msg: VideoDecoderMsg::Release { picture },
        };
        if let Err(error) = self.channel.send(channel, &msg) {
            tracing::trace!(?error, "a picture outlived the GPU process that it is in");
        }
    }

    /// The samples of `picture`, at the other end of channel `channel`, once they
    /// are here ([`HeldPicture::read`]).
    fn read(&self, channel: u64, picture: DecodedPictureId) -> Option<Bytes> {
        let _turn = self.reads.lock().unwrap_or_else(PoisonError::into_inner);
        let (samples, answer) = bounded(1);
        {
            let mut state = self.state();
            // Whoever asked for that has given up.
            if state.reading.is_some() {
                return None;
            }
            state.reading = Some(Reading {
                channel,
                picture,
                samples,
            });
        }
        let _span = trace_event::trace_event!("GpuVideoDecoders::Read");
        tracing::debug!(videos_read = 1, ?picture, "a video's picture read back");
        let msg = ToVideoDecoder {
            decoder: picture.decoder,
            msg: VideoDecoderMsg::Read {
                picture: picture.number,
            },
        };
        if let Err(error) = self.channel.send(channel, &msg) {
            tracing::debug!(?error, "a picture to read went with its process");
            self.state().reading = None;
            return None;
        }
        let limit = self.look_every.saturating_mul(MOST_SILENT_LOOKS);
        answer.recv_timeout(limit).ok().flatten()
    }

    /// It is a decoder's turn to answer, from now on: it is seen to that it
    /// does.
    fn watch(self: &Arc<Self>) {
        let before = std::mem::replace(&mut self.state().watch, Watch::Needed);
        if before != Watch::None {
            return;
        }
        let all = Arc::clone(self);
        let watch = move || {
            let _part = memory::part(Part::Media);
            while all.look() {
                std::thread::sleep(all.look_every);
            }
        };
        let thread = std::thread::Builder::new().name("DecoderWatch".into());
        if let Err(error) = thread.spawn(watch) {
            tracing::warn!(%error, "no one sees to it that the videos' decoders answer");
            self.state().watch = Watch::None;
        }
    }

    /// Looks at each decoder once. False once none had to answer since the last
    /// time.
    fn look(&self) -> bool {
        {
            let mut state = self.state();
            if state.watch == Watch::Idle {
                state.watch = Watch::None;
                return false;
            }
            state.watch = Watch::Idle;
        }
        for decoder in self.decoders() {
            if decoder.look() {
                self.state().watch = Watch::Needed;
            }
        }
        true
    }
}

/// A video's decoder, of the one that plays it, who sends it the packets, and
/// asks it for pictures until it has none.
///
/// Its pictures may be kept for as long as it takes, on any thread, and after it
/// is dropped; but while [`MAX_PICTURES_HELD`] of them are, it gives no other.
pub struct GpuVideoDecoder(Arc<Decoder>);

impl GpuVideoDecoder {
    /// Takes the next packet, in the order that they are decoded in, whose
    /// picture is shown at `time`, if at all. The first is a key.
    pub fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<Sent, Over> {
        let Self(decoder) = self;
        {
            let state = decoder.state();
            if let Some(over) = state.over {
                return Err(over);
            }
            // There is never room for one that is too long.
            if packet.len() <= MAX_PACKET_BYTES && !state.has_room_for(packet.len()) {
                return Ok(Sent::Full);
            }
        }
        match BoundedBigBuffer::try_copy_from_slice(packet) {
            Ok(data) => {
                decoder.change(|state| state.on_the_way.push_back(packet.len()));
                decoder.tell(VideoDecoderMsg::Decode { time, data });
            }
            Err(error) => {
                tracing::info!(decoder = ?decoder.id, %error, "a packet isn't for the GPU process");
                decoder.ends(Over::Lost);
            }
        }
        let over = decoder.state().over;
        over.map_or(Ok(Sent::Taken), Err)
    }

    /// The next picture, in the order that they are shown in. There is none of a
    /// packet that has no time.
    pub fn receive(&mut self) -> Result<Received, Over> {
        let Self(decoder) = self;
        let mut state = decoder.state();
        if let Some(Told {
            picture,
            time,
            info,
        }) = state.told.pop_front()
        {
            let held = HeldPicture {
                decoder: Arc::clone(decoder),
                number: picture,
            };
            return Ok(Received::Picture(GpuPicture { time, info, held }));
        }
        if let Some(over) = state.over {
            return Err(over);
        }
        Ok(if state.is_at_work() {
            Received::Working
        } else {
            Received::NeedsPacket
        })
    }

    /// There are no more packets: it gives the pictures that it has left, and
    /// says [`NeedsPacket`](Received::NeedsPacket) after the last. It takes no
    /// packet until a [`reset`](Self::reset).
    pub fn finish(&mut self) {
        let Self(decoder) = self;
        if decoder.state().end == End::NotYet {
            decoder.change(|state| state.end = End::Said);
            decoder.tell(VideoDecoderMsg::Finish);
        }
    }

    /// What it was sent is forgotten: the next packet is from elsewhere, and a
    /// key.
    pub fn reset(&mut self) {
        let Self(decoder) = self;
        let told = decoder.change(|state| {
            // One a seek: never near the end of a `u64`.
            state.epoch = state.epoch.saturating_add(1);
            state.end = End::NotYet;
            state.take_told()
        });
        decoder.tell(VideoDecoderMsg::Reset);
        decoder.release_all(told);
    }
}

impl Drop for GpuVideoDecoder {
    fn drop(&mut self) {
        let Self(decoder) = self;
        decoder.all.state().decoders.remove(&decoder.id);
        let told = decoder.change(|state| {
            state.ends(Over::Lost);
            state.take_told()
        });
        decoder.tell(VideoDecoderMsg::Close);
        decoder.release_all(told);
    }
}

/// Makes the decoders of `<video>`s' tracks that decode by one thing.
struct TrackDecoders {
    decoders: GpuVideoDecoders,
    by: DecodedBy,
}

impl media::VideoDecoderFactory for TrackDecoders {
    fn can_decode(&self, config: &VideoConfig) -> bool {
        let Self { decoders, by } = self;
        let codec = codec_of(config);
        // The hardware may refuse any.
        *by == DecodedBy::Software && decoders.can_decode(codec) && by.is_for(codec, config.size)
    }

    fn create(
        &self,
        config: &VideoConfig,
        wake: Wake,
    ) -> Result<Box<dyn media::VideoDecoder>, NoDecoder> {
        let Self { decoders, by } = self;
        let codec = codec_of(config);
        let decoder = decoders.create(*by, codec, config.size, &config.extra_data, wake)?;
        let config = config.clone();
        Ok(Box::new(TrackDecoder { decoder, config }))
    }
}

fn codec_of(config: &VideoConfig) -> VideoCodec {
    match config.codec {
        media::VideoCodec::H264 => VideoCodec::H264,
        media::VideoCodec::Vp9 => VideoCodec::Vp9,
    }
}

/// A decoder of a `<video>`'s.
struct TrackDecoder {
    decoder: GpuVideoDecoder,
    config: VideoConfig,
}

impl From<Over> for VideoDecoderError {
    fn from(over: Over) -> Self {
        match over {
            Over::Lost => Self::Lost,
            Over::Gone => Self::Gone,
        }
    }
}

impl media::VideoDecoder for TrackDecoder {
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError> {
        Ok(self.decoder.send(&packet.data, packet.time)?)
    }

    fn receive(&mut self) -> Result<media::Received, VideoDecoderError> {
        Ok(match self.decoder.receive()? {
            Received::Picture(picture) => media::Received::Picture(picture.of_track(&self.config)),
            Received::NeedsPacket => media::Received::NeedsPacket,
            Received::Working => media::Received::Working,
        })
    }

    fn finish(&mut self) {
        self.decoder.finish();
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn most_held(&self) -> usize {
        MAX_PICTURES_HELD
    }
}

/// What the picture of a decoder is its client's by: dropped, it is the
/// decoder's again. If it is made an image, that is once Viz is told that the
/// image has gone (`SharedImages::create_decoded` holds this till then).
pub struct HeldPicture {
    decoder: Arc<Decoder>,
    number: u64,
}

impl HeldPicture {
    /// What it is to be made an image by.
    pub fn id(&self) -> DecodedPictureId {
        DecodedPictureId {
            decoder: self.decoder.id,
            number: self.number,
        }
    }

    /// Its samples, brought back from the GPU, as [`PictureSamples`] has them. `None`
    /// if the GPU process is gone, or takes as long as a decoder may; none is asked
    /// for after that till it has answered.
    ///
    /// Waits, for a few milliseconds if all is well, and for whatever the GPU was
    /// given before, and the other threads that read one.
    pub fn read(&self) -> Option<Bytes> {
        self.decoder.all.read(self.decoder.channel, self.id())
    }
}

impl Drop for HeldPicture {
    fn drop(&mut self) {
        let Self { decoder, number } = self;
        decoder.change(|state| state.held = state.held.saturating_sub(1));
        decoder.all.release(decoder.channel, decoder.id, *number);
    }
}

/// A picture of a `<video>`'s.
pub(crate) struct TrackPicture {
    /// Viz makes an image of it once: that is this one for as long as the player
    /// has the picture, which may be shown, then not, and then again (the video
    /// is paused while it is one of the next, and goes on).
    image: OnceLock<ClientSharedImage>,
    // The image has it too, and whichever goes last gives it back.
    held: Arc<HeldPicture>,
}

impl TrackPicture {
    /// That of `picture`, if it is on the GPU.
    pub(crate) fn of(picture: &VideoFrame) -> Option<&Self> {
        match &picture.pixels {
            VideoPixels::OnGpu(picture) => picture.downcast_ref(),
            VideoPixels::InMemory(_) => None,
        }
    }

    /// What it is known by in the GPU process that `channel` goes to, if it is there.
    pub(crate) fn id_by(&self, channel: u64) -> Option<DecodedPictureId> {
        (self.held.decoder.channel == channel).then(|| self.held.id())
    }

    /// The image that it is, one of `images`: those of the player's one way to
    /// the screen, whichever time this is.
    pub(crate) fn image(
        &self,
        images: &Arc<SharedImages>,
        memory: &Arc<VideoMemory>,
        color_space: YuvColorSpace,
    ) -> Result<ClientSharedImage, NoVideoImage> {
        if let Some(image) = self.image.get() {
            return Ok(image.clone());
        }
        let held = Arc::clone(&self.held);
        let image = images.create_decoded(memory, held.id(), color_space, held)?;
        Ok(self.image.get_or_init(|| image).clone())
    }
}

impl PictureOnGpu for TrackPicture {
    fn copy(&self) -> Option<Box<[u8]>> {
        // `PictureSamples` has them as this is to: nothing is copied if they came in one
        // piece.
        let samples = self.held.read()?;
        Some(Vec::from(samples).into_boxed_slice())
    }
}

/// A decoder in the GPU process, as the threads here know it.
struct Decoder {
    id: VideoDecoderId,
    /// The channel by which it is told and heard.
    channel: u64,
    all: Arc<InProcess>,
    wake: Wake,
    // Nothing is done while it is held.
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// How long each packet is that it hasn't said it is done with, the oldest
    /// first.
    on_the_way: VecDeque<usize>,
    /// How many times it was reset.
    epoch: u64,
    end: End,
    /// The pictures that it told of which weren't asked for yet.
    told: VecDeque<Told>,
    /// How many of its pictures it doesn't have back: those, and the ones that
    /// were given to who asked.
    held: usize,
    /// Why it can't go on, or nobody has it any more.
    over: Option<Over>,
    /// How many times in a row it was found not to have answered.
    silent_looks: u32,
}

/// Whether more packets come before the next reset.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum End {
    #[default]
    NotYet,
    /// None do, and it may have pictures left.
    Said,
    /// It has none left.
    Reached,
}

struct Told {
    picture: u64,
    time: Duration,
    info: DecodedPictureInfo,
}

impl State {
    fn has_room_for(&self, len: usize) -> bool {
        let bytes = self
            .on_the_way
            .iter()
            .fold(len, |bytes, len| bytes.saturating_add(*len));
        self.end == End::NotYet
            && self.on_the_way.len() < MAX_PACKETS_ON_THE_WAY
            && bytes <= MAX_BYTES_ON_THE_WAY
    }

    /// Whether there may be more to come from it without another packet.
    fn is_at_work(&self) -> bool {
        !self.on_the_way.is_empty() || self.end == End::Said
    }

    /// Whether it is its turn: nothing here keeps it from saying something.
    fn has_to_answer(&self) -> bool {
        self.is_at_work() && self.held < MAX_PICTURES_HELD && self.over.is_none()
    }

    /// It goes no further, for this if not for something else before.
    fn ends(&mut self, over: Over) {
        self.over.get_or_insert(over);
    }

    fn take_told(&mut self) -> VecDeque<Told> {
        self.held = self.held.saturating_sub(self.told.len());
        std::mem::take(&mut self.told)
    }
}

impl Decoder {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does `change`, after which it may be its turn, which is counted from
    /// then.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state();
        let had_to_answer = state.has_to_answer();
        let changed = change(&mut state);
        let is_its_turn = !had_to_answer && state.has_to_answer();
        if is_its_turn {
            state.silent_looks = 0;
        }
        drop(state);
        if is_its_turn {
            self.all.watch();
        }
        changed
    }

    /// Sends it `msg`: it is over if that doesn't get there.
    fn tell(&self, msg: VideoDecoderMsg) {
        let msg = ToVideoDecoder {
            decoder: self.id,
            msg,
        };
        if let Err(error) = self.all.channel.send(self.channel, &msg) {
            tracing::debug!(decoder = ?self.id, ?error, "a video's decoder isn't reached");
            self.ends(match error {
                SendError::Gone => Over::Gone,
                SendError::Refused => Over::Lost,
            });
        }
    }

    /// It is of no use any more, but for the pictures that it told of.
    fn ends(&self, over: Over) {
        self.change(|state| state.ends(over));
    }

    fn release_all(&self, told: VecDeque<Told>) {
        for Told { picture, .. } in told {
            self.all.release(self.channel, self.id, picture);
        }
    }

    fn received(&self, msg: VideoDecoderClientMsg) {
        let of_no_use = self.change(|state| {
            state.silent_looks = 0;
            match msg {
                VideoDecoderClientMsg::Taken { packets } => {
                    let packets = usize::try_from(packets).unwrap_or(usize::MAX);
                    let taken = packets.min(state.on_the_way.len());
                    state.on_the_way.drain(..taken);
                }
                VideoDecoderClientMsg::Picture {
                    epoch,
                    picture,
                    time,
                    info,
                } => {
                    if state.over.is_some() || epoch != state.epoch {
                        return Some(picture);
                    }
                    state.held = state.held.saturating_add(1);
                    state.told.push_back(Told {
                        picture,
                        time,
                        info,
                    });
                }
                VideoDecoderClientMsg::Finished { epoch } => {
                    if epoch == state.epoch && state.end == End::Said {
                        state.end = End::Reached;
                    }
                }
                VideoDecoderClientMsg::Lost => {
                    tracing::info!(decoder = ?self.id, "a video isn't decoded by the GPU process");
                    state.ends(Over::Lost);
                }
            }
            None
        });
        if let Some(picture) = of_no_use {
            self.all.release(self.channel, self.id, picture);
        }
        (self.wake)();
    }

    /// The GPU process has gone, and its pictures with it.
    fn gone(&self) {
        self.change(|state| {
            state.ends(Over::Gone);
            state.take_told();
        });
        (self.wake)();
    }

    /// Sees whether it has to answer. It isn't waited for any more if it had to
    /// each time for too long.
    fn look(&self) -> bool {
        let mut state = self.state();
        if !state.has_to_answer() {
            return false;
        }
        state.silent_looks = state.silent_looks.saturating_add(1);
        if state.silent_looks <= MOST_SILENT_LOOKS {
            return true;
        }
        state.ends(Over::Lost);
        drop(state);
        tracing::warn!(decoder = ?self.id, "a video's decoder in the GPU process doesn't answer");
        (self.wake)();
        false
    }
}

#[cfg(test)]
pub(crate) mod tests;
