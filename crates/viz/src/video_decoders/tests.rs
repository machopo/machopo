//! The decoders with one in the driver's place that does what its packets say,
//! and leaves real textures on the process's device.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, Weak};
use std::time::Instant;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use gfx::Rect;
use protocol::BoundedBigBuffer;
use protocol::viz::{YuvColorSpace, YuvMatrix, YuvRange};

use super::*;
use crate::wgpu_renderer::drawing_tests::{self, SINK, gpu};
use crate::{DecodedPlanes, DirectRenderer as _, Display, WgpuRenderer};

/// How long a test waits for what is to come.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long for what isn't to.
const A_WHILE: Duration = Duration::from_millis(50);
/// Room for all that is said in a test before it listens.
const PLENTY: usize = 1024;

const RENDERER: ChildProcessId = ChildProcessId(7);
const OTHER: ChildProcessId = ChildProcessId(8);
const SIZE: Size = Size::new(640, 360);
const COLORS: YuvColorSpace = YuvColorSpace {
    matrix: YuvMatrix::Bt709,
    range: YuvRange::Limited,
};

/// What a packet has the [`Fake`] do, in its first byte.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Does {
    /// It gives as many pictures as the second byte says.
    Gives,
    /// It gives them once it is told that no more packets come.
    Keeps,
    /// It comes back from the call only as the test lets it, and gives one.
    Waits,
    /// It gives them at once, but the GPU is done with each only as the test lets
    /// it.
    TakesLong,
    /// It gives one that never comes.
    NeverComes,
    /// What decodes it is let go of only as the test lets it.
    WaitsToGo,
    /// The call fails.
    Fails,
    /// It fails as the test lets it come back.
    WaitsToFail,
    /// It gives one, and fails when it is asked for another.
    FailsAfterOne,
    /// It fails as it is told that no more packets come.
    FailsAtTheEnd,
    /// It is of another size than the packets before: it gives them if there was none,
    /// and else says so.
    IsOfAnotherSize,
    /// It is said to be of another size, even if there was no packet before.
    IsOfNoSize,
    /// The device is gone, as Windows has it when a driver fails, and the call
    /// fails.
    #[cfg(windows)]
    LosesTheDevice,
}

/// What was done, in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Did {
    /// The browser was told whether anything is decoded.
    Said(bool),
    Opened,
    Made,
    Sent,
    Finished,
    Dropped,
    /// The driver was called, and no one would have known had it not come back.
    Unwatched,
}

/// What stands in for the driver, and for what it is asked by.
#[derive(Clone)]
struct FakeDriver {
    did: Sender<Did>,
    /// Held weakly by each picture that it has yet to have back.
    pictures: Arc<()>,
    /// A call that waits says so, and waits for the test to say that it may
    /// come back.
    waits: Sender<()>,
    goes_on: Receiver<()>,
    /// How many decoders it is good for at once.
    most: Arc<AtomicUsize>,
    /// And if the next is of VP9.
    most_with_vp9: Arc<AtomicUsize>,
    /// Whether it is to be opened first.
    is_to_open: Arc<AtomicBool>,
    /// Whether what it decodes on is lost, which isn't Viz's device.
    is_lost: Arc<AtomicBool>,
    all: Arc<OnceLock<Weak<VideoDecoders>>>,
}

impl FakeDriver {
    /// It is called: as all calls to it are, one that is known of.
    fn called(&self) {
        let all = self.all.get().and_then(Weak::upgrade).unwrap();
        if all.state().calls.is_empty() {
            self.did.send(Did::Unwatched).ok();
        }
    }
}

/// What a track says that the driver has no decoder for.
const NONE_FOR_IT: &[u8] = &[1];
/// What one says that the driver fails to make one for, and takes the device
/// with it.
#[cfg(windows)]
const LOSES_THE_DEVICE: &[u8] = &[2];

impl PictureDecoderFactory for FakeDriver {
    fn most(&self, _: &wgpu::AdapterInfo, codec: VideoCodec) -> usize {
        let most = match codec {
            VideoCodec::H264 => &self.most,
            VideoCodec::Vp9 => &self.most_with_vp9,
        };
        most.load(Ordering::SeqCst)
    }

    fn has_driver_to_open(&self) -> bool {
        self.is_to_open.load(Ordering::SeqCst)
    }

    fn open(&self, _: &DecodingDevice) {
        self.did.send(Did::Opened).unwrap();
    }

    fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::SeqCst)
    }

    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        self.called();
        #[cfg(windows)]
        if config.extra_data[..] == *LOSES_THE_DEVICE {
            viz_platform::windows::test_decoder::remove_device(device.device())?;
        }
        if !config.extra_data.is_empty() {
            return Err("the driver has none for such a track".into());
        }
        self.did.send(Did::Made)?;
        Ok(Box::new(Fake {
            driver: self.clone(),
            device,
            pictures: VecDeque::new(),
            kept: VecDeque::new(),
            takes_long: false,
            never_comes: false,
            waits_to_go: false,
            fails: false,
            fails_at_the_end: false,
            has_a_size: false,
        }))
    }
}

/// Where none is to be opened, or asked for a decoder.
pub(crate) struct NoDriver;

impl PictureDecoderFactory for NoDriver {
    fn has_driver_to_open(&self) -> bool {
        true
    }

    fn open(&self, _: &DecodingDevice) {
        panic!("opened")
    }

    fn create(
        &self,
        _: DecodingDevice,
        _: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        panic!("asked for a decoder")
    }
}

struct Fake {
    driver: FakeDriver,
    device: DecodingDevice,
    /// The times of the pictures to give.
    pictures: VecDeque<Option<Duration>>,
    /// And of those to give at the end.
    kept: VecDeque<Option<Duration>>,
    takes_long: bool,
    never_comes: bool,
    waits_to_go: bool,
    fails: bool,
    fails_at_the_end: bool,
    /// It was sent something before.
    has_a_size: bool,
}

impl FakeDriver {
    fn wait(&self) -> Result<(), CantDecode> {
        self.waits.send(())?;
        self.goes_on.recv_timeout(TIMEOUT)?;
        Ok(())
    }
}

/// What a [`Fake`] gives, which it may still be at.
struct FakePicture {
    decoded: Decoded,
    driver: FakeDriver,
    takes_long: bool,
    never_comes: bool,
}

impl UnfinishedPicture for FakePicture {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        self.driver.called();
        if self.takes_long {
            self.driver.wait()?;
        }
        if self.never_comes {
            return Err("the picture never comes".into());
        }
        Ok(self.decoded)
    }
}

