//! The decoders with the test in the GPU process's place.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gfx::VideoRotation;
use ipc::TimeTicks;
use media::{VideoDecoder, VideoDecoderError, VideoSinkFactory};
use protocol::video_decoder::DecodedBy::{Hardware, Software};
use protocol::viz::{CompositorFrameSinkMsg, Mailbox, YuvMatrix, YuvRange};

use super::*;
use crate::video_output::VideoOutput;
use crate::video_output::tests::{Images, Source};

const TIMEOUT: Duration = Duration::from_secs(30);
const SIZE: Size = Size::new(640, 360);
/// The first GPU process's channel.
const CHANNEL: u64 = 1;

const INFO: DecodedPictureInfo = DecodedPictureInfo {
    size: SIZE,
    pixel_aspect: Some((4, 3)),
    matrix: 1,
    is_full_range: true,
};

/// What a decoder was told.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Create(DecodedBy, VideoCodec, Size, Vec<u8>),
    /// When its picture is shown, and how long it is.
    Decode(Option<Duration>, usize),
    Finish,
    Reset,
    Release(u64),
    Read(u64),
    Close,
}

/// The GPU process.
#[derive(Clone, Default)]
struct Gpu {
    channel: Arc<Mutex<Option<u64>>>,
    /// What its decoders were told, by their numbers.
    heard: Arc<Mutex<Vec<(u64, Heard)>>>,
    /// None is started in its place any more.
    was_the_last: Arc<AtomicBool>,
    /// It has gone, though its channel is taken to be open yet.
    is_dead: Arc<AtomicBool>,
    /// The same, till someone tells it something: another has come by then.
    is_replaced: Arc<AtomicBool>,
    /// It comes only as someone has asked for it.
    is_late: Arc<AtomicBool>,
    /// Its channel takes no message, as if each were too large.
    refuses: Arc<AtomicBool>,
}

impl DecoderChannel for Gpu {
    fn is_to_gpu_process(&self) -> bool {
        !self.was_the_last.load(Ordering::SeqCst)
    }

    fn open_channel(&self) -> Option<u64> {
        if self.is_late.swap(false, Ordering::SeqCst) {
            return None;
        }
        *self.channel.lock().unwrap()
    }

    fn send(&self, channel: u64, msg: &ToVideoDecoder) -> Result<(), SendError> {
        if self.is_replaced.swap(false, Ordering::SeqCst) {
            *self.channel.lock().unwrap() = Some(channel + 1);
        }
        if self.open_channel() != Some(channel) || self.is_dead.load(Ordering::SeqCst) {
            return Err(SendError::Gone);
        }
        if self.refuses.load(Ordering::SeqCst) {
            return Err(SendError::Refused);
        }
        let heard = match &msg.msg {
            VideoDecoderMsg::Create(config) => Heard::Create(
                config.by,
                config.codec,
                config.size,
                config.extra_data.to_vec(),
            ),
            VideoDecoderMsg::Decode { time, data } => Heard::Decode(*time, data.len()),
            VideoDecoderMsg::Finish => Heard::Finish,
            VideoDecoderMsg::Reset => Heard::Reset,
            VideoDecoderMsg::Release { picture } => Heard::Release(*picture),
            VideoDecoderMsg::Read { picture } => Heard::Read(*picture),
            VideoDecoderMsg::Close => Heard::Close,
        };
        self.heard.lock().unwrap().push((msg.decoder.0, heard));
        Ok(())
    }
}

/// The renderer process, and the GPU process.
struct Process {
    gpu: Gpu,
    decoders: GpuVideoDecoders,
}

impl Process {
    /// No one sees to it that its decoders answer but the test, and whoever reads a
    /// picture waits for longer than that goes on.
    fn new() -> Self {
        let process = Self::looking_every(TIMEOUT);
        process.decoders.0.state().watch = Watch::Needed;
        process
    }

    fn looking_every(look_every: Duration) -> Self {
        let gpu = Gpu::default();
        *gpu.channel.lock().unwrap() = Some(CHANNEL);
        Self {
            decoders: GpuVideoDecoders::looking_every(look_every, gpu.clone()),
            gpu,
        }
    }

    /// Someone who plays a video that is for a GPU.
    fn player(&self) -> Player {
        let woken = Arc::new(AtomicBool::new(false));
        let wakes = Arc::clone(&woken);
        let wake = Arc::new(move || wakes.store(true, Ordering::SeqCst));
        // One of the two formats here, and the other as a `<video>` plays.
        let decoder = self
            .decoders
            .create(Hardware, VideoCodec::Vp9, SIZE, b"avcC", wake);
        let decoder = decoder.expect("one to try");
        let id = decoder.0.id.0;
        let created = Heard::Create(Hardware, VideoCodec::Vp9, SIZE, b"avcC".to_vec());
        assert_eq!(self.heard(), [(id, created)]);
        Player { decoder, id, woken }
    }

    /// The decoder `id` says `msg`.
    fn says(&self, id: u64, msg: VideoDecoderClientMsg) {
        let decoder = VideoDecoderId(id);
        self.decoders
            .received(CHANNEL, FromVideoDecoder { decoder, msg });
    }

    fn has_taken(&self, id: u64, packets: u32) {
        self.says(id, VideoDecoderClientMsg::Taken { packets });
    }

    /// The decoder `id` has `picture`, which is shown after as many seconds.
    fn has_picture(&self, id: u64, epoch: u64, picture: u64) {
        let time = Duration::from_secs(picture);
        let info = INFO;
        self.says(
            id,
            VideoDecoderClientMsg::Picture {
                epoch,
                picture,
                time,
                info,
            },
        );
    }

    /// What the GPU process heard since it was last asked.
    fn heard(&self) -> Vec<(u64, Heard)> {
        std::mem::take(&mut self.gpu.heard.lock().unwrap())
    }
}

struct Player {
    decoder: GpuVideoDecoder,
    id: u64,
    woken: Arc<AtomicBool>,
}

