//! The decoders with the test in the GPU process's place.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::*;

const TIMEOUT: Duration = Duration::from_secs(30);
const SIZE: Size = Size::new(640, 360);
/// The first GPU process's channel.
const CHANNEL: u64 = 1;

const INFO: DecodedPictureInfo = DecodedPictureInfo {
    size: SIZE,
    pixel_aspect: Some((4, 3)),
    matrix: 1,
    is_full_range: false,
};

/// What a decoder was told.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Create(Size, Vec<u8>),
    /// When its picture is shown, and how long it is.
    Decode(Option<Duration>, usize),
    Finish,
    Reset,
    Release(u64),
    Close,
}

/// The GPU process.
#[derive(Clone, Default)]
struct Gpu {
    channel: Arc<Mutex<Option<u64>>>,
    /// What its decoders were told, by their numbers.
    heard: Arc<Mutex<Vec<(u64, Heard)>>>,
}

impl DecoderChannel for Gpu {
    fn open_channel(&self) -> Option<u64> {
        *self.channel.lock().unwrap()
    }

    fn send(&self, channel: u64, msg: &ToVideoDecoder) -> Result<(), SendError> {
        if self.open_channel() != Some(channel) {
            return Err(SendError::Gone);
        }
        let heard = match &msg.msg {
            VideoDecoderMsg::Create(config) => {
                Heard::Create(config.size, config.extra_data.to_vec())
            }
            VideoDecoderMsg::Decode { time, data } => Heard::Decode(*time, data.len()),
            VideoDecoderMsg::Finish => Heard::Finish,
            VideoDecoderMsg::Reset => Heard::Reset,
            VideoDecoderMsg::Release { picture } => Heard::Release(*picture),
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
    /// No one sees to it that its decoders answer but the test.
    fn new() -> Self {
        let process = Self::looking_every(LOOK_EVERY);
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
        let decoder = self.decoders.create(SIZE, b"avcC", wake);
        let decoder = decoder.expect("one to try");
        let id = decoder.0.id.0;
        let created = Heard::Create(SIZE, b"avcC".to_vec());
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
    Lost,
}

impl Player {
    fn send(&mut self) -> Result<Sent, Lost> {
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
            Err(Lost) => (Answered::Lost, None),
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
    assert_eq!(player.decoder.send(&too_long, None), Err(Lost));
    assert_eq!(player.send(), Err(Lost));
    player.assert_answers(Answered::Lost);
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
    assert_eq!(player.send(), Err(Lost));
    let shown = player.takes(0);
    player.assert_answers(Answered::Lost);
    process.has_picture(id, 0, 1);
    player.assert_answers(Answered::Lost);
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
    assert_eq!(second.send(), Err(Lost));
    process.heard();
    let mut third = process.player();
    process.decoders.gone(CHANNEL);
    for player in [&mut first, &mut second] {
        assert!(player.was_woken());
        player.assert_answers(Answered::Lost);
    }
    assert!(!third.was_woken());
    assert_eq!(third.send(), Ok(Sent::Taken));
    process.heard();
    drop((shown, first, second));
    assert_eq!(process.heard(), [], "of no use to the next");

    // None has come yet, or none ever will.
    *process.gpu.channel.lock().unwrap() = None;
    assert!(
        process
            .decoders
            .create(SIZE, &[], Arc::new(|| ()))
            .is_none()
    );
}

/// There is no decoder to try for a video that is too small, or whose file has
/// more to say than any has.
#[test]
fn some_videos_are_not_for_the_gpu() {
    let process = Process::new();
    let tried = |size, extra_data: &[u8]| {
        let decoder = process.decoders.create(size, extra_data, Arc::new(|| ()));
        decoder.is_some()
    };
    let most = vec![0; protocol::video_decoder::MAX_EXTRA_DATA_BYTES];
    let more = vec![0; most.len() + 1];
    assert!(!tried(Size::new(640, 359), &[]));
    assert!(!tried(SIZE, &more));
    assert_eq!(process.heard(), []);
    assert!(tried(SIZE, &most));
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
    player.assert_answers(Answered::Lost);
    assert!(!other.was_woken());
    other.assert_answers(Answered::Working);
    look(&process, MOST_SILENT_LOOKS);
    other.assert_answers(Answered::Lost);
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
    player.assert_answers(Answered::Lost);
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
        player.assert_answers(Answered::Lost);
        wait_until(&mut || watch(&process) == Watch::None);
        drop(player);
        process.heard();
    }
}