impl PictureDecoder for Fake {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        self.driver.called();
        self.driver.did.send(Did::Sent)?;
        assert!(self.pictures.is_empty(), "asked for them all before");
        let count = usize::from(packet.get(1).copied().unwrap_or(1));
        let times = std::iter::repeat_n(time, count);
        let is = |does: Does| packet[0] == does as u8;
        if is(Does::Fails) {
            return Err("the driver fails".into());
        }
        let had_a_size = std::mem::replace(&mut self.has_a_size, true);
        if is(Does::IsOfNoSize) || is(Does::IsOfAnotherSize) && had_a_size {
            return Err(SizeChanged.into());
        }
        #[cfg(windows)]
        if is(Does::LosesTheDevice) {
            viz_platform::windows::test_decoder::remove_device(self.device.device())?;
            return Err("the device is gone".into());
        }
        if is(Does::Keeps) {
            self.kept.extend(times);
            return Ok(());
        }
        if is(Does::Waits) || is(Does::WaitsToFail) {
            self.driver.wait()?;
        }
        if is(Does::WaitsToFail) {
            return Err("the driver fails".into());
        }
        self.takes_long = is(Does::TakesLong);
        self.never_comes = is(Does::NeverComes);
        self.waits_to_go = is(Does::WaitsToGo);
        self.fails = is(Does::FailsAfterOne);
        self.fails_at_the_end = is(Does::FailsAtTheEnd);
        self.pictures.extend(times);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.driver.called();
        self.driver.did.send(Did::Finished)?;
        if self.fails_at_the_end {
            return Err("the driver fails".into());
        }
        self.pictures.append(&mut self.kept);
        Ok(())
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test's decoder's, which nothing counts"
    )]
    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        self.driver.called();
        let Some(time) = self.pictures.pop_front() else {
            if self.fails {
                return Err("the driver fails".into());
            }
            return Ok(None);
        };
        let held = Arc::downgrade(&self.driver.pictures);
        let plane = |format, side| {
            let descriptor = wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            };
            self.device.device().create_texture(&descriptor)
        };
        let planes = DecodedPlanes::Apart {
            y: &plane(wgpu::TextureFormat::R8Unorm, 8),
            uv: &plane(wgpu::TextureFormat::Rg8Unorm, 4),
        };
        let picture = self.device.picture(planes, Rect::new(0, 0, 8, 6), held);
        let decoded = Decoded {
            picture: picture.ok_or("no picture")?,
            time,
            info: INFO,
        };
        Ok(Some(Box::new(FakePicture {
            decoded,
            driver: self.driver.clone(),
            takes_long: self.takes_long,
            never_comes: self.never_comes,
        })))
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.driver.called();
        if self.waits_to_go {
            self.driver.wait().ok();
        }
        self.driver.did.send(Did::Dropped).ok();
    }
}

const INFO: DecodedPictureInfo = DecodedPictureInfo {
    size: Size::new(8, 6),
    pixel_aspect: Some((4, 3)),
    matrix: 1,
    is_full_range: false,
};

/// Decoders, and what a test knows of what stands in for their driver.
struct Fakes {
    by: DecodedBy,
    all: Arc<VideoDecoders>,
    did: Receiver<Did>,
    pictures: Arc<()>,
    waits: Receiver<()>,
    goes_on: Sender<()>,
    /// How many decoders its driver is good for.
    most: Arc<AtomicUsize>,
    /// And if the next is of VP9.
    most_with_vp9: Arc<AtomicUsize>,
    /// And whether it is to be opened first.
    is_to_open: Arc<AtomicBool>,
    /// And whether what it decodes on is lost.
    is_lost: Arc<AtomicBool>,
}

impl Fakes {
    /// Those that decode `by` that, and take the driver for stuck after so long.
    fn new(images: &Arc<GpuSharedImages>, by: DecodedBy, stuck: Duration) -> Self {
        let (says, did) = bounded(PLENTY);
        let (waiting, waits) = bounded(PLENTY);
        let (go_on, goes_on) = bounded(PLENTY);
        let pictures = Arc::default();
        let [most, most_with_vp9] = [(); 2].map(|()| Arc::new(AtomicUsize::new(MOST_DECODERS)));
        let is_to_open = Arc::<AtomicBool>::default();
        let is_lost = Arc::<AtomicBool>::default();
        let of = Arc::new(OnceLock::new());
        let driver = FakeDriver {
            did: says.clone(),
            pictures: Arc::clone(&pictures),
            waits: waiting,
            goes_on,
            most: Arc::clone(&most),
            most_with_vp9: Arc::clone(&most_with_vp9),
            is_to_open: Arc::clone(&is_to_open),
            is_lost: Arc::clone(&is_lost),
            all: Arc::clone(&of),
        };
        let mut all =
            VideoDecoders::new(Arc::clone(images), by, Box::new(driver), move |decodes| {
                says.send(Did::Said(decodes)).unwrap();
            });
        Arc::get_mut(&mut all).unwrap().stuck = stuck;
        of.set(Arc::downgrade(&all)).unwrap();
        Self {
            by,
            all,
            did,
            pictures,
            waits,
            goes_on: go_on,
            most,
            most_with_vp9,
            is_to_open,
            is_lost,
        }
    }

    fn did(&self) -> Vec<Did> {
        self.did.try_iter().collect()
    }

    /// How many pictures' textures the driver has yet to have back.
    fn pictures(&self) -> usize {
        Arc::weak_count(&self.pictures)
    }

    fn decoders(&self) -> usize {
        self.all.state().decoders
    }
}

/// The GPU process, as far as its decoders know.
struct Process {
    display: Display<WgpuRenderer>,
    images: Arc<GpuSharedImages>,
    fakes: Fakes,
    // The device is the process's, and one of these tests loses it.
    _gpu: MutexGuard<'static, ()>,
}

impl Deref for Process {
    type Target = Fakes;

    fn deref(&self) -> &Fakes {
        &self.fakes
    }
}

impl Process {
    fn new() -> Self {
        Self::that_decodes(DecodedBy::Hardware, STUCK)
    }

    /// One that takes a driver for stuck after so long.
    fn stuck_after(stuck: Duration) -> Self {
        Self::that_decodes(DecodedBy::Hardware, stuck)
    }

    fn that_decodes(by: DecodedBy, stuck: Duration) -> Self {
        let gpu = gpu();
        let images = GpuSharedImages::new();
        let renderer = WgpuRenderer::offscreen(Size::new(4, 4), Arc::clone(&images)).unwrap();
        let mut display = Display::new(renderer, SINK);
        display.add_frame_sink(SINK, ChildProcessId::BROWSER);
        Self {
            display,
            fakes: Fakes::new(&images, by, stuck),
            images,
            _gpu: gpu,
        }
    }

    fn client(&self, process: ChildProcessId) -> Client {
        let all = Some(Arc::clone(&self.all));
        let (hardware, software) = match self.by {
            DecodedBy::Hardware => (all, None),
            DecodedBy::Software => (None, all),
        };
        let mut client = Client::new(process, AllVideoDecoders { hardware, software });
        client.by = self.by;
        client
    }