/// What a decoder answered.
#[derive(Debug, PartialEq, Eq)]
enum Answered {
    Picture(u64),
    NeedsPacket,
    Working,
    Over(Over),
}

impl Player {
    fn send(&mut self) -> Result<Sent, Over> {
        self.decoder.send(&[7], None)
    }

    fn ask(&mut self) -> (Answered, Option<HeldPicture>) {
        match self.decoder.receive() {
            Ok(Received::Picture(picture)) => {
                let number = picture.held.id().number;
                (Answered::Picture(number), Some(picture.held))
            }
            Ok(Received::NeedsPacket) => (Answered::NeedsPacket, None),
            Ok(Received::Working) => (Answered::Working, None),
            Err(over) => (Answered::Over(over), None),
        }
    }

    fn assert_answers(&mut self, answer: Answered) {
        assert_eq!(self.ask().0, answer);
    }

    /// The next picture, which is `number`.
    fn takes(&mut self, number: u64) -> HeldPicture {
        let (answer, held) = self.ask();
        assert_eq!(answer, Answered::Picture(number));
        held.unwrap()
    }

    /// Whether it was woken since it was last asked.
    fn was_woken(&self) -> bool {
        self.woken.swap(false, Ordering::SeqCst)
    }
}

/// A decoder is sent packets as long as it has room for them, and whoever asks
/// is woken once it has some again.
#[test]
fn packets_go_while_there_is_room() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    player.assert_answers(Answered::NeedsPacket);
    let times = [Some(Duration::from_millis(40)), None, None, None];
    for time in times {
        assert_eq!(player.decoder.send(&[1, 2, 3], time), Ok(Sent::Taken));
    }
    let sent = times.map(|time| (id, Heard::Decode(time, 3)));
    assert_eq!(process.heard(), sent);
    assert_eq!(player.send(), Ok(Sent::Full));
    player.assert_answers(Answered::Working);
    assert!(!player.was_woken());

    process.has_taken(id, 1);
    assert!(player.was_woken());
    player.assert_answers(Answered::Working);
    assert_eq!(player.send(), Ok(Sent::Taken));
    assert_eq!(player.send(), Ok(Sent::Full));
    process.has_taken(id, 4);
    player.assert_answers(Answered::NeedsPacket);
    process.heard();

    // Nor more bytes than that.
    let long = vec![0; MAX_BYTES_ON_THE_WAY - 1];
    assert_eq!(player.decoder.send(&long, None), Ok(Sent::Taken));
    assert_eq!(player.send(), Ok(Sent::Taken));
    assert_eq!(player.send(), Ok(Sent::Full));
    let sent = [long.len(), 1].map(|len| (id, Heard::Decode(None, len)));
    assert_eq!(process.heard(), sent);
    process.has_taken(id, 1);
    assert_eq!(player.send(), Ok(Sent::Taken));
}

/// One that is too long to send is no reason to wait for room.
#[test]
fn a_packet_that_is_too_long_is_for_another_decoder() {
    let process = Process::new();
    let mut player = process.player();
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.heard();
    let too_long = vec![0; MAX_PACKET_BYTES + 1];
    assert_eq!(player.decoder.send(&too_long, None), Err(Over::Lost));
    assert_eq!(player.send(), Err(Over::Lost));
    player.assert_answers(Answered::Over(Over::Lost));
    assert_eq!(process.heard(), []);
}

/// Pictures come with what is said of them, in their order, and each is the
/// decoder's again once it is let go.
#[test]
fn pictures_go_back_as_they_are_let_go() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.heard();
    process.has_picture(id, 0, 5);
    assert!(player.was_woken());
    process.has_picture(id, 0, 6);
    let Ok(Received::Picture(first)) = player.decoder.receive() else {
        panic!("no picture");
    };
    assert_eq!((first.time, first.info), (Duration::from_secs(5), INFO));
    let expected = DecodedPictureId {
        decoder: VideoDecoderId(id),
        number: 5,
    };
    assert_eq!(first.held.id(), expected);
    let second = player.takes(6);
    // It hasn't said that it is done with the packet.
    player.assert_answers(Answered::Working);
    process.has_taken(id, 1);
    player.assert_answers(Answered::NeedsPacket);

    assert_eq!(process.heard(), []);
    drop(second);
    assert_eq!(process.heard(), [(id, Heard::Release(6))]);
    drop(first);
    assert_eq!(process.heard(), [(id, Heard::Release(5))]);
}

/// Nothing comes after a reset of what was sent before it, though the packets
/// still take room till the decoder is done with them.
#[test]
fn a_reset_forgets_what_came_before() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    for _ in 0..MAX_PACKETS_ON_THE_WAY {
        assert_eq!(player.send(), Ok(Sent::Taken));
    }
    for picture in 0..3 {
        process.has_picture(id, 0, picture);
    }
    let shown = player.takes(0);
    process.heard();
    player.decoder.reset();
    let heard = [Heard::Reset, Heard::Release(1), Heard::Release(2)];
    assert_eq!(process.heard(), heard.map(|heard| (id, heard)));

    player.assert_answers(Answered::Working);
    assert_eq!(player.send(), Ok(Sent::Full));
    // It had yet to hear.
    process.has_picture(id, 0, 3);
    assert_eq!(process.heard(), [(id, Heard::Release(3))]);
    player.assert_answers(Answered::Working);
    process.has_taken(id, 4);
    player.assert_answers(Answered::NeedsPacket);
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.has_picture(id, 1, 4);
    let next = player.takes(4);
    process.heard();
    drop((shown, next));
    let back = [Heard::Release(0), Heard::Release(4)];
    assert_eq!(process.heard(), back.map(|heard| (id, heard)));
}