    /// Makes an image of a picture that a decoder of `process`'s left, as Viz
    /// does.
    fn image(
        &self,
        process: ChildProcessId,
        decoder: u64,
        number: u64,
    ) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        let id = DecodedPictureId {
            decoder: VideoDecoderId(decoder),
            number,
        };
        self.images.take_decoded_picture(process, id, COLORS)
    }

    /// The driver's in a call that it doesn't come back from.
    fn wait_for_a_call_that_waits(&self) {
        self.waits.recv_timeout(TIMEOUT).unwrap();
    }

    fn let_it_go_on(&self) {
        self.goes_on.send(()).unwrap();
    }

    fn wait_until(&self, what: &str, is_so: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !is_so(self) {
            assert!(started.elapsed() < TIMEOUT, "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// What images that are gone held is given back.
    fn wait_until_the_gpu_has_read_all(&self) {
        self.wait_until("the GPU has read all", |process| {
            !process.display.renderer().still_reads()
        });
    }

    /// Its device was lost, as Windows has it removed when a driver fails. Another is made
    /// for the next test once nothing holds this one: a decoder's thread is over a
    /// little before all that it had is gone. The driver may have none to give for a
    /// moment too, as many processes ask for theirs.
    #[cfg(any(windows, target_os = "macos"))]
    fn end_with_its_device(self) {
        let found_no_gpu = self.display.renderer().found_no_gpu();
        let Self {
            mut display,
            images,
            fakes,
            _gpu,
        } = self;
        display.shutdown();
        drop((display, images, fakes));
        let started = Instant::now();
        loop {
            let mut next =
                WgpuRenderer::offscreen(Size::new(4, 4), GpuSharedImages::new()).unwrap();
            if found_no_gpu || !next.found_no_gpu() {
                break;
            }
            assert!(started.elapsed() < TIMEOUT, "the GPU is there again");
            // The CPU's would be the process's from now on.
            next.shutdown();
        }
    }

    /// Nothing is left of any decoder.
    fn wait_until_all_is_over(&self) {
        self.wait_until("their threads end", |process| process.decoders() == 0);
        self.wait_until_the_gpu_has_read_all();
        let state = self.all.state();
        assert_eq!(state.decoding, 0);
        assert!(state.calls.is_empty());
        assert_eq!(self.pictures(), 0);
    }
}

/// A renderer process, as its decoders know it.
struct Client {
    decoders: ClientVideoDecoders,
    /// What those that it makes from now on decode by.
    by: DecodedBy,
    told: Receiver<FromVideoDecoder>,
    /// The samples that it asked for, and whether it was still to be given them as it
    /// was: it couldn't have asked for more then.
    given: Receiver<(PictureSamples, bool)>,
}

impl Client {
    fn new(process: ChildProcessId, all: AllVideoDecoders) -> Self {
        let (tell, told) = bounded(PLENTY);
        let (give, given) = bounded(PLENTY);
        // Whoever isn't there to hear has gone.
        let tell = move |msg| drop(tell.send(msg));
        let is_reading = Arc::new(OnceLock::<Arc<AtomicBool>>::new());
        let of_it = Arc::clone(&is_reading);
        let give = move |samples| {
            let is_reading = of_it.get().unwrap().load(Ordering::SeqCst);
            drop(give.send((samples, is_reading)));
        };
        let decoders = ClientVideoDecoders::new(process, all, tell, give);
        is_reading.set(Arc::clone(&decoders.is_reading)).unwrap();
        Self {
            decoders,
            by: DecodedBy::Hardware,
            told,
            given,
        }
    }

    fn send(&mut self, decoder: u64, msg: VideoDecoderMsg) -> Result<(), PastRoom> {
        self.decoders.received(ToVideoDecoder {
            decoder: VideoDecoderId(decoder),
            msg,
        })
    }

    fn create_as(&mut self, decoder: u64, size: Size, extra_data: &[u8]) -> Result<(), PastRoom> {
        let extra_data = BoundedBigBuffer::try_copy_from_slice(extra_data).unwrap();
        let config = VideoDecoderConfig {
            by: self.by,
            codec: VideoCodec::H264,
            extra_data,
            size,
        };
        self.send(decoder, VideoDecoderMsg::Create(config))
    }

    fn create(&mut self, decoder: u64) {
        assert_eq!(self.create_as(decoder, SIZE, &[]), Ok(()));
    }

    /// Whether there is a decoder of that number now, as there may be.
    fn creates(&mut self, decoder: u64) -> bool {
        self.creates_one_of(VideoCodec::H264, decoder)
    }

    fn creates_one_of(&mut self, codec: VideoCodec, decoder: u64) -> bool {
        let config = VideoDecoderConfig {
            by: self.by,
            codec,
            extra_data: BoundedBigBuffer::default(),
            size: SIZE,
        };
        self.tell(decoder, VideoDecoderMsg::Create(config));
        // It says that it can't before `received` returns.
        self.told.try_recv().is_err()
    }

    fn decode_all(
        &mut self,
        decoder: u64,
        time: Option<u64>,
        data: Vec<u8>,
    ) -> Result<(), PastRoom> {
        let time = time.map(Duration::from_millis);
        let data = BoundedBigBuffer::try_new(data).unwrap();
        self.send(decoder, VideoDecoderMsg::Decode { time, data })
    }

    fn try_decode(&mut self, decoder: u64, time: u64, does: Does) -> Result<(), PastRoom> {
        self.decode_all(decoder, Some(time), vec![does as u8])
    }

    fn decode(&mut self, decoder: u64, time: u64, does: Does, count: u8) {
        let packet = vec![does as u8, count];
        assert_eq!(self.decode_all(decoder, Some(time), packet), Ok(()));
    }

    /// What one of its decoders can always be told.
    fn tell(&mut self, decoder: u64, msg: VideoDecoderMsg) {
        assert_eq!(self.send(decoder, msg), Ok(()));
    }

    fn release(&mut self, decoder: u64, picture: u64) {
        self.tell(decoder, VideoDecoderMsg::Release { picture });
    }

    /// The samples that it is given as it asks for those of a picture.
    fn read(&mut self, decoder: u64, picture: u64) -> Option<Vec<u8>> {
        self.tell(decoder, VideoDecoderMsg::Read { picture });
        self.is_given(decoder, picture)
    }

    /// What it asked for before.
    fn is_given(&self, decoder: u64, picture: u64) -> Option<Vec<u8>> {
        let (given, is_reading) = self.given.recv_timeout(TIMEOUT).unwrap();
        assert!(!is_reading, "it may ask for the next");
        let of = (given.picture.decoder.0, given.picture.number);
        assert_eq!(of, (decoder, picture));
        given.samples.map(|samples| samples.to_vec())
    }

    fn next(&self) -> (u64, VideoDecoderClientMsg) {
        let FromVideoDecoder { decoder, msg } = self.told.recv_timeout(TIMEOUT).unwrap();
        (decoder.0, msg)
    }

    fn assert_told(&self, decoder: u64, msgs: &[VideoDecoderClientMsg]) {
        for msg in msgs {
            assert_eq!(self.next(), (decoder, msg.clone()));
        }
    }

    /// It is told that so many packets are done with, together or not.
    fn assert_taken(&self, decoder: u64, mut packets: u32) {
        while packets > 0 {
            match self.next() {
                (of, VideoDecoderClientMsg::Taken { packets: some }) if of == decoder => {
                    packets = packets.checked_sub(some).expect("no more than those");
                }
                msg => panic!("{msg:?}"),
            }
        }
    }

    /// It is told nothing: at once, if what may tell it is over, and otherwise
    /// for a while.
    fn assert_told_nothing(&self) {
        let told = self.told.recv_timeout(A_WHILE);
        assert_eq!(told, Err(RecvTimeoutError::Timeout));
    }
}

const fn taken(packets: u32) -> VideoDecoderClientMsg {
    VideoDecoderClientMsg::Taken { packets }
}

const fn picture_in(epoch: u64, picture: u64, time: u64) -> VideoDecoderClientMsg {
    VideoDecoderClientMsg::Picture {
        epoch,
        picture,
        time: Duration::from_millis(time),
        info: INFO,
    }
}

const fn picture(number: u64, time: u64) -> VideoDecoderClientMsg {
    picture_in(0, number, time)
}

const LOST: VideoDecoderClientMsg = VideoDecoderClientMsg::Lost;

/// Another decoder is made at another size, and for nothing else.
#[test]
fn another_size_is_told_from_what_fails() {
    use media_ffmpeg::Error;
    assert!(why_not_sent(Error::SizeChanged).is::<SizeChanged>());
    for error in [Error::Unsupported, Error::InvalidData, Error::DeviceLost] {
        let why = why_not_sent(error);
        assert_eq!(why.downcast_ref::<Error>(), Some(&error));
    }
}

/// A client hears of each picture in turn, with its packet's time, and then
/// that the packet is done with. One that is not to be shown is given back, and
/// a packet with nothing in it isn't the driver's to see.
#[test]
fn pictures_come_with_the_times_of_their_packets() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(5);
    client.decode_all(5, Some(9), vec![]).unwrap();
    client.assert_told(5, &[taken(1)]);
    assert_eq!(process.did(), []);

    client.decode(5, 40, Does::Gives, 2);
    client.assert_told(5, &[picture(0, 40), picture(1, 40), taken(1)]);
    client
        .decode_all(5, None, vec![Does::Gives as u8, 3])
        .unwrap();
    client.decode(5, 80, Does::Gives, 0);
    client.decode(5, 120, Does::Gives, 1);
    client.assert_taken(5, 2);
    client.assert_told(5, &[picture(2, 120), taken(1)]);
    assert_eq!(process.pictures(), 3);
    let sent = [Did::Said(true), Did::Made, Did::Sent];
    assert_eq!(process.did()[..3], sent);

    // What its client was told of is the client's when the decoder is gone too.
    client.tell(5, VideoDecoderMsg::Close);
    process.wait_until("it lets go", |process| process.all.state().decoding == 0);
    assert_eq!(process.pictures(), 3);
    for number in 0..3 {
        client.release(5, number);
    }
    process.wait_until_all_is_over();
    client.assert_told_nothing();
}

/// While its client has as many pictures as it may, a decoder asks for no
/// other: it goes on as one is given back, be it before an image was made of it
/// or as the image goes, and not as the image is made.
#[test]
fn a_decoder_waits_while_its_client_has_as_many_pictures_as_it_may() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let most = u8::try_from(MAX_PICTURES_HELD).unwrap();
    client.decode(1, 0, Does::Gives, most + 4);
    let first: Vec<_> = (0..u64::from(most))
        .map(|number| picture(number, 0))
        .collect();
    client.assert_told(1, &first);
    client.assert_told_nothing();
    // Those that the client has, and what the GPU may be at meanwhile.
    let most_there = MAX_PICTURES_HELD + MOST_UNFINISHED;
    assert_eq!(process.pictures(), most_there);

    client.release(1, 3);
    client.assert_told(1, &[picture(8, 0)]);
    let image = process.image(RENDERER, 1, 4).unwrap();
    client.assert_told_nothing();
    // It has an image of that one.
    client.release(1, 4);
    client.assert_told_nothing();
    assert_eq!(process.pictures(), most_there);
    drop(image);
    process.wait_until_the_gpu_has_read_all();
    client.assert_told(1, &[picture(9, 0)]);
    // No other process's, and none that it gave back.
    assert!(process.image(OTHER, 1, 5).is_none());
    assert!(process.image(RENDERER, 1, 3).is_none());
    // The packet is done with once the last of its pictures has come.
    client.assert_told_nothing();
    client.release(1, 5);
    client.assert_told(1, &[picture(10, 0)]);
    client.assert_told_nothing();
    client.release(1, 6);
    client.assert_told(1, &[picture(11, 0), taken(1)]);
    drop(client);
    process.wait_until_all_is_over();
}

/// After a reset the pictures of what came before are of no use: those packets
/// are done with, all at once, no picture of theirs comes, and another decoder
/// is made for those that follow.
#[test]
fn a_reset_forgets_what_came_before() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::Waits, 1);
    process.wait_for_a_call_that_waits();
    client.decode(1, 40, Does::Gives, 1);
    client.decode(1, 80, Does::Gives, 1);
    client.tell(1, VideoDecoderMsg::Finish);
    client.tell(1, VideoDecoderMsg::Reset);
    client.decode(1, 120, Does::Gives, 1);
    // There are four on their way still.
    assert_eq!(client.try_decode(1, 160, Does::Gives), Err(PastRoom));
    process.let_it_go_on();
    client.assert_told(1, &[taken(3), picture_in(1, 0, 120), taken(1)]);
    let made_and_sent = [Did::Said(true), Did::Made, Did::Sent];
    let mut did = made_and_sent.to_vec();
    did.extend([Did::Dropped, Did::Said(false)]);
    did.extend(made_and_sent);
    assert_eq!(process.did(), did);

    // One that waits for its client to give a picture back hears of it too.
    client.release(1, 0);
    client.decode(1, 160, Does::Gives, 20);
    let some = 0..MAX_PICTURES_HELD as u64;
    let some: Vec<_> = some.map(|at| picture_in(1, 1 + at, 160)).collect();
    client.assert_told(1, &some);
    client.tell(1, VideoDecoderMsg::Reset);
    client.assert_told(1, &[taken(1)]);
    // The client's pictures are its own still, and take up the room.
    client.decode(1, 200, Does::Gives, 1);
    client.assert_told_nothing();
    client.release(1, 5);
    client.assert_told(1, &[picture_in(2, 9, 200)]);
    client.release(1, 6);
    client.assert_told(1, &[taken(1)]);

    // With none to drop there is none to say that it is done with.
    client.tell(1, VideoDecoderMsg::Reset);
    client.assert_told_nothing();
    drop(client);
    process.wait_until_all_is_over();
}

/// The packets that a reset drops while the decoder is at something else, letting
/// go of what an earlier one left it with, are said to be done with too, with no
/// other to follow them.
#[test]
fn a_reset_may_follow_another() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::WaitsToGo, 1);
    client.assert_told(1, &[picture(0, 0), taken(1)]);
    client.tell(1, VideoDecoderMsg::Reset);
    process.wait_for_a_call_that_waits();
    client.decode(1, 40, Does::Gives, 1);
    client.decode(1, 80, Does::Gives, 1);
    client.tell(1, VideoDecoderMsg::Reset);
    process.let_it_go_on();
    client.assert_told(1, &[taken(2)]);
    client.decode(1, 120, Does::Gives, 1);
    client.assert_told(1, &[picture_in(2, 1, 120), taken(1)]);
    drop(client);
    process.wait_until_all_is_over();
}

/// Nor does a picture that is given just as its client has no more use for it:
/// no one would ever give it back.
#[test]
fn a_picture_may_come_too_late() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::TakesLong, 1);
    process.wait_for_a_call_that_waits();
    client.tell(1, VideoDecoderMsg::Reset);
    process.let_it_go_on();
    client.assert_told(1, &[taken(1)]);
    client.decode(1, 40, Does::Gives, 1);
    client.assert_told(1, &[picture_in(1, 1, 40), taken(1)]);
    client.release(1, 1);
    process.wait_until("it is back", |process| process.pictures() == 0);

    client.decode(1, 80, Does::TakesLong, 1);
    process.wait_for_a_call_that_waits();
    drop(client);
    process.let_it_go_on();
    process.wait_until_all_is_over();
}

/// As many samples as a [`FakePicture`] has, which nothing was written to.
const ITS_SAMPLES: [u8; 8 * 6 + 2 * (4 * 3)] = [0; _];

/// A client is given the samples of a picture whenever it asks, till it says that it
/// is done with it: with an image made of it, and with its decoder gone too. For one
/// that isn't there, or isn't its own, it is told so.
#[test]
fn a_client_is_given_the_samples_that_it_asks_for() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let mut other = process.client(OTHER);
    client.create(1);
    client.decode(1, 0, Does::Gives, 2);
    client.assert_told(1, &[picture(0, 0), picture(1, 0), taken(1)]);
    let its = Some(ITS_SAMPLES.to_vec());
    assert_eq!(client.read(1, 0), its);
    let image = process.image(RENDERER, 1, 1).unwrap();
    assert_eq!(client.read(1, 1), its);
    assert_eq!(other.read(1, 0), None);
    assert_eq!(client.read(2, 0), None);
    assert_eq!(client.read(1, 2), None);
    client.tell(1, VideoDecoderMsg::Close);
    process.wait_until("it lets go", |process| process.all.state().decoding == 0);
    assert_eq!(client.read(1, 0), its);
    for picture in [0, 1] {
        client.release(1, picture);
        assert_eq!(client.read(1, picture), None);
    }
    drop(image);
    drop(client);
    process.wait_until_all_is_over();
    // Nor is there one where nothing is decoded.
    let mut client = Client::new(RENDERER, AllVideoDecoders::default());
    assert_eq!(client.read(1, 0), None);
}