/// After the last packet a decoder has pictures left, till it says that it has
/// none, and takes no packet before it is reset.
#[test]
fn the_last_pictures_come_once_there_are_no_more_packets() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    let finished = |epoch| process.says(id, VideoDecoderClientMsg::Finished { epoch });
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.heard();
    player.decoder.finish();
    player.decoder.finish();
    assert_eq!(process.heard(), [(id, Heard::Finish)]);
    assert_eq!(player.send(), Ok(Sent::Full));
    process.has_taken(id, 1);
    player.assert_answers(Answered::Working);
    process.has_picture(id, 0, 0);
    player.was_woken();
    finished(0);
    assert!(player.was_woken());
    let last = player.takes(0);
    player.assert_answers(Answered::NeedsPacket);
    assert_eq!(player.send(), Ok(Sent::Full));
    drop(last);
    process.heard();
    player.decoder.finish();
    assert_eq!(process.heard(), []);

    player.decoder.reset();
    player.decoder.finish();
    let heard = [Heard::Reset, Heard::Finish];
    assert_eq!(process.heard(), heard.map(|heard| (id, heard)));
    // As it said before it heard of the reset.
    finished(0);
    player.assert_answers(Answered::Working);
    finished(1);
    player.assert_answers(Answered::NeedsPacket);
    player.decoder.reset();
    assert_eq!(player.send(), Ok(Sent::Taken));
}

/// A decoder that is dropped has its pictures back, those that it had yet to
/// say it had too; one that is shown is so for as long as that takes.
#[test]
fn nothing_is_left_of_a_decoder_that_is_dropped() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.has_picture(id, 0, 0);
    process.has_picture(id, 0, 1);
    let shown = player.takes(0);
    process.heard();
    drop(player);
    let heard = [Heard::Close, Heard::Release(1)];
    assert_eq!(process.heard(), heard.map(|heard| (id, heard)));
    assert!(process.decoders.0.decoders().is_empty());

    process.has_picture(id, 0, 2);
    assert_eq!(process.heard(), [(id, Heard::Release(2))]);
    process.has_taken(id, 1);
    process.says(id, VideoDecoderClientMsg::Lost);
    let next = process.player();
    assert_ne!(next.id, id);
    drop(shown);
    assert_eq!(process.heard(), [(id, Heard::Release(0))]);
}

/// A decoder that can't go on says so, after the pictures that it told of
/// before.
#[test]
fn one_that_cant_go_on_is_lost() {
    let process = Process::new();
    let mut player = process.player();
    let mut other = process.player();
    let id = player.id;
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.has_picture(id, 0, 0);
    player.was_woken();
    process.says(id, VideoDecoderClientMsg::Lost);
    assert!(player.was_woken());
    process.heard();
    assert_eq!(player.send(), Err(Over::Lost));
    let shown = player.takes(0);
    player.assert_answers(Answered::Over(Over::Lost));
    process.has_picture(id, 0, 1);
    player.assert_answers(Answered::Over(Over::Lost));
    assert_eq!(process.heard(), [(id, Heard::Release(1))]);
    drop(shown);
    assert_eq!(process.heard(), [(id, Heard::Release(0))]);
    assert!(!other.was_woken());
    assert_eq!(other.send(), Ok(Sent::Taken));
}

/// The decoders go with their GPU process, and so do the pictures that they told
/// of; the next one's are others.
#[test]
fn decoders_go_with_their_gpu_process() {
    let process = Process::new();
    let mut first = process.player();
    let mut second = process.player();
    assert_eq!(first.send(), Ok(Sent::Taken));
    process.has_picture(first.id, 0, 0);
    process.has_picture(first.id, 0, 1);
    let shown = first.takes(0);
    first.was_woken();

    // Known before the IO thread has heard it, by who has something to say.
    *process.gpu.channel.lock().unwrap() = Some(CHANNEL + 1);
    assert_eq!(second.send(), Err(Over::Gone));
    process.heard();
    let mut third = process.player();
    process.decoders.gone(CHANNEL);
    for player in [&mut first, &mut second] {
        assert!(player.was_woken());
        player.assert_answers(Answered::Over(Over::Gone));
    }
    assert!(!third.was_woken());
    assert_eq!(third.send(), Ok(Sent::Taken));
    process.heard();
    // What the next one says of them is of no decoder that it has.
    let picture = VideoDecoderClientMsg::Picture {
        epoch: 0,
        picture: 2,
        time: Duration::ZERO,
        info: INFO,
    };
    let says = FromVideoDecoder {
        decoder: VideoDecoderId(first.id),
        msg: picture,
    };
    process.decoders.received(CHANNEL + 1, says);
    assert_eq!(process.heard(), [(first.id, Heard::Release(2))]);
    assert!(!first.was_woken());
    drop((shown, first, second));
    assert_eq!(process.heard(), [], "of no use to the next");
}

/// Until there is a GPU process, someone who plays a video waits for it, and is woken
/// once it comes, or once none will: if they still wait.
#[test]
fn a_video_waits_for_a_gpu_process() {
    let process = Process::new();
    let come = |channel| *process.gpu.channel.lock().unwrap() = channel;
    let try_one = |woken: &Arc<AtomicBool>| {
        let wakes = Arc::clone(woken);
        let wake: Wake = Arc::new(move || wakes.store(true, Ordering::SeqCst));
        let made =
            process
                .decoders
                .create(Hardware, VideoCodec::H264, SIZE, &[], Arc::clone(&wake));
        (made, wake)
    };
    let [first, second, third] = [(); 3].map(|()| Arc::<AtomicBool>::default());
    let was_woken = |woken: &Arc<AtomicBool>| woken.swap(false, Ordering::SeqCst);

    // Before the first has come.
    come(None);
    let (none, waits) = try_one(&first);
    assert_eq!(none.err(), Some(NoDecoder::Yet));
    let (none, has_left) = try_one(&second);
    assert_eq!(none.err(), Some(NoDecoder::Yet));
    drop(has_left);
    assert_eq!(process.heard(), []);
    come(Some(CHANNEL));
    process.decoders.may_go_on();
    assert!(was_woken(&first));
    assert!(!was_woken(&second));
    // Once.
    process.decoders.may_go_on();
    assert!(!was_woken(&first));
    drop(waits);
    let (made, _) = try_one(&first);
    let decoder = made.expect("one to try");
    process.heard();

    // It has gone, which nobody has heard yet, but who tells it something.
    process.gpu.is_dead.store(true, Ordering::SeqCst);
    let (none, waits) = try_one(&third);
    assert_eq!(none.err(), Some(NoDecoder::Yet));
    process.decoders.gone(CHANNEL);
    drop(decoder);
    assert!(!was_woken(&third));
    process.gpu.is_dead.store(false, Ordering::SeqCst);
    come(Some(CHANNEL + 1));
    process.decoders.may_go_on();
    assert!(was_woken(&third));
    drop(waits);
    process.heard();
    assert!(try_one(&third).0.is_ok());
    assert_eq!(process.heard().len(), 2, "made, and closed");

    // Many who come and go leave nothing behind.
    come(None);
    for _ in 0..9 {
        assert_eq!(try_one(&third).0.err(), Some(NoDecoder::Yet));
    }
    assert_eq!(process.decoders.0.state().waiting.len(), 1);
    // There is no other.
    let (none, waits) = try_one(&first);
    assert_eq!(none.err(), Some(NoDecoder::Yet));
    process.gpu.was_the_last.store(true, Ordering::SeqCst);
    process.decoders.may_go_on();
    assert!(was_woken(&first));
    drop(waits);
    let never = NoDecoder::Never(media::Error::NotSupported);
    assert_eq!(try_one(&first).0.err(), Some(never));
}