/// A client waits for one picture before it asks for the next, though nothing else
/// waits for that: its decoders go on, and other clients are answered. What it is done
/// with meanwhile its decoder has back once that is read.
#[test]
fn one_picture_is_read_at_a_time() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let mut other = process.client(OTHER);
    client.create(1);
    client.decode(1, 0, Does::Gives, 2);
    client.assert_told(1, &[picture(0, 0), picture(1, 0), taken(1)]);
    let gpu = process.images.gpu().unwrap();
    // The GPU is given nothing till this is over.
    let submitting = gpu.submit_lock.lock().unwrap();
    client.tell(1, VideoDecoderMsg::Read { picture: 0 });
    let again = client.send(1, VideoDecoderMsg::Read { picture: 1 });
    assert_eq!(again, Err(PastRoom));
    assert_eq!(other.read(1, 0), None);
    client.release(1, 0);
    client.decode(1, 40, Does::Gives, 1);
    client.assert_told(1, &[picture(2, 40), taken(1)]);
    assert!(client.given.is_empty());
    assert_eq!(process.pictures(), 3);
    drop(submitting);
    let its = Some(ITS_SAMPLES.to_vec());
    assert_eq!(client.is_given(1, 0), its);
    process.wait_until("it is back", |process| process.pictures() == 2);
    assert_eq!(client.read(1, 1), its);

    // One that is gone is given nothing, and leaves nothing.
    let submitting = gpu.submit_lock.lock().unwrap();
    client.tell(1, VideoDecoderMsg::Read { picture: 1 });
    drop(client);
    assert_eq!(process.pictures(), 1);
    drop(submitting);
    drop(gpu);
    process.wait_until("it is back", |process| process.pictures() == 0);
    process.wait_until_all_is_over();
}

/// Nor does a client wait for ever for a picture that went with the device, or have
/// whatever the GPU had of it by then.
#[cfg(windows)]
#[test]
fn a_picture_that_goes_as_it_is_read_is_said_to_be_gone() {
    use viz_platform::windows::test_decoder::{HeldQueue, remove_device};

    for the_gpu_has_it in [false, true] {
        let process = Process::new();
        let mut client = process.client(RENDERER);
        client.create(1);
        client.decode(1, 0, Does::Gives, 1);
        client.assert_told(1, &[picture(0, 0), taken(1)]);
        let gpu = process.images.gpu().unwrap();
        if the_gpu_has_it {
            let held = HeldQueue::new(&gpu.queue).unwrap();
            client.tell(1, VideoDecoderMsg::Read { picture: 0 });
            // Long enough, as a rule. It is none in any case.
            std::thread::sleep(Duration::from_millis(50));
            assert!(client.given.is_empty());
            remove_device(&gpu.device).unwrap();
            drop(held);
        } else {
            let _submitting = gpu.submit_lock.lock().unwrap();
            client.tell(1, VideoDecoderMsg::Read { picture: 0 });
            remove_device(&gpu.device).unwrap();
        }
        drop(gpu);
        assert_eq!(client.is_given(1, 0), None, "{the_gpu_has_it}");
        drop(client);
        process.wait_until("its thread ends", |process| process.decoders() == 0);
        process.end_with_its_device();
    }
}

/// Nor for the GPU, once it is known that the device is lost: here it doesn't come to
/// what it was given.
#[cfg(target_os = "macos")]
#[test]
fn a_lost_device_isnt_waited_for_as_a_picture_is_read() {
    use viz_platform::macos::test_decoder::HeldQueue;

    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::Gives, 1);
    client.assert_told(1, &[picture(0, 0), taken(1)]);
    let gpu = process.images.gpu().unwrap();
    let held = HeldQueue::new(&gpu.queue).unwrap();
    client.tell(1, VideoDecoderMsg::Read { picture: 0 });
    // Long enough, as a rule. It is none in any case.
    std::thread::sleep(Duration::from_millis(50));
    assert!(client.given.is_empty());
    gpu.lose();
    drop(gpu);
    assert_eq!(client.is_given(1, 0), None);
    // As it would be too once the system has given up what the GPU was given.
    assert!(held.is_held());
    drop(held);
    drop(client);
    process.wait_until("its thread ends", |process| process.decoders() == 0);
    process.end_with_its_device();
}

/// Has the decoder 1 find all of `packets` there as it next looks for one.
fn decode_together(process: &Process, client: &mut Client, packets: &[(Does, u8)]) {
    client.decode(1, 0, Does::Waits, 0);
    process.wait_for_a_call_that_waits();
    for (at, (does, count)) in packets.iter().enumerate() {
        client.decode(1, 40 * (at as u64 + 1), *does, *count);
    }
    process.let_it_go_on();
    client.assert_told(1, &[taken(1)]);
}

/// The GPU has the next packet as it is at a picture, and no more than that: the
/// first is waited for then. What it is at when there is no other packet is
/// waited for at once.
#[test]
fn the_gpu_is_given_the_next_while_it_is_at_one() {
    use Does::{Gives, TakesLong};
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let packets = [(TakesLong, 1), (TakesLong, 1), (Gives, 1)];
    decode_together(&process, &mut client, &packets);
    process.wait_for_a_call_that_waits();
    // The first, which there was to hold it up, and two of these.
    let made = [Did::Said(true), Did::Made];
    assert_eq!(process.did(), [&made[..], &[Did::Sent; 3]].concat());
    client.assert_told_nothing();
    process.let_it_go_on();
    client.assert_told(1, &[picture(0, 40), taken(1)]);
    process.wait_for_a_call_that_waits();
    assert_eq!(process.did(), [Did::Sent]);
    client.assert_told_nothing();
    process.let_it_go_on();
    client.assert_told(1, &[picture(1, 80), taken(1), picture(2, 120), taken(1)]);
    assert_eq!(process.did(), []);

    client.decode(1, 160, TakesLong, 1);
    process.wait_for_a_call_that_waits();
    process.let_it_go_on();
    client.assert_told(1, &[picture(3, 160), taken(1)]);
    drop(client);
    process.wait_until_all_is_over();
}

/// A client takes it that nothing is to come of the packets that are done with.
/// So one that gives nothing itself isn't, as long as there is a picture to come
/// of one before it.
#[test]
fn a_packet_is_done_with_after_the_pictures_of_before_it() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let packets = [(Does::TakesLong, 1), (Does::Gives, 0)];
    decode_together(&process, &mut client, &packets);
    // The one with nothing in it isn't even sent.
    client.decode_all(1, None, vec![]).unwrap();
    process.wait_for_a_call_that_waits();
    client.assert_told_nothing();
    process.let_it_go_on();
    client.assert_told(1, &[picture(0, 40)]);
    client.assert_taken(1, 3);
    client.assert_told_nothing();
    drop(client);
    process.wait_until_all_is_over();
}

/// A picture that the GPU is at as its client resets the decoder, or closes it,
/// is of no use: it isn't waited for, and its packet is done with.
#[test]
fn what_the_gpu_is_at_may_be_forgotten() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    for epoch in 0..2 {
        let packets = [(Does::TakesLong, 1), (Does::Waits, 1)];
        decode_together(&process, &mut client, &packets);
        // It is sent the second.
        process.wait_for_a_call_that_waits();
        assert_eq!(process.pictures(), 1);
        client.tell(1, VideoDecoderMsg::Reset);
        process.let_it_go_on();
        client.assert_told(1, &[taken(2)]);
        client.decode(1, 200, Does::Gives, 1);
        client.assert_told(1, &[picture_in(epoch + 1, epoch, 200), taken(1)]);
        client.release(1, epoch);
        process.wait_until("it is back", |process| process.pictures() == 0);
        assert!(process.waits.is_empty());
    }

    let packets = [(Does::TakesLong, 1), (Does::Waits, 1)];
    decode_together(&process, &mut client, &packets);
    process.wait_for_a_call_that_waits();
    client.tell(1, VideoDecoderMsg::Close);
    process.let_it_go_on();
    process.wait_until_all_is_over();
    client.assert_told_nothing();
}

/// The pictures of before a decoder fails are the client's, but none is after
/// one that never comes: the client would take it that there was none.
#[test]
fn what_the_gpu_was_at_as_the_decoder_fails_still_comes() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let packets = [(Does::TakesLong, 1), (Does::Fails, 1)];
    decode_together(&process, &mut client, &packets);
    process.wait_for_a_call_that_waits();
    client.assert_told_nothing();
    process.let_it_go_on();
    client.assert_told(1, &[picture(0, 40), taken(1), LOST]);
    client.release(1, 0);
    process.wait_until_all_is_over();

    client.create(1);
    let packets = [(Does::NeverComes, 1), (Does::Gives, 1)];
    decode_together(&process, &mut client, &packets);
    client.assert_told(1, &[LOST]);
    process.wait_until_all_is_over();
    client.assert_told_nothing();
}

/// Where the pictures become of another size, those of before come first, and
/// another decoder goes on from there: its client hears nothing of it.
#[test]
fn another_decoder_goes_on_at_another_size() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let packets = [
        (Does::TakesLong, 1),
        (Does::IsOfAnotherSize, 1),
        (Does::Gives, 1),
    ];
    decode_together(&process, &mut client, &packets);
    process.wait_for_a_call_that_waits();
    client.assert_told_nothing();
    let mut did = vec![Did::Said(true), Did::Made];
    did.extend([Did::Sent; 3]);
    assert_eq!(process.did(), did);
    process.let_it_go_on();
    client.assert_told(1, &[picture(0, 40), taken(1), picture(1, 80), taken(1)]);
    client.assert_told(1, &[picture(2, 120), taken(1)]);
    // The first is gone before the next is there: they aren't two at once.
    let mut did = vec![Did::Dropped, Did::Said(false), Did::Said(true), Did::Made];
    did.extend([Did::Sent; 2]);
    assert_eq!(process.did(), did);
    drop(client);
    process.wait_until_all_is_over();
}

/// Only one other is made for a packet: if that can't take it either, whatever it
/// says, the client decodes it, after the pictures of before. And none is for one
/// that fails.
#[test]
fn a_packet_is_sent_to_two_decoders_at_most() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let made = |did: Vec<Did>| did.iter().filter(|did| **did == Did::Made).count();
    for (does, count) in [(Does::IsOfNoSize, 2), (Does::Fails, 1)] {
        client.create(1);
        decode_together(&process, &mut client, &[(Does::Gives, 1), (does, 1)]);
        client.assert_told(1, &[picture(0, 40), taken(1), LOST]);
        client.release(1, 0);
        process.wait_until_all_is_over();
        client.assert_told_nothing();
        assert_eq!(made(process.did()), count);
    }
}

/// A client that has no use any more for the packet that is of another size has no
/// decoder made for it.
#[test]
fn no_other_decoder_is_made_for_what_is_forgotten() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let packets = [(Does::TakesLong, 1), (Does::IsOfAnotherSize, 1)];
    decode_together(&process, &mut client, &packets);
    process.wait_for_a_call_that_waits();
    process.did();
    client.tell(1, VideoDecoderMsg::Reset);
    process.let_it_go_on();
    client.assert_taken(1, 2);
    process.wait_until("it is let go of", |process| !process.did.is_empty());
    client.decode(1, 200, Does::Gives, 1);
    // The one that came too late had a number.
    client.assert_told(1, &[picture_in(1, 1, 200), taken(1)]);
    let mut did = vec![Did::Dropped, Did::Said(false), Did::Said(true), Did::Made];
    did.push(Did::Sent);
    assert_eq!(process.did(), did);
    drop(client);
    process.wait_until_all_is_over();
}

/// Told that no more packets come, a decoder gives the pictures it kept, says
/// that there are no others, and lets go of the GPU. It takes no more packets
/// till a reset.
#[test]
fn the_last_pictures_come_once_there_are_no_more_packets() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    let finished = |epoch| VideoDecoderClientMsg::Finished { epoch };
    client.decode(1, 0, Does::Keeps, 1);
    client.decode(1, 40, Does::Keeps, 2);
    client.tell(1, VideoDecoderMsg::Finish);
    client.tell(1, VideoDecoderMsg::Finish);
    assert_eq!(client.try_decode(1, 80, Does::Gives), Err(PastRoom));
    client.assert_told(1, &[taken(1), taken(1), picture(0, 0)]);
    client.assert_told(1, &[picture(1, 40), picture(2, 40), finished(0)]);
    let done = [Did::Finished, Did::Dropped, Did::Said(false)];
    assert_eq!(process.did()[4..], done);
    client.tell(1, VideoDecoderMsg::Finish);
    assert_eq!(client.try_decode(1, 80, Does::Gives), Err(PastRoom));
    client.assert_told_nothing();

    client.tell(1, VideoDecoderMsg::Reset);
    client.decode(1, 120, Does::Gives, 1);
    client.assert_told(1, &[picture_in(1, 3, 120), taken(1)]);
    // Nothing is made to give nothing.
    client.tell(1, VideoDecoderMsg::Reset);
    client.tell(1, VideoDecoderMsg::Finish);
    client.assert_told(1, &[finished(2)]);
    let mut did = vec![Did::Said(true), Did::Made, Did::Sent];
    did.extend([Did::Dropped, Did::Said(false)]);
    assert_eq!(process.did(), did);
    drop(client);
    process.wait_until_all_is_over();
}

/// A client knows how much a decoder has room for: one that sends it more, or
/// makes one where it has one, isn't as it should be.
#[test]
fn a_client_that_sends_more_than_there_is_room_for_is_told_on() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    assert_eq!(client.create_as(1, SIZE, &[]), Err(PastRoom));
    client.decode(1, 0, Does::Waits, 0);
    process.wait_for_a_call_that_waits();
    for _ in 1..MAX_PACKETS_ON_THE_WAY {
        client.decode(1, 0, Does::Gives, 0);
    }
    assert_eq!(client.try_decode(1, 0, Does::Gives), Err(PastRoom));
    process.let_it_go_on();
    client.assert_told(1, &vec![taken(1); MAX_PACKETS_ON_THE_WAY]);

    // Their bytes are counted together, till it is done with them.
    client.decode(1, 0, Does::Waits, 0);
    process.wait_for_a_call_that_waits();
    let mut packet = vec![0; MAX_BYTES_ON_THE_WAY - 2];
    packet[0] = Does::Gives as u8;
    client.decode_all(1, None, packet.clone()).unwrap();
    assert_eq!(client.decode_all(1, None, vec![0]), Err(PastRoom));
    process.let_it_go_on();
    client.assert_told(1, &[taken(1), taken(1)]);
    packet.extend([0, 0]);
    client.decode_all(1, None, packet).unwrap();
    client.assert_told(1, &[taken(1)]);

    // The number is another's once it is closed.
    client.tell(1, VideoDecoderMsg::Close);
    client.create(1);
    drop(client);
    process.wait_until_all_is_over();
}

/// Whatever a decoder fails in, its client hears so once, and nothing after:
/// what it says till it does hear is nothing to anyone, and it may have another
/// of that number.
#[test]
fn a_decoder_that_cant_go_on_is_lost_once() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let does = [Does::Fails, Does::FailsAfterOne, Does::FailsAtTheEnd];
    for does in does {
        client.create(1);
        client.decode(1, 0, does, 1);
        client.tell(1, VideoDecoderMsg::Finish);
        match does {
            Does::Fails => client.assert_told(1, &[LOST]),
            Does::FailsAfterOne => client.assert_told(1, &[picture(0, 0), LOST]),
            _ => client.assert_told(1, &[picture(0, 0), taken(1), LOST]),
        }
        for _ in 0..10 {
            client.decode(1, 0, Does::Gives, 1);
        }
        client.tell(1, VideoDecoderMsg::Finish);
        client.tell(1, VideoDecoderMsg::Reset);
        client.release(1, 0);
        client.tell(1, VideoDecoderMsg::Close);
        process.wait_until_all_is_over();
        client.assert_told_nothing();
        assert_eq!(process.did().last(), Some(&Did::Said(false)));
    }

    // One that the driver doesn't even make: the client hears as it has
    // something for it.
    assert_eq!(client.create_as(1, SIZE, NONE_FOR_IT), Ok(()));
    client.decode(1, 0, Does::Gives, 1);
    client.assert_told(1, &[LOST]);
    process.wait_until_all_is_over();
    assert_eq!(process.did(), [Did::Said(true), Did::Said(false)]);
    client.create(1);
    client.decode(1, 0, Does::Gives, 0);
    client.assert_told(1, &[taken(1)]);
    drop(client);
    process.wait_until_all_is_over();
}