/// The next has come by the time that someone finds that the last has gone.
#[test]
fn a_video_goes_on_with_the_next_gpu_process() {
    let process = Process::new();
    process.gpu.is_replaced.store(true, Ordering::SeqCst);
    let made = process
        .decoders
        .create(Hardware, VideoCodec::H264, SIZE, &[], Arc::new(|| ()));
    assert_eq!(made.expect("one to try").0.channel, CHANNEL + 1);
}

/// Nobody is told of one that came as it was asked for: it is there already.
#[test]
fn a_gpu_process_may_come_as_it_is_asked_for() {
    let process = Process::new();
    process.gpu.is_late.store(true, Ordering::SeqCst);
    let made = process
        .decoders
        .create(Hardware, VideoCodec::H264, SIZE, &[], Arc::new(|| ()));
    assert!(made.is_ok());
}

/// Whoever plays a video is told whether another may do it once there is another process:
/// what comes first counts.
#[test]
fn a_decoder_that_cant_isnt_one_whose_process_has_gone() {
    let process = Process::new();
    let packet = VideoPacket {
        data: [7; 5].as_slice().into(),
        time: None,
        duration: Duration::from_millis(40),
        is_key: true,
    };
    let (mut decoder, _) = process.plays();
    process.gpu.refuses.store(true, Ordering::SeqCst);
    assert_eq!(decoder.send(&packet), Err(VideoDecoderError::Lost));
    process.gpu.refuses.store(false, Ordering::SeqCst);
    let (mut other, id) = process.plays();
    process.says(id, VideoDecoderClientMsg::Lost);
    let (mut third, _) = process.plays();
    process.decoders.gone(CHANNEL);
    for (decoder, error) in [
        (&mut decoder, VideoDecoderError::Lost),
        (&mut other, VideoDecoderError::Lost),
        (&mut third, VideoDecoderError::Gone),
    ] {
        assert_eq!(decoder.receive().err(), Some(error));
        assert_eq!(decoder.send(&packet), Err(error));
    }
}

/// There is no decoder to try for a video that is too small, or whose file has
/// more to say than any has.
#[test]
fn some_videos_are_not_for_the_gpu() {
    let process = Process::new();
    let tried = |size, extra_data: &[u8]| {
        let wake = Arc::new(|| ());
        let decoder = process
            .decoders
            .create(Hardware, VideoCodec::H264, size, extra_data, wake);
        decoder.is_ok()
    };
    let most = vec![0; protocol::video_decoder::MAX_EXTRA_DATA_BYTES];
    let more = vec![0; most.len() + 1];
    assert!(!tried(Size::new(640, 48), &[]));
    assert!(!tried(SIZE, &more));
    assert_eq!(process.heard(), []);
    assert!(tried(SIZE, &most));
}

/// A player tries the hardware first, and then the system's software where that is used:
/// nowhere else is the GPU process asked for it.
#[test]
fn a_player_tries_the_systems_software_after_the_hardware() {
    let process = Process::new();
    let tried = |codec, size| {
        let config = VideoConfig {
            size,
            ..track(codec)
        };
        for factory in process.decoders.factories() {
            drop(factory.create(&config, Arc::new(|| ())));
        }
        let heard = process.heard().into_iter();
        let by = heard.filter_map(|(_, heard)| match heard {
            Heard::Create(by, _, its, _) => {
                assert_eq!(its, size);
                Some(by)
            }
            _ => None,
        });
        by.collect::<Vec<_>>()
    };
    let small = Size::new(2, 2);
    let (h264, vp9) = (media::VideoCodec::H264, media::VideoCodec::Vp9);
    let is_macos = cfg!(target_os = "macos");
    let expected: &[_] = if is_macos {
        &[Hardware, Software]
    } else {
        &[Hardware]
    };
    assert_eq!(tried(h264, SIZE), expected);
    assert_eq!(tried(vp9, SIZE), [Hardware]);
    let expected: &[_] = if is_macos { &[Software] } else { &[] };
    assert_eq!(tried(h264, small), expected);
    assert_eq!(tried(vp9, small), []);
}