/// One that is closed says nothing more, not even that it can't go on: its
/// number may be another's already.
#[test]
fn a_decoder_that_is_closed_is_not_lost() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::WaitsToFail, 1);
    process.wait_for_a_call_that_waits();
    client.tell(1, VideoDecoderMsg::Close);
    client.create(1);
    process.let_it_go_on();
    process.wait_until("it is over", |process| process.decoders() == 1);
    client.decode(1, 40, Does::Gives, 1);
    client.assert_told(1, &[picture(0, 40), taken(1)]);
    drop(client);
    process.wait_until_all_is_over();
}

/// A driver that takes the process with it as it is opened is known by what was said
/// before. Nothing is said of one that isn't to be opened.
#[test]
fn opening_the_driver_is_said_to_be_decoding() {
    let process = Process::new();
    process.all.open_driver();
    assert_eq!(process.did(), []);
    process.is_to_open.store(true, Ordering::SeqCst);
    process.all.open_driver();
    let did = [Did::Said(true), Did::Opened, Did::Said(false)];
    assert_eq!(process.did(), did);
}

/// A video isn't decoded here if nothing is, there is no GPU, or its pictures
/// are too small.
#[test]
fn some_videos_are_not_decoded_here() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create_as(1, Size::new(640, 48), &[]).unwrap();
    client.assert_told(1, &[LOST]);
    assert!(client.creates(1));
    let no_gpu = VideoDecoders::new(
        GpuSharedImages::new(),
        DecodedBy::Hardware,
        Box::new(NoDriver),
        |decodes| {
            panic!("told that something is decoded, or not: {decodes}");
        },
    );
    no_gpu.open_driver();
    for hardware in [None, Some(no_gpu)] {
        let all = AllVideoDecoders {
            hardware,
            software: None,
        };
        let mut without = Client::new(RENDERER, all);
        without.create(2);
        without.assert_told(2, &[LOST]);
        without.decode(2, 0, Does::Gives, 1);
        without.release(2, 0);
        without.tell(2, VideoDecoderMsg::Close);
        without.assert_told_nothing();
    }
    drop(client);
    process.wait_until_all_is_over();
}

/// There are only so many at a time in the process, whosever they are. A client
/// keeps the place of one that is gone while it has made no image of its
/// pictures.
#[test]
fn there_are_only_so_many_decoders() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let mut other = process.client(OTHER);
    let most = MOST_DECODERS as u64;
    for id in 1..most {
        assert!(client.creates(id), "{id}");
    }
    assert!(other.creates(1));
    assert!(!client.creates(most));
    assert!(!other.creates(2));

    other.decode(1, 0, Does::Gives, 2);
    other.assert_told(1, &[picture(0, 0), picture(1, 0), taken(1)]);
    other.tell(1, VideoDecoderMsg::Close);
    process.wait_until("it lets go", |process| process.all.state().decoding == 0);
    other.release(1, 0);
    assert_eq!(process.decoders(), MOST_DECODERS);
    assert!(!client.creates(most));
    let image = process.image(OTHER, 1, 1).unwrap();
    process.wait_until("there is a place", |process| {
        process.decoders() < MOST_DECODERS
    });
    assert!(client.creates(most));
    assert!(!client.creates(most + 1));
    drop(image);
    drop(client);
    process.wait_until("all is over", |process| process.decoders() == 0);
}

/// Those that use no hardware are others, whatever becomes of its driver: there may be as
/// many of them, for pictures of any size, and nothing is said of what they do.
#[test]
fn what_needs_no_hardware_is_decoded_beside_it() {
    let process = Process::stuck_after(Duration::ZERO);
    let software = Fakes::new(&process.images, DecodedBy::Software, STUCK);
    let all = AllVideoDecoders {
        hardware: Some(Arc::clone(&process.all)),
        software: Some(Arc::clone(&software.all)),
    };
    let mut client = Client::new(RENDERER, all.clone());
    client.create(1);
    client.decode(1, 0, Does::Waits, 1);
    process.wait_for_a_call_that_waits();
    assert!(!client.creates(2), "the driver is stuck");
    client.by = DecodedBy::Software;
    let most = 2 + MOST_DECODERS as u64;
    for id in 2..most {
        client.create_as(id, Size::new(16, 16), &[]).unwrap();
    }
    client.assert_told_nothing();
    assert!(!client.creates(most));
    client.decode(2, 0, Does::Gives, 1);
    client.assert_told(2, &[picture(0, 0), taken(1)]);
    assert_eq!(software.did(), [Did::Made, Did::Sent]);
    assert!(process.image(RENDERER, 2, 0).is_some());
    process.let_it_go_on();
    client.assert_told(1, &[picture(0, 0), taken(1)]);
    assert_eq!(process.did(), [Did::Said(true), Did::Made, Did::Sent]);

    // The browser may say that the hardware isn't to be used.
    let mut without = Client::new(
        OTHER,
        AllVideoDecoders {
            hardware: None,
            ..all
        },
    );
    without.create(1);
    without.assert_told(1, &[LOST]);
    without.by = DecodedBy::Software;
    client.tell(3, VideoDecoderMsg::Close);
    process.wait_until("there is a place", |_| software.decoders() < MOST_DECODERS);
    for release in [false, true] {
        without.create(1);
        without.decode(1, 0, Does::Gives, 1);
        without.assert_told(1, &[picture(0, 0), taken(1)]);
        // What it has goes with it, or as it is given back.
        if release {
            without.release(1, 0);
            assert!(process.image(OTHER, 1, 0).is_none());
        } else {
            without.tell(1, VideoDecoderMsg::Close);
            assert!(process.image(OTHER, 1, 0).is_some());
        }
        process.wait_until("there is a place", |_| {
            release || software.decoders() < MOST_DECODERS
        });
    }
    without.decode(1, 0, Does::Gives, 1);
    without.assert_told(1, &[picture(1, 0), taken(1)]);
    drop((client, without));
    process.wait_until_all_is_over();
    process.wait_until("so are the others", |_| software.decoders() == 0);
    assert_eq!(software.pictures(), 0);
    assert!(!software.did().iter().any(|did| matches!(did, Did::Said(_))));
}

/// Nor more than the GPU's driver is known to be good for: that may be none.
#[test]
fn a_driver_is_given_no_more_decoders_than_it_is_good_for() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    process.most.store(0, Ordering::SeqCst);
    assert!(!client.creates(1));
    process.most.store(1, Ordering::SeqCst);
    assert!(client.creates(1));
    assert!(!client.creates(2));
    client.tell(1, VideoDecoderMsg::Close);
    process.wait_until("it lets go", |process| process.decoders() == 0);
    assert!(client.creates(2));
    drop(client);
    process.wait_until_all_is_over();
}