/// It is known before one is made that the system's software decodes H.264, as long as
/// there is a GPU process, or the next one is coming.
#[test]
fn what_the_systems_software_decodes_is_known() {
    let Process { gpu, decoders } = Process::new();
    let is_macos = cfg!(target_os = "macos");
    for channel in [Some(CHANNEL), None] {
        *gpu.channel.lock().unwrap() = channel;
        assert_eq!(decoders.can_decode(VideoCodec::H264), is_macos);
        assert!(!decoders.can_decode(VideoCodec::Vp9));
    }
    // Of what makes a player's, the first is the hardware, which may refuse any.
    let sure = |codec, size| {
        let config = VideoConfig {
            size,
            ..track(codec)
        };
        let factories = decoders.factories().into_iter();
        factories
            .map(|factory| factory.can_decode(&config))
            .collect::<Vec<_>>()
    };
    let (h264, vp9) = (media::VideoCodec::H264, media::VideoCodec::Vp9);
    assert_eq!(sure(h264, SIZE), [false, is_macos]);
    assert_eq!(sure(vp9, SIZE), [false, false]);
    assert_eq!(sure(h264, Size::new(8200, 16)), [false, false]);
    gpu.was_the_last.store(true, Ordering::SeqCst);
    assert!(!decoders.can_decode(VideoCodec::H264));
    assert_eq!(sure(h264, SIZE), [false, false]);
}

/// What makes no sense, of a GPU process that something took over, has whoever
/// asks neither wait for ever nor ask for ever.
#[test]
fn a_decoder_that_makes_no_sense_is_asked_as_any_other() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    process.says(id, VideoDecoderClientMsg::Finished { epoch: 0 });
    player.assert_answers(Answered::NeedsPacket);
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.has_taken(id, u32::MAX);
    player.assert_answers(Answered::NeedsPacket);
    for _ in 0..MAX_PACKETS_ON_THE_WAY {
        assert_eq!(player.send(), Ok(Sent::Taken));
    }
    assert_eq!(player.send(), Ok(Sent::Full));
    process.heard();
    // The same number for two pictures.
    process.has_picture(id, 0, 0);
    process.has_picture(id, 0, 0);
    drop((player.takes(0), player.takes(0)));
    let back = [Heard::Release(0), Heard::Release(0)];
    assert_eq!(process.heard(), back.map(|heard| (id, heard)));
}

/// Looks so many times.
fn look(process: &Process, times: u32) {
    for _ in 0..times {
        assert!(process.decoders.0.look());
    }
}

/// A decoder that was sent something, and says nothing for ten seconds, isn't
/// waited for any more, though others are.
#[test]
fn one_that_doesnt_answer_is_lost() {
    let process = Process::new();
    let mut player = process.player();
    let mut other = process.player();
    let id = player.id;
    // It has nothing to say.
    look(&process, 1);
    process.decoders.0.state().watch = Watch::Needed;
    look(&process, 1);
    process.decoders.0.state().watch = Watch::Needed;

    assert_eq!(player.send(), Ok(Sent::Taken));
    look(&process, MOST_SILENT_LOOKS);
    // Whatever it says.
    process.has_taken(id, 0);
    look(&process, MOST_SILENT_LOOKS);
    process.has_picture(id, 9, 0);
    look(&process, MOST_SILENT_LOOKS);
    player.was_woken();
    player.assert_answers(Answered::Working);
    assert_eq!(other.send(), Ok(Sent::Taken));
    look(&process, 1);
    assert!(player.was_woken());
    player.assert_answers(Answered::Over(Over::Lost));
    assert!(!other.was_woken());
    other.assert_answers(Answered::Working);
    look(&process, MOST_SILENT_LOOKS);
    other.assert_answers(Answered::Over(Over::Lost));
}

/// The ten seconds are counted from when it is its turn: not while whoever plays
/// the video has all the pictures that it may.
#[test]
fn it_is_only_waited_for_when_it_is_its_turn() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    let look = |times| {
        for _ in 0..times {
            process.decoders.0.state().watch = Watch::Needed;
            look(&process, 1);
        }
    };
    // Its turn, till a reset: what it owed is no longer waited for.
    player.decoder.finish();
    look(MOST_SILENT_LOOKS);
    player.decoder.reset();
    look(2 * MOST_SILENT_LOOKS);
    assert_eq!(player.send(), Ok(Sent::Taken));
    look(MOST_SILENT_LOOKS);
    player.assert_answers(Answered::Working);

    let most = MAX_PICTURES_HELD as u64;
    for picture in 0..most {
        process.has_picture(id, 1, picture);
    }
    look(2 * MOST_SILENT_LOOKS);
    let mut shown: VecDeque<_> = (0..most).map(|picture| player.takes(picture)).collect();
    look(2 * MOST_SILENT_LOOKS);
    player.assert_answers(Answered::Working);
    shown.pop_front();
    look(MOST_SILENT_LOOKS);
    player.assert_answers(Answered::Working);
    look(1);
    player.assert_answers(Answered::Over(Over::Lost));
}

/// Someone looks while a decoder is waited for, and no longer.
#[test]
fn no_one_looks_when_there_is_nothing_to_see() {
    let watch = |process: &Process| process.decoders.0.state().watch;
    let process = Process::new();
    let mut player = process.player();
    let look = || process.decoders.0.look();
    assert_eq!(player.send(), Ok(Sent::Taken));
    assert!(look());
    assert_eq!(watch(&process), Watch::Needed);
    process.has_taken(player.id, 1);
    assert!(look());
    assert_eq!(watch(&process), Watch::Idle);
    // There was, in between.
    assert_eq!(player.send(), Ok(Sent::Taken));
    process.has_taken(player.id, 1);
    assert!(look());
    assert!(!look());
    assert_eq!(watch(&process), Watch::None);

    // By itself: twice, as it is another who looks the second time.
    let process = Process::looking_every(Duration::from_millis(1));
    for _ in 0..2 {
        let mut player = process.player();
        assert_eq!(player.send(), Ok(Sent::Taken));
        let started = Instant::now();
        let wait_until = |is_so: &mut dyn FnMut() -> bool| {
            while !is_so() {
                assert!(started.elapsed() < TIMEOUT);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        wait_until(&mut || player.was_woken());
        player.assert_answers(Answered::Over(Over::Lost));
        wait_until(&mut || watch(&process) == Watch::None);
        drop(player);
        process.heard();
    }
}

/// The samples that the GPU process sends of a picture.
fn samples_of(id: u64, number: u64, samples: Option<&[u8]>) -> PictureSamples {
    PictureSamples {
        picture: DecodedPictureId {
            decoder: VideoDecoderId(id),
            number,
        },
        samples: samples.map(|samples| BoundedBigBuffer::try_copy_from_slice(samples).unwrap()),
    }
}

impl Process {
    /// What `held` is read as, if once it asks the GPU process does as
    /// `answers` says.
    fn reads(&self, held: &HeldPicture, answers: impl FnOnce()) -> Option<Vec<u8>> {
        std::thread::scope(|scope| {
            let read = scope.spawn(|| held.read());
            self.wait_for_a_read(held);
            answers();
            read.join().unwrap().map(Vec::from)
        })
    }

    /// What comes next, which is waited for.
    fn hears(&self) -> Vec<(u64, Heard)> {
        let started = Instant::now();
        loop {
            let heard = self.heard();
            if !heard.is_empty() {
                return heard;
            }
            assert!(started.elapsed() < TIMEOUT, "it says something");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for_a_read(&self, held: &HeldPicture) {
        let id = held.id();
        assert_eq!(self.hears(), [(id.decoder.0, Heard::Read(id.number))]);
    }

    fn is_read(&self) -> bool {
        self.decoders.0.state().reading.is_some()
    }
}

/// Who reads a picture waits for the GPU process to answer for that one, or to be
/// gone.
#[test]
fn a_picture_is_read_as_the_gpu_process_answers() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    process.has_picture(id, 0, 0);
    process.has_picture(id, 0, 1);
    let held = [player.takes(0), player.takes(1)];
    let answers = |number, samples: Option<&[u8]>| {
        let samples = samples_of(id, number, samples);
        process.decoders.has_read(CHANNEL, samples);
    };
    // None asked for this yet, or ever will.
    answers(0, Some(&[9]));
    let read = process.reads(&held[0], || {
        answers(1, Some(&[8]));
        let of_another = samples_of(id + 1, 0, Some(&[7]));
        process.decoders.has_read(CHANNEL, of_another);
        let of_a_later_process = samples_of(id, 0, Some(&[6]));
        process.decoders.has_read(CHANNEL + 1, of_a_later_process);
        // Another GPU process's channel is over.
        process.decoders.gone(CHANNEL + 1);
        assert!(process.is_read());
        answers(0, Some(&[1, 2, 3]));
    });
    assert_eq!(read, Some(vec![1, 2, 3]));
    assert_eq!(process.reads(&held[1], || answers(1, None)), None);
    assert_eq!(process.heard(), []);

    let read = process.reads(&held[1], || process.decoders.gone(CHANNEL));
    assert_eq!(read, None);
    assert!(!process.is_read());
    *process.gpu.channel.lock().unwrap() = Some(CHANNEL + 1);
    assert_eq!(held[0].read(), None);
    assert!(!process.is_read());
    assert_eq!(process.heard(), []);
}

/// Several canvases are drawn at once, each by a thread, and the GPU process reads one
/// picture at a time: each has its own in the end.
#[test]
fn threads_take_turns_to_read() {
    let process = Process::new();
    let mut player = process.player();
    let id = player.id;
    let numbers = 0..4_u8;
    let held: Vec<_> = numbers
        .clone()
        .map(|number| {
            process.has_picture(id, 0, number.into());
            player.takes(number.into())
        })
        .collect();
    process.heard();
    std::thread::scope(|scope| {
        let reads: Vec<_> = held
            .iter()
            .map(|held| scope.spawn(|| held.read().map(Vec::from)))
            .collect();
        for _ in numbers.clone() {
            let asked = process.hears();
            let [(_, Heard::Read(number))] = asked[..] else {
                panic!("one at a time: {asked:?}");
            };
            let samples = samples_of(id, number, Some(&[number as u8; 3]));
            process.decoders.has_read(CHANNEL, samples);
        }
        for (read, number) in reads.into_iter().zip(numbers.clone()) {
            assert_eq!(read.join().unwrap(), Some(vec![number; 3]));
        }
    });
    assert_eq!(process.heard(), []);
}

/// A GPU process that doesn't answer is waited for once: nothing more is asked of it
/// till it does.
#[test]
fn a_gpu_process_that_doesnt_answer_is_not_asked_again() {
    let look_every = Duration::from_millis(1);
    let process = Process::looking_every(look_every);
    let mut player = process.player();
    let id = player.id;
    process.has_picture(id, 0, 0);
    let held = player.takes(0);
    let started = Instant::now();
    assert_eq!(held.read(), None);
    assert!(started.elapsed() >= look_every * MOST_SILENT_LOOKS);
    assert_eq!(process.heard(), [(id, Heard::Read(0))]);
    assert_eq!(held.read(), None);
    assert_eq!(process.heard(), []);
    let answers = || {
        let samples = samples_of(id, 0, Some(&[5]));
        process.decoders.has_read(CHANNEL, samples);
    };
    // Too late for whom it is for.
    answers();
    assert!(!process.is_read());
    assert_eq!(held.read(), None);
    assert_eq!(process.heard(), [(id, Heard::Read(0))]);
}

/// A track that is for a GPU, whose file says nothing of its colors.
fn track(codec: media::VideoCodec) -> VideoConfig {
    VideoConfig {
        codec,
        size: SIZE,
        pixel_aspect: None,
        rotation: VideoRotation::Quarter,
        color_space: None,
        is_pushed: false,
        extra_data: b"avcC".as_slice().into(),
    }
}

impl Process {
    /// What plays a `<video>`'s track, and the number of the decoder it has.
    fn plays(&self) -> (Box<dyn VideoDecoder>, u64) {
        let factory = &self.decoders.factories()[0];
        let decoder = factory.create(&track(media::VideoCodec::H264), Arc::new(|| ()));
        let decoder = decoder.expect("one to try");
        let created = Heard::Create(Hardware, VideoCodec::H264, SIZE, b"avcC".to_vec());
        let heard = self.heard();
        let [(id, first)] = &heard[..] else {
            panic!("{heard:?}");
        };
        assert_eq!(*first, created);
        (decoder, *id)
    }
}

/// What a `<video>`'s player has is the same decoder, and pictures that say what they
/// are, as those do that are decoded in its own process.
#[test]
fn a_video_is_played_by_it() {
    let process = Process::new();
    let factory = &process.decoders.factories()[0];
    // Whether there is one for it here, only the GPU process knows.
    let vp9 = factory.create(&track(media::VideoCodec::Vp9), Arc::new(|| ()));
    drop(vp9.expect("one to try"));
    let created = Heard::Create(Hardware, VideoCodec::Vp9, SIZE, b"avcC".to_vec());
    assert_eq!(
        process.heard(),
        [created, Heard::Close].map(|heard| (0, heard))
    );

    let (mut decoder, id) = process.plays();
    assert_eq!(decoder.most_held(), MAX_PICTURES_HELD);
    let packet = |time| VideoPacket {
        data: [7; 5].as_slice().into(),
        time,
        duration: Duration::from_millis(40),
        is_key: true,
    };
    let time = Some(Duration::from_secs(3));
    assert!(matches!(
        decoder.receive(),
        Ok(media::Received::NeedsPacket)
    ));
    assert_eq!(decoder.send(&packet(time)), Ok(Sent::Taken));
    assert_eq!(decoder.send(&packet(None)), Ok(Sent::Taken));
    let sent = [time, None].map(|time| (id, Heard::Decode(time, 5)));
    assert_eq!(process.heard(), sent);
    assert!(matches!(decoder.receive(), Ok(media::Received::Working)));
    process.has_picture(id, 0, 3);
    let Ok(media::Received::Picture(picture)) = decoder.receive() else {
        panic!("no picture");
    };
    assert_eq!(picture.time, Duration::from_secs(3));
    assert_eq!(picture.size, SIZE);
    // As the stream says: its pixels are wider than high, and its colors HD's, in all
    // of a byte.
    assert_eq!(picture.natural_size, Size::new(853, 360));
    let colors = YuvColorSpace {
        matrix: YuvMatrix::Bt709,
        range: YuvRange::Full,
    };
    assert_eq!(picture.color_space, colors);
    assert!(picture.planes().is_none());
    assert_eq!(process.heard(), []);
    drop(picture);
    assert_eq!(process.heard(), [(id, Heard::Release(3))]);

    decoder.finish();
    decoder.reset();
    let heard = [Heard::Finish, Heard::Reset];
    assert_eq!(process.heard(), heard.map(|heard| (id, heard)));
    process.says(id, VideoDecoderClientMsg::Lost);
    assert_eq!(decoder.send(&packet(None)), Err(VideoDecoderError::Lost));
    assert_eq!(decoder.receive().err(), Some(VideoDecoderError::Lost));
    drop(decoder);
    assert_eq!(process.heard(), [(id, Heard::Close)]);
}

/// The picture of a `<video>` that a decoder has, which is told by `channel`, and what the GPU
/// process there knows it by.
pub(crate) fn left_on_gpu(channel: u64) -> (Arc<VideoFrame>, DecodedPictureId) {
    let process = Process::new();
    *process.gpu.channel.lock().unwrap() = Some(channel);
    let (mut decoder, id) = process.plays();
    let id = DecodedPictureId {
        decoder: VideoDecoderId(id),
        number: 3,
    };
    let has = VideoDecoderClientMsg::Picture {
        epoch: 0,
        picture: id.number,
        time: Duration::ZERO,
        info: INFO,
    };
    let told = FromVideoDecoder {
        decoder: id.decoder,
        msg: has,
    };
    process.decoders.received(channel, told);
    match decoder.receive() {
        Ok(media::Received::Picture(picture)) => (Arc::new(picture), id),
        _ => panic!("no picture"),
    }
}

/// Script draws a picture as its samples have it, which are read once; and then it is
/// the decoder's again as soon as the player is done with it, whatever script keeps.
#[test]
fn script_has_its_pixels() {
    let process = Process::new();
    let (mut decoder, id) = process.plays();
    process.has_picture(id, 0, 3);
    let Ok(media::Received::Picture(picture)) = decoder.receive() else {
        panic!("no picture");
    };
    let picture = Arc::new(picture);
    let image = picture.image();
    assert_eq!(process.heard(), [], "nobody draws it yet");
    // Without color, and as bright as the sample says, since they have all of a byte.
    let count = (SIZE.width * SIZE.height) as usize;
    let samples: Vec<u8> = (0..count)
        .map(|at| (at % 251) as u8)
        .chain(std::iter::repeat_n(128, count / 2))
        .collect();
    let pixels = std::thread::scope(|scope| {
        let drawn = scope.spawn(|| image.pixels().map(|pixels| pixels.into_owned()));
        process.wait_for_a_read(&TrackPicture::of(&picture).unwrap().held);
        let samples = samples_of(id, 3, Some(&samples));
        process.decoders.has_read(CHANNEL, samples);
        drawn.join().unwrap().expect("its pixels")
    });
    // Its first column from the bottom up is the first row.
    let (width, height) = (SIZE.width as usize, SIZE.height as usize);
    let (pixels, []) = pixels.as_chunks::<4>() else {
        panic!("no whole pixels");
    };
    assert_eq!(pixels.len(), count);
    for (at, pixel) in pixels.iter().enumerate() {
        let (x, y) = (at / height, height - 1 - at % height);
        let bright = samples[y * width + x];
        assert_eq!(*pixel, [bright, bright, bright, 255], "{x} {y}");
    }

    assert_eq!(process.heard(), []);
    drop(picture);
    assert_eq!(process.heard(), [(id, Heard::Release(3))]);
    assert!(image.pixels().is_some());
    assert_eq!(process.heard(), []);
}

/// Canvases are drawn with a picture where it is, as that is to be shown: it is the decoder's
/// again once the player and they are done with it. Not if another GPU process is there by
/// now, nor once it was read, and then it is no longer there for that.
#[test]
fn canvases_have_the_picture_that_is_on_the_gpu() {
    let process = Process::new();
    let (mut decoder, id) = process.plays();
    let mut next = |number| {
        process.has_picture(id, 0, number);
        match decoder.receive() {
            Ok(media::Received::Picture(picture)) => Arc::new(picture),
            _ => panic!("no picture"),
        }
    };
    let on_gpu = |image: &ImageData| process.decoders.on_gpu(image);
    let picture = next(3);
    let image = picture.image();
    let VideoOnGpu {
        picture: its,
        conversion,
        held,
    } = on_gpu(&image).expect("it is there");
    let decoder_id = VideoDecoderId(id);
    let expected = DecodedPictureId {
        decoder: decoder_id,
        number: 3,
    };
    assert_eq!(its, expected);
    let expected = VideoConversion {
        color_space: picture.color_space,
        rotation: picture.rotation,
        is_flipped: false,
    };
    assert_ne!(expected.rotation, gfx::VideoRotation::None);
    assert_eq!(conversion, expected);
    drop((picture, image));
    assert_eq!(process.heard(), [], "a canvas is drawn with it yet");
    drop(held);
    assert_eq!(process.heard(), [(id, Heard::Release(3))]);

    let picture = next(4);
    let image = picture.image();
    *process.gpu.channel.lock().unwrap() = Some(CHANNEL + 1);
    assert!(on_gpu(&image).is_none(), "it is another's");
    *process.gpu.channel.lock().unwrap() = Some(CHANNEL);
    assert!(on_gpu(&image).is_some());
    std::thread::scope(|scope| {
        let read = scope.spawn(|| image.pixels().is_some());
        process.wait_for_a_read(&TrackPicture::of(&picture).unwrap().held);
        let samples = vec![9; (SIZE.width * SIZE.height * 3 / 2) as usize];
        let samples = samples_of(id, 4, Some(&samples));
        process.decoders.has_read(CHANNEL, samples);
        assert!(read.join().unwrap());
    });
    assert!(on_gpu(&image).is_none(), "its pixels are here");
    let other = ImageData::decoded(Size::new(1, 1), vec![0; 4]);
    assert!(on_gpu(&other).is_none());
}

/// Viz can make one image of a picture, once. So it stays while the player has the
/// picture, which may be one of the next, then not, as the video is paused, and then
/// again; and then it goes, and the decoder has the picture again: not while Viz may
/// still show it, though the player is done with it.
#[test]
fn a_picture_is_the_same_image_whenever_it_is_shown() {
    let process = Process::new();
    let (mut decoder, id) = process.plays();
    let mut pictures: Vec<_> = (0..3)
        .map(|number| {
            process.has_picture(id, 0, number);
            match decoder.receive() {
                Ok(media::Received::Picture(picture)) => Arc::new(picture),
                _ => panic!("no picture"),
            }
        })
        .collect();
    let viz = Images::new();
    let output = VideoOutput {
        images: Some(Arc::clone(&viz.images)),
        memory: VideoMemory::new(),
        on_open: Box::new(|_| ()),
    };
    let (hear, _heard) = crossbeam_channel::unbounded();
    let mut sink = output.create(Arc::new(Source(hear))).unwrap();
    const HOUR: Duration = Duration::from_secs(3600);
    // No longer ago than any computer has been on for: its clock may start then.
    let start = TimeTicks::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap();
    // The first at 0 has been seen for a second, and the next, or one at 1, isn't for
    // an hour.
    let mut shows_from = |first: u32, pictures: &[Arc<VideoFrame>]| {
        let at = |number| start.checked_add(HOUR * number).unwrap();
        let shown: Vec<_> = (first..)
            .zip(pictures)
            .map(|(number, one)| (Arc::clone(one), at(number)))
            .collect();
        sink.show(&shown);
        drop(shown);
        viz.sent.try_iter().collect::<Vec<_>>()
    };

    let told = shows_from(0, &pictures);
    let made: Vec<Mailbox> = (0..)
        .zip(&told[..3])
        .map(|(number, msg)| match msg {
            CompositorFrameSinkMsg::CreateDecodedImage {
                mailbox, picture, ..
            } => {
                assert_eq!((picture.decoder.0, picture.number), (id, number));
                *mailbox
            }
            msg => panic!("{msg:?}"),
        })
        .collect();
    let assert_shows = |told: &[CompositorFrameSinkMsg], images: &[Mailbox]| {
        let [CompositorFrameSinkMsg::SetVideoFrames { frames, .. }] = told else {
            panic!("{told:?}");
        };
        let shown: Vec<_> = frames.iter().map(|frame| frame.image).collect();
        assert_eq!(shown, images);
    };
    assert_shows(&told[3..], &made);
    assert_shows(&shows_from(0, &pictures[..1]), &made[..1]);
    assert_shows(&shows_from(0, &pictures), &made);

    assert_shows(&shows_from(0, &pictures[..1]), &made[..1]);
    assert_eq!(process.heard(), []);
    let gone = |told: &[CompositorFrameSinkMsg]| {
        let gone = told.iter().filter_map(|msg| match msg {
            CompositorFrameSinkMsg::DestroySharedImage { mailbox } => Some(*mailbox),
            _ => None,
        });
        gone.collect::<Vec<_>>()
    };
    pictures.pop();
    assert_eq!(process.heard(), [(id, Heard::Release(2))]);
    let told: Vec<_> = viz.sent.try_iter().collect();
    assert_eq!(gone(&told), made[2..]);
    // The first is on the screen till the time of the next comes, and the sink has
    // nothing more to say of it.
    pictures.remove(0);
    assert_shows(&shows_from(1, &pictures), &made[1..2]);
    assert_eq!(process.heard(), []);
    let told = shows_from(0, &pictures);
    assert_shows(&told[..1], &made[1..2]);
    assert_eq!(gone(&told), made[..1]);
    assert_eq!(process.heard(), [(id, Heard::Release(0))]);
    // The last stays till the way to the screen ends.
    pictures.clear();
    assert_eq!(process.heard(), []);
    drop(sink);
    let told: Vec<_> = viz.sent.try_iter().collect();
    assert_eq!(gone(&told), made[1..2]);
    assert_eq!(process.heard(), [(id, Heard::Release(1))]);
}