/// It may be good for fewer if the next is of one codec and not of another: those that
/// it has count, whichever they are of.
#[test]
fn a_driver_may_go_wrong_with_one_codec_alone() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    process.most.store(2, Ordering::SeqCst);
    process.most_with_vp9.store(0, Ordering::SeqCst);
    assert!(!client.creates_one_of(VideoCodec::Vp9, 1));
    assert!(client.creates(1));
    process.most_with_vp9.store(1, Ordering::SeqCst);
    assert!(!client.creates_one_of(VideoCodec::Vp9, 2));
    assert!(client.creates(2));
    drop(client);
    process.wait_until_all_is_over();

    let mut client = process.client(OTHER);
    assert!(client.creates_one_of(VideoCodec::Vp9, 1));
    drop(client);
    process.wait_until_all_is_over();
}

/// While the driver doesn't come back from a call, no other video is given to
/// it. Those it has go on: theirs are other threads.
#[test]
fn nothing_more_is_given_to_a_driver_that_is_stuck() {
    for (stuck, is_stuck) in [(Duration::ZERO, true), (STUCK, false)] {
        let process = Process::stuck_after(stuck);
        let mut client = process.client(RENDERER);
        client.create(1);
        client.create(2);
        client.decode(1, 0, Does::Waits, 1);
        process.wait_for_a_call_that_waits();
        assert_ne!(client.creates(3), is_stuck);
        client.decode(2, 0, Does::Gives, 1);
        client.assert_told(2, &[picture(0, 0), taken(1)]);
        // Its client may well let go of it, or be gone. What it was sent goes
        // then, not once the driver comes back.
        client.decode(1, 0, Does::Gives, 1);
        let closed = Arc::clone(&client.decoders.decoders[&VideoDecoderId(1)]);
        client.tell(1, VideoDecoderMsg::Close);
        assert!(closed.state().packets.is_empty());
        assert_ne!(client.creates(4), is_stuck);
        process.let_it_go_on();
        process.wait_until("it comes back", |process| {
            let state = process.all.state();
            state.calls.is_empty() && state.decoding == 1
        });
        assert!(client.creates(5));
        client.release(2, 0);
        drop(client);
        process.wait_until_all_is_over();
    }
}

/// The browser is told before the first decoder is made, and after the last is
/// gone: not of each.
#[test]
fn the_browser_knows_whether_anything_is_decoded() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    for id in [1, 2] {
        client.create(id);
        client.decode(id, 0, Does::Gives, 0);
        client.assert_told(id, &[taken(1)]);
    }
    let made = [Did::Made, Did::Sent];
    assert_eq!(
        process.did(),
        [&[Did::Said(true)][..], &made, &made].concat()
    );
    client.tell(1, VideoDecoderMsg::Close);
    process.wait_until("it is over", |process| process.decoders() == 1);
    assert_eq!(process.did(), [Did::Dropped]);
    client.tell(2, VideoDecoderMsg::Close);
    process.wait_until_all_is_over();
    assert_eq!(process.did(), [Did::Dropped, Did::Said(false)]);
}

/// A renderer that is gone takes its decoders with it, and the pictures that it
/// made no images of: no other's.
#[test]
fn a_client_that_is_gone_leaves_nothing() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    let mut other = process.client(OTHER);
    for client in [&mut client, &mut other] {
        client.create(1);
        client.decode(1, 0, Does::Gives, 12);
        client.assert_told(1, &[picture(0, 0), picture(1, 0)]);
    }
    let its = MAX_PICTURES_HELD + MOST_UNFINISHED;
    process.wait_until("both have all", |process| process.pictures() == 2 * its);
    drop(client);
    process.wait_until("it is over", |process| process.decoders() == 1);
    assert_eq!(process.pictures(), its);
    assert!(process.image(RENDERER, 1, 7).is_none());
    assert!(process.image(OTHER, 1, 7).is_some());
    drop(other);
    process.wait_until_all_is_over();
}

/// Viz's device is lost: every decoder lets go of it and is lost, and so are
/// the pictures that no image was made of. If anything was decoded on it that
/// may be why, and nothing more is.
#[test]
fn a_lost_device_takes_the_decoders_with_it() {
    use DecodedBy::{Hardware, Software};
    for (by, decodes) in [(Hardware, false), (Hardware, true), (Software, true)] {
        let mut process = Process::that_decodes(by, STUCK);
        // What was decoded without the driver has nothing to do with it.
        let may_be_why = decodes && by == Hardware;
        let mut client = process.client(RENDERER);
        client.create(1);
        client.create(2);
        if decodes {
            client.decode(1, 0, Does::Gives, 12);
            let all = 0..MAX_PICTURES_HELD as u64;
            client.assert_told(1, &all.map(|at| picture(at, 0)).collect::<Vec<_>>());
        }
        let size = Size::new(4, 4);
        let page = drawing_tests::frame(size, Default::default(), Vec::new());
        let display = &mut process.display;
        display.submit_compositor_frame(SINK, Default::default(), page);
        display.lose_context();
        drawing_tests::draw(display);
        assert!(process.images.gpu().is_some_and(|gpu| !gpu.is_lost()));
        let mut lost = Vec::new();
        while lost.len() < 2 {
            match client.next() {
                (decoder, LOST) => lost.push(decoder),
                (1, msg) => assert_eq!(msg, taken(1)),
                msg => panic!("{msg:?}"),
            }
        }
        lost.sort_unstable();
        assert_eq!(lost, [1, 2]);
        process.wait_until_all_is_over();
        client.assert_told_nothing();
        let did = process.did();
        let said = did.iter().filter(|did| matches!(did, Did::Said(_)));
        let said: Vec<_> = said.collect();
        if may_be_why {
            assert_eq!(said, [&Did::Said(true)], "the last that the browser hears");
        } else {
            assert_eq!(said, [&Did::Said(true); 0]);
        }
        assert_eq!(did.is_empty(), !decodes);
        assert_ne!(client.creates(3), may_be_why);
        drop(client);
        process.wait_until_all_is_over();
        assert_eq!(process.did(), []);
    }
}

/// Viz's own device may still be there as the one is lost that a driver decodes on.
#[test]
fn a_driver_that_loses_its_own_device_is_given_nothing_more() {
    let process = Process::new();
    let mut client = process.client(RENDERER);
    client.create(1);
    client.decode(1, 0, Does::Fails, 1);
    client.assert_told(1, &[LOST]);
    process.wait_until_all_is_over();
    assert_eq!(process.did().last(), Some(&Did::Said(false)));

    client.create(2);
    process.is_lost.store(true, Ordering::SeqCst);
    client.decode(2, 0, Does::Fails, 1);
    client.assert_told(2, &[LOST]);
    assert!(!client.creates(3));
    process.wait_until_all_is_over();
    assert!(!process.did().contains(&Did::Said(false)));
}

/// A driver that fails may have taken the device with it, be it as it decodes or
/// as it is to make what does. That is found out before another decoder is made
/// there, or the browser told that the last went well: Viz only hears as it next
/// draws.
#[cfg(windows)]
#[test]
fn a_driver_that_loses_the_device_is_given_nothing_more() {
    for as_it_decodes in [true, false] {
        let process = Process::new();
        let mut client = process.client(RENDERER);
        let track = if as_it_decodes { &[] } else { LOSES_THE_DEVICE };
        assert_eq!(client.create_as(1, SIZE, track), Ok(()));
        client.create(2);
        client.decode(2, 0, Does::Gives, 1);
        client.assert_told(2, &[picture(0, 0), taken(1)]);
        client.decode(1, 0, Does::LosesTheDevice, 1);
        client.assert_told(1, &[LOST]);
        assert!(!client.creates(3));
        client.tell(2, VideoDecoderMsg::Close);
        client.release(2, 0);
        process.wait_until_all_is_over();
        let did = process.did();
        assert_eq!(did.first(), Some(&Did::Said(true)));
        assert!(!did.contains(&Did::Said(false)));
        drop(client);
        process.end_with_its_device();
    }
}
