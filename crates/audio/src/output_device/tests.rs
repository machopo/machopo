use std::collections::BTreeMap;
use std::sync::mpsc;

use protocol::BoundedBigBuffer;
use protocol::audio::{AudioFormat, AudioStreamId, MAX_OPEN_STREAMS, StopReason};

use super::*;
use crate::device::AHEAD;
use crate::output_stream::after;
use crate::{BadAudioRequest, FakeAudioManager, MAX_PLAYING_OF_CLIENT};

const RATE: u32 = 48_000;
/// Of output, and of a stream at the same rate.
const PIECE: u64 = 1_920;
const FADE: usize = 240;
const CLIENT: ClientId = ClientId(1);

/// The most a renderer plays, as the browser has it.
fn budget() -> Arc<Budget> {
    Arc::new(Budget::new(MAX_PLAYING_OF_CLIENT))
}

fn client(id: u64) -> Client {
    Client {
        id: ClientId(id),
        playing: budget(),
    }
}

/// A stream as its renderer has it.
struct Source {
    format: AudioFormat,
    /// The asks it hasn't answered, and when the last one came.
    asks: Vec<(u32, u32)>,
    asked: Option<TimeTicks>,
    /// It answers them as they come.
    answers: bool,
    /// The next frame it sends, and how many there are.
    next: u64,
    frames: u64,
    /// The sample of each channel of a frame.
    sample: fn(u64) -> f32,
}

/// The system's default device, as a test has it.
struct System {
    /// None if there is none.
    sample_rate: Option<u32>,
    /// What was open by now is gone.
    lost: bool,
    /// What is kept ahead of it besides what always is.
    more: Duration,
    /// How many were opened, and how many still are.
    opened: usize,
    open: usize,
    /// All that was played.
    sound: Vec<StereoFrame>,
}

#[derive(Clone)]
struct TestSystem(Arc<Mutex<System>>);

impl TestSystem {
    fn lock(&self) -> MutexGuard<'_, System> {
        self.0.lock().unwrap()
    }

    /// How many were opened, and how many still are.
    fn devices(&self) -> [usize; 2] {
        let system = self.lock();
        [system.opened, system.open]
    }
}

struct TestDevice {
    device: FakeAudioDevice<fn(&[StereoFrame])>,
    system: TestSystem,
}

impl AudioManager for TestSystem {
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>> {
        let mut system = self.lock();
        system.opened += 1;
        let sample_rate = system.sample_rate?;
        // Never two at once.
        assert_eq!(system.open, 0);
        system.open += 1;
        system.lost = false;
        Some(Box::new(TestDevice {
            device: FakeAudioDevice::new(sample_rate, now, |_| {}),
            system: self.clone(),
        }))
    }
}

impl AudioDevice for TestDevice {
    fn sample_rate(&self) -> u32 {
        self.device.sample_rate()
    }

    fn is_lost(&self, _now: TimeTicks) -> bool {
        self.system.lock().lost
    }

    fn room(&mut self, now: TimeTicks) -> usize {
        // It says so if it ran out.
        self.device.room(now);
        let ahead = self.next_heard().saturating_since(now);
        let more = AHEAD + self.system.lock().more - ahead;
        frames_in(more, self.sample_rate())
    }

    fn next_heard(&self) -> TimeTicks {
        self.device.next_heard()
    }

    fn write(&mut self, frames: &[StereoFrame]) {
        self.device.write(frames);
        self.system.lock().sound.extend(frames);
    }
}

impl Drop for TestDevice {
    fn drop(&mut self) {
        self.system.lock().open -= 1;
    }
}

/// A device nobody hears, played by a clock that goes when it is told to,
/// and renderers that answer at once.
struct World {
    client: Client,
    shared: Shared,
    output: Output,
    system: TestSystem,
    start: TimeTicks,
    now: TimeTicks,
    /// When the output wants to go on.
    next: Option<TimeTicks>,
    /// All that was heard, since `start`: the device plays without a break
    /// from the first sound on in a test that never leaves it silent.
    sound: Vec<StereoFrame>,
    sources: BTreeMap<(ClientId, AudioStreamId), Source>,
    /// What the renderers were told, but for what they were asked for.
    told: Vec<(ClientId, AudioClientEvent)>,
}

/// Which frame it is, as a sample: exact, and never far from the one before.
fn numbered(frame: u64) -> f32 {
    (frame + 1) as f32 / (1 << 20) as f32
}

fn steady(_: u64) -> f32 {
    0.5
}

fn id(stream: u32) -> AudioStreamId {
    AudioStreamId(stream)
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

impl World {
    fn new() -> Self {
        let system = TestSystem(Arc::new(Mutex::new(System {
            sample_rate: Some(RATE),
            lost: false,
            more: Duration::ZERO,
            opened: 0,
            open: 0,
            sound: Vec::new(),
        })));
        // Not now: what is told by this clock can't be told by another.
        let start = after(TimeTicks::now(), Duration::from_secs(1_000));
        Self {
            client: client(CLIENT.0),
            shared: Shared::new(),
            output: Output::new(Box::new(system.clone()), start),
            system,
            start,
            now: start,
            next: None,
            sound: Vec::new(),
            sources: BTreeMap::new(),
            told: Vec::new(),
        }
    }

    fn try_request(&self, request: AudioHostRequest) -> Result<(), BadAudioRequest> {
        self.shared.lock().mixer.request(&self.client, request)
    }

    fn is_playing(&self) -> bool {
        self.shared.lock().mixer.is_playing()
    }

    fn request(&mut self, request: AudioHostRequest) {
        self.try_request(request).unwrap();
        // The thread is woken by some; by the others it does no harm.
        self.next = Some(self.now);
    }

    /// Opens a stream of `frames` frames, all of its channels alike.
    fn open(&mut self, stream: u32, format: (u32, u8), frames: u64, sample: fn(u64) -> f32) {
        let format = AudioFormat {
            sample_rate: format.0,
            channels: format.1,
        };
        self.request(AudioHostRequest::Open {
            stream: id(stream),
            format,
        });
        self.sources.insert(
            (CLIENT, id(stream)),
            Source {
                format,
                asks: Vec::new(),
                asked: None,
                answers: true,
                next: 0,
                frames,
                sample,
            },
        );
    }

    fn source(&mut self, stream: u32) -> &mut Source {
        self.sources.get_mut(&(CLIENT, id(stream))).unwrap()
    }

    fn play(&mut self, stream: u32) {
        self.request(AudioHostRequest::Play { stream: id(stream) });
    }

    fn pause(&mut self, stream: u32) {
        self.request(AudioHostRequest::Pause { stream: id(stream) });
    }

    /// Goes on from `frame`.
    fn seek(&mut self, stream: u32, frame: u64) {
        self.request(AudioHostRequest::Flush { stream: id(stream) });
        self.source(stream).next = frame;
    }

    /// Answers what a stream was asked for and hasn't answered.
    fn answer(&mut self, stream: u32) {
        self.answer_of((CLIENT, id(stream)));
    }

    fn answer_of(&mut self, key: (ClientId, AudioStreamId)) {
        while let Some(source) = self.sources.get_mut(&key)
            && !source.asks.is_empty()
            && source.next < source.frames
        {
            let (piece, frames) = source.asks.remove(0);
            let end = (source.next + u64::from(frames)).min(source.frames);
            let mut samples = Vec::new();
            for frame in source.next..end {
                let sample = (source.sample)(frame).to_le_bytes();
                for _ in 0..source.format.channels {
                    samples.extend_from_slice(&sample);
                }
            }
            source.next = end;
            let data = AudioHostRequest::Data {
                stream: key.1,
                piece,
                samples: BoundedBigBuffer::try_new(samples).unwrap(),
                last: end == source.frames,
            };
            self.try_request(data).unwrap();
        }
    }

    fn step(&mut self) {
        let mut events = Vec::new();
        let now = self.now;
        let mut send = |client, event| events.push((client, event));
        let wait = self.output.step(&self.shared, || now, &mut send);
        self.next = wait.map(|wait| after(self.now, wait));
        self.sound.append(&mut self.system.lock().sound);
        for (client, event) in events {
            let AudioClientEvent::Ask {
                stream,
                piece,
                frames,
            } = event
            else {
                self.told.push((client, event));
                continue;
            };
            let source = self.sources.get_mut(&(client, stream)).unwrap();
            source.asks.push((piece, frames));
            source.asked = Some(self.now);
            if source.answers {
                self.answer_of((client, stream));
            }
        }
    }

    /// Lets time go.
    fn run(&mut self, time: Duration) {
        let end = after(self.now, time);
        while let Some(next) = self.next.filter(|&next| next <= end) {
            self.now = self.now.max(next);
            self.step();
        }
        self.now = end;
    }

    /// Where in `sound` what comes out at `at` is.
    fn index(&self, at: TimeTicks) -> usize {
        let nanos = at.saturating_since(self.start).as_nanos();
        ((nanos * u128::from(RATE) + 500_000_000) / 1_000_000_000) as usize
    }

    /// What was told since the last time.
    fn told(&mut self) -> Vec<AudioClientEvent> {
        self.told.drain(..).map(|(_, event)| event).collect()
    }

    /// The only thing told since the last time: a stream's sound comes out.
    /// The frame, and where in `sound` it is.
    #[track_caller]
    fn playing(&mut self) -> (u64, usize) {
        let told = self.told();
        let [AudioClientEvent::Playing { frame, at, .. }] = told[..] else {
            panic!("{told:?}");
        };
        (frame, self.index(at))
    }

    /// The only thing told since the last time: a stream's sound stops.
    #[track_caller]
    fn stopped(&mut self, because: StopReason) -> (u64, usize) {
        let told = self.told();
        let [
            AudioClientEvent::Stopped {
                frame, at, reason, ..
            },
        ] = told[..]
        else {
            panic!("{told:?}");
        };
        assert_eq!(reason, because);
        (frame, self.index(at))
    }

    /// No two samples one after the other from `first` on are far apart: a
    /// click.
    #[track_caller]
    fn no_click(&self, first: usize) {
        let most = 1.0 / FADE as f32 + 1e-3;
        for (n, pair) in self.sound[first..].windows(2).enumerate() {
            let jump = (pair[1][0] - pair[0][0]).abs();
            assert!(jump <= most, "at {n}: {pair:?}");
        }
    }
}

#[test]
fn a_stream_is_heard_as_it_was_sent_and_when_it_was_told() {
    let mut world = World::new();
    world.open(1, (RATE, 2), 10 * PIECE, numbered);
    world.run(ms(50));
    assert!(world.source(1).asks.is_empty() && world.source(1).next == 0);
    world.start = world.now;
    world.play(1);
    world.run(ms(1_000));

    let told = world.told();
    let [
        AudioClientEvent::Playing {
            stream,
            flushes: 0,
            frame: 0,
            at,
        },
        AudioClientEvent::Stopped {
            flushes: 0,
            frame: 19_200,
            at: end,
            reason: StopReason::Ended,
            ..
        },
    ] = told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(stream, id(1));
    // All of it, from the first frame to the last, and silence around it.
    let (first, last) = (world.index(at), world.index(end));
    assert_eq!(last - first, 19_200);
    for (n, frame) in world.sound.iter().enumerate() {
        let expected = if (first..last).contains(&n) {
            numbered((n - first) as u64)
        } else {
            0.0
        };
        assert_eq!(*frame, [expected; 2], "at {n}");
    }
}

/// The renderer keeps what isn't about to be played: the browser has a piece
/// that plays and the one after it, no more.
#[test]
fn a_piece_is_asked_for_as_the_one_before_begins() {
    let mut world = World::new();
    world.open(1, (RATE, 1), u64::MAX, steady);
    world.play(1);
    world.step();
    assert_eq!(world.source(1).next, 2 * PIECE);
    let mut most = 0;
    for _ in 0..500 {
        world.run(ms(1));
        let mixed = world.sound.iter().filter(|frame| frame[0] != 0.0).count() as u64;
        let has = world.source(1).next - mixed;
        // There is time for the answer: a piece's, less a block's.
        assert!((PIECE - 480..=2 * PIECE).contains(&has), "{has}");
        most = most.max(has);
    }
    assert_eq!(most, 2 * PIECE);

    // Of the piece asked for last: it is heard after all that the device has
    // when it takes no more, and the piece before it.
    let (_, first) = world.playing();
    let begins = first as u64 + world.source(1).next - PIECE;
    let asked = world.source(1).asked.unwrap();
    let asked = world.index(asked) as u64;
    assert_eq!(begins - asked, PIECE + PIECE);
}

#[test]
fn the_pieces_asked_for_are_numbered_and_as_long_as_the_format_says() {
    let mut world = World::new();
    world.open(1, (44_100, 2), u64::MAX, steady);
    world.source(1).answers = false;
    world.play(1);
    world.run(ms(100));
    assert_eq!(world.source(1).asks, [(0, 1_764), (1, 1_764)]);
    assert!(world.told().is_empty());
    world.answer(1);
    world.run(ms(100));
    assert_eq!(world.source(1).asks[..], [(2, 1_764), (3, 1_764)]);
}

#[test]
fn a_pause_fades_at_once_and_goes_on_where_it_stopped() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.source(1).sample = |frame| 0.25 + numbered(frame);
    world.play(1);
    world.run(ms(100));
    let (_, first) = world.playing();
    let mixed = world.sound.len();
    world.pause(1);
    world.run(ms(100));
    let (frame, at) = world.stopped(StopReason::Paused);
    // What the device has already, and the fade.
    assert_eq!(at, mixed + FADE);
    assert_eq!(frame, (at - first) as u64);
    assert!(world.sound[at - 2][0] > 0.0);
    assert!(world.sound[at..].iter().all(|frame| *frame == [0.0; 2]));

    world.play(1);
    world.run(ms(100));
    let (again, from) = world.playing();
    assert_eq!(again, frame);
    for n in FADE..2 * FADE {
        assert_eq!(world.sound[from + n][0], 0.25 + numbered(frame + n as u64));
    }
    world.no_click(first);
}

#[test]
fn a_paused_stream_is_asked_for_nothing_and_told_nothing() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.source(1).answers = false;
    world.play(1);
    world.step();
    // Before any of it was heard.
    world.pause(1);
    world.answer(1);
    world.run(ms(500));
    assert!(world.told().is_empty() && world.source(1).asks.is_empty());
    assert!(world.sound.iter().all(|frame| *frame == [0.0; 2]));
}

#[test]
fn sound_that_runs_out_fades_and_goes_on_when_more_comes() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.step();
    world.source(1).answers = false;
    world.run(ms(200));
    let told = world.told();
    let [
        AudioClientEvent::Playing { frame: 0, at, .. },
        AudioClientEvent::Stopped {
            frame,
            at: end,
            reason: StopReason::Starved,
            ..
        },
    ] = told[..]
    else {
        panic!("{told:?}");
    };
    let (first, end) = (world.index(at), world.index(end));
    // All that came is heard, the last of it fading.
    assert_eq!(frame, 2 * PIECE);
    assert_eq!((end - first) as u64, frame);
    assert_eq!(world.sound[end - FADE - 1], [0.5; 2]);
    assert!(world.sound[end - 2][0] > 0.0);
    assert!(world.sound[end - 1][0] < 1e-6);

    world.source(1).answers = true;
    world.answer(1);
    world.run(ms(200));
    let (again, from) = world.playing();
    assert_eq!(again, frame);
    assert_eq!(world.sound[from + FADE], [0.5; 2]);
    world.no_click(first);
}

/// Sound that comes as the last of what there was fades turns it up again,
/// with no gap.
#[test]
fn sound_that_comes_just_in_time_goes_on() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.step();
    world.source(1).answers = false;
    world.run(ms(20));
    let (_, first) = world.playing();
    // All that came is mixed.
    while world.sound.len() < first + 2 * PIECE as usize {
        world.run(ms(1));
    }
    assert!(world.sound.last().unwrap()[0] < 1e-6);
    world.source(1).answers = true;
    world.answer(1);
    world.run(ms(200));
    assert!(world.told().is_empty());
    assert_eq!(world.sound.last(), Some(&[0.5; 2]));
    world.no_click(first);
}

#[test]
fn a_seek_drops_what_was_not_heard_and_fades_over() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, |frame| 0.25 + numbered(frame));
    world.play(1);
    world.run(ms(100));
    let (_, first) = world.playing();
    let mixed = world.sound.len();
    world.seek(1, 500_000);
    world.run(ms(100));
    let told = world.told();
    let [
        AudioClientEvent::Playing {
            flushes: 1,
            frame: 0,
            at,
            ..
        },
    ] = told[..]
    else {
        panic!("{told:?}");
    };
    let from = world.index(at);
    // It was asked for, and answered, at once.
    assert!(from <= mixed + 480, "{from} after {mixed}");
    for n in FADE..2 * FADE {
        assert_eq!(
            world.sound[from + n][0],
            0.25 + numbered(500_000 + n as u64)
        );
    }
    world.no_click(first);
}

/// A seek while the renderer still owes a piece: that is of where it went.
#[test]
fn what_was_asked_for_before_a_seek_is_answered_after_it() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, numbered);
    world.source(1).answers = false;
    world.play(1);
    world.step();
    world.seek(1, 500_000);
    world.run(ms(50));
    assert_eq!(world.source(1).asks.len(), 2);
    world.answer(1);
    world.run(ms(50));
    let (frame, from) = world.playing();
    assert_eq!(frame, 0);
    assert_eq!(world.sound[from + FADE][0], numbered(500_000 + FADE as u64));
}

#[test]
fn a_stream_that_is_over_plays_on_after_a_seek() {
    let mut world = World::new();
    // The last piece is a short one.
    world.open(1, (RATE, 2), 2 * PIECE + 77, steady);
    world.play(1);
    world.run(ms(500));
    let told = world.told();
    assert!(
        matches!(
            told[..],
            [
                AudioClientEvent::Playing { .. },
                AudioClientEvent::Stopped {
                    frame: 3_917,
                    reason: StopReason::Ended,
                    ..
                }
            ]
        ),
        "{told:?}"
    );
    // It gave its place back, and is asked for no more.
    assert!(!world.is_playing() && world.source(1).asks.is_empty());
    // Once over, there is nothing for it to play.
    world.pause(1);
    world.play(1);
    world.run(ms(100));
    assert!(world.told().is_empty());

    world.seek(1, 0);
    world.run(ms(50));
    assert_eq!(world.playing().0, 0);
}

/// From the very end, there is nothing to hear, but it is over all the same.
#[test]
fn a_stream_with_nothing_in_it_is_over_at_once() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.source(1).answers = false;
    world.play(1);
    world.step();
    world.request(AudioHostRequest::Data {
        stream: id(1),
        piece: 0,
        samples: BoundedBigBuffer::new(),
        last: true,
    });
    world.run(ms(50));
    assert_eq!(world.stopped(StopReason::Ended).0, 0);
}

#[test]
fn a_volume_is_gone_to_not_jumped_to() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    let volume = |volume| AudioHostRequest::SetVolume {
        stream: id(1),
        volume,
    };
    // Before it is heard, nobody hears it change.
    world.request(volume(0.5));
    world.play(1);
    world.run(ms(100));
    let (_, first) = world.playing();
    assert_eq!(world.sound[first], [0.25; 2]);
    let mixed = world.sound.len();
    world.request(volume(0.0));
    world.run(ms(100));
    assert_eq!(world.sound[mixed - 1], [0.25; 2]);
    assert_eq!(world.sound[mixed + FADE], [0.0; 2]);
    world.no_click(first);
    // It goes on: only nobody hears it.
    assert!(world.told().is_empty());
}

#[test]
fn streams_add_up_and_are_no_louder_than_there_is() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.open(2, (RATE, 1), u64::MAX, |_| 0.25);
    world.play(1);
    world.play(2);
    world.run(ms(100));
    assert_eq!(world.sound.last(), Some(&[0.75; 2]));
    world.open(3, (RATE, 2), u64::MAX, steady);
    world.play(3);
    world.run(ms(100));
    assert_eq!(world.sound.last(), Some(&[1.0; 2]));
}

/// A stream at another rate is as long as it was, and where it is is still
/// what the renderer was told a good while later.
#[test]
fn a_stream_at_another_rate_keeps_its_time() {
    let mut world = World::new();
    world.open(1, (44_100, 2), 20 * 44_100, steady);
    world.play(1);
    world.run(Duration::from_secs(21));
    let told = world.told();
    let [
        AudioClientEvent::Playing { at, .. },
        AudioClientEvent::Stopped { frame, at: end, .. },
    ] = told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(frame, 20 * 44_100);
    assert_eq!(world.index(end) - world.index(at), 20 * RATE as usize);
}

/// The thread was held up for longer than the device had sound for: what
/// comes after is heard later than was told.
#[test]
fn a_gap_is_told() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.run(ms(100));
    let (_, first) = world.playing();
    let mixed = (world.sound.len() - first) as u64;
    let late = after(world.now, ms(200));
    world.now = late;
    world.step();
    let told = world.told();
    let [AudioClientEvent::Playing { frame, at, .. }] = told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(at, late);
    // Where it had got to: what it says is of the first frame after the gap.
    assert_eq!(frame, mixed);
    // Told once.
    world.run(ms(100));
    assert!(world.told().is_empty());
}

#[test]
fn a_stream_too_many_waits_for_one_to_stop() {
    let mut world = World::new();
    for stream in 1..=67 {
        world.open(stream, (RATE, 1), u64::MAX, |_| 0.001);
        world.play(stream);
    }
    world.run(ms(100));
    let no_room = |stream| AudioClientEvent::NoRoom { stream: id(stream) };
    let mut told = world.told();
    told.retain(|event| !matches!(event, AudioClientEvent::Playing { .. }));
    assert_eq!(told, [no_room(65), no_room(66), no_room(67)]);
    assert_eq!(world.source(65).next, 0);

    // The one that waited longest is first, not the one with the lowest
    // number; one that gave up waiting isn't in the way.
    world.pause(65);
    world.play(65);
    world.pause(66);
    world.pause(3);
    world.run(ms(100));
    let told = world.told();
    let room = AudioClientEvent::Room { stream: id(67) };
    assert!(
        told.contains(&no_room(65)) && told.contains(&room),
        "{told:?}"
    );
    assert_eq!(world.source(65).next, 0);
    // Its sound comes from then on.
    let is_67 = |event: &&AudioClientEvent| matches!(event, AudioClientEvent::Playing { stream, .. } if *stream == id(67));
    assert_eq!(told.iter().filter(is_67).count(), 1);

    // One that is closed makes room too.
    world.request(AudioHostRequest::Close { stream: id(5) });
    world.run(ms(50));
    let room = AudioClientEvent::Room { stream: id(65) };
    assert!(world.told().contains(&room));
}

#[test]
fn a_renderer_cant_take_the_room_of_all() {
    let mut mixer = AudioMixer::new(RATE);
    let format = AudioFormat {
        sample_rate: RATE,
        channels: 2,
    };
    let clients: Vec<_> = (1..=5).map(client).collect();
    for client in &clients {
        for stream in 0..64 {
            let stream = id(stream);
            mixer
                .request(client, AudioHostRequest::Open { stream, format })
                .unwrap();
            mixer
                .request(client, AudioHostRequest::Play { stream })
                .unwrap();
        }
    }
    let mut events = Vec::new();
    mixer.ask(&mut events);
    let playing = || clients.iter().map(|it| it.playing.used());
    assert!(playing().eq([64, 64, 64, 64, 0]));
    let no_room: Vec<_> = events
        .iter()
        .filter(|(_, event)| matches!(event, AudioClientEvent::NoRoom { .. }))
        .map(|(client, _)| client.0)
        .collect();
    assert_eq!(no_room, [5; 64]);
    // A renderer that is gone makes room.
    events.clear();
    mixer.forget_client(ClientId(2));
    mixer.ask(&mut events);
    let room = |event: &&(ClientId, AudioClientEvent)| {
        matches!(event, (ClientId(5), AudioClientEvent::Room { .. }))
    };
    assert_eq!(events.iter().filter(room).count(), 64);
    assert!(playing().eq([64, 0, 64, 64, 64]));
}

#[test]
fn a_renderer_that_is_gone_fades_with_all_it_had() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.open(2, (RATE, 2), u64::MAX, |_| 0.25);
    world.play(1);
    world.play(2);
    world.run(ms(100));
    world.told();
    let mixed = world.sound.len();
    world.shared.lock().mixer.forget_client(CLIENT);
    world.run(ms(100));
    assert!(world.told().is_empty() && !world.is_playing());
    assert!(world.sound[mixed][0] > 0.7 && world.sound[mixed + FADE] == [0.0; 2]);
    let play = AudioHostRequest::Play { stream: id(1) };
    assert_eq!(world.try_request(play), Err(BadAudioRequest::NoStream));
}

#[test]
fn a_stream_that_is_closed_fades() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.run(ms(100));
    let (_, first) = world.playing();
    world.request(AudioHostRequest::Close { stream: id(1) });
    world.run(ms(100));
    assert!(world.told().is_empty());
    assert_eq!(world.sound.last(), Some(&[0.0; 2]));
    world.no_click(first);
}

#[test]
fn the_device_stops_a_while_after_the_last_sound() {
    let mut world = World::new();
    world.open(1, (RATE, 2), 2 * PIECE, steady);
    world.play(1);
    world.run(ms(4_900));
    assert!(world.next.is_some());
    world.run(ms(1_000));
    assert!(world.next.is_none() && world.system.lock().open == 0);
    let sound = world.sound.len();
    world.run(Duration::from_secs(60));
    assert_eq!(world.sound.len(), sound);
    world.told();

    // The next sound starts it again, from then.
    world.seek(1, 0);
    let now = world.now;
    world.run(ms(100));
    let told = world.told();
    let [AudioClientEvent::Playing { at, .. }, ..] = told[..] else {
        panic!("{told:?}");
    };
    assert!(at >= now && at <= after(now, ms(50)));
}

/// What sounds a device that is gone took with it aren't heard again; the
/// rest is, on the next.
#[test]
fn sound_goes_on_on_another_device() {
    let mut world = World::new();
    world.open(1, (44_100, 2), u64::MAX, steady);
    world.play(1);
    world.run(ms(2_000));
    let (_, first) = world.playing();
    let mixed = world.sound.len();
    world.system.lock().lost = true;
    world.system.lock().sample_rate = Some(96_000);
    world.run(ms(1_000));
    assert_eq!(world.system.devices(), [2, 1]);
    // It comes up from silence, as loud as it was; twice as many frames.
    assert!(world.sound[mixed][0] < 0.01);
    assert!((world.sound[mixed + FADE][0] - 0.25).abs() < 0.01);
    let after = &world.sound[mixed + 2 * FADE..];
    assert!((90_000..110_000).contains(&after.len()), "{}", after.len());
    assert!(after.iter().all(|frame| (frame[0] - 0.5).abs() < 1e-3));
    // The device before had 40 ms more than was heard: the renderer is told
    // of the frame that comes after them sooner.
    let told = world.told();
    let [AudioClientEvent::Playing { frame, .. }] = told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(frame, (mixed - first) as u64 * 441 / 480);

    // At the same rate too.
    let mixed = world.sound.len();
    world.system.lock().lost = true;
    world.run(ms(1_000));
    assert!(world.sound[mixed][0] < 0.01);
    assert!((world.sound[mixed + 2 * FADE][0] - 0.5).abs() < 1e-3);
}

/// A stream that has all it is going to get, and one that is new.
#[test]
fn streams_end_and_begin_on_another_device() {
    let mut world = World::new();
    // It ends within a block.
    const FRAMES: u64 = 88_400;
    world.open(1, (44_100, 2), FRAMES, steady);
    world.play(1);
    // Its last piece came, and is not played yet.
    world.run(ms(1_970));
    assert_eq!(world.source(1).next, FRAMES);
    world.system.lock().lost = true;
    world.system.lock().sample_rate = Some(96_000);
    world.run(ms(500));
    assert_eq!(world.system.devices(), [2, 1]);
    let told = world.told();
    let [
        AudioClientEvent::Playing { .. },
        AudioClientEvent::Playing { frame, at, .. },
        AudioClientEvent::Stopped {
            frame: end,
            at: ended,
            reason: StopReason::Ended,
            ..
        },
    ] = told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(end, FRAMES);
    let lasted = ended.saturating_since(at);
    let left = duration_of(end - frame, 44_100);
    let two_frames = duration_of(2, RATE);
    assert!(lasted.abs_diff(left) < two_frames, "{lasted:?}, {left:?}");

    world.open(2, (44_100, 2), u64::MAX, steady);
    world.play(2);
    world.run(ms(1_000));
    // Two pieces ahead, and what the device has.
    let next = world.source(2).next;
    assert!((44_100..50_000).contains(&next), "{next}");
}

/// Nor does what was fading out on the one that is gone go on.
#[test]
fn a_fade_does_not_go_on_on_another_device() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.open(2, (RATE, 2), u64::MAX, |_| 0.0);
    world.play(2);
    world.run(ms(1_000));
    let mixed = world.sound.len();
    world.pause(1);
    world.system.lock().lost = true;
    world.run(ms(100));
    assert!(world.sound.len() > mixed);
    assert!(world.sound[mixed..].iter().all(|frame| *frame == [0.0; 2]));
}

/// A new device takes all that is kept ahead of it at once, wherever in a
/// piece that is (and the time that passed since it first called, too): the
/// renderer has the time to answer before a stream runs out.
#[test]
fn a_new_device_does_not_take_more_than_there_is() {
    for phase in 0..40 {
        let mut world = World::new();
        world.system.lock().more = ms(10);
        world.open(1, (RATE, 2), u64::MAX, steady);
        world.play(1);
        world.run(ms(1_000 + phase));
        world.told();
        let mixed = world.sound.len();
        world.system.lock().lost = true;
        world.run(ms(500));
        let told = world.told();
        assert!(
            matches!(told[..], [AudioClientEvent::Playing { .. }]),
            "at {phase} ms: {told:?}"
        );
        assert!(
            world.sound[mixed + 2 * FADE..]
                .iter()
                .all(|frame| *frame == [0.5; 2])
        );
    }
}

/// Where there is none, time goes on for what plays; and once there is one,
/// it is heard.
#[test]
fn without_a_device_time_goes_on() {
    let mut world = World::new();
    world.system.lock().sample_rate = None;
    world.open(1, (RATE, 2), 5 * u64::from(RATE), steady);
    world.play(1);
    world.run(ms(3_500));
    assert!(matches!(
        world.told()[..],
        [AudioClientEvent::Playing { frame: 0, .. }]
    ));
    // Tried again each second, not at each step.
    assert_eq!(world.system.lock().opened, 4);
    let next = world.source(1).next;
    assert!((168_000..175_000).contains(&next), "{next}");

    world.system.lock().sample_rate = Some(RATE);
    world.run(ms(5_000));
    assert_eq!(world.system.lock().opened, 5);
    assert_eq!(world.sound[2 * FADE], [0.5; 2]);
    let told = world.told();
    let Some(AudioClientEvent::Stopped { frame, reason, .. }) = told.last() else {
        panic!("{told:?}");
    };
    assert_eq!((*frame, *reason), (5 * 48_000, StopReason::Ended));
}

/// One that is lost as soon as it is opened isn't opened over and over.
#[test]
fn a_device_that_does_not_stay_is_not_opened_all_the_time() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    for _ in 0..400 {
        world.run(ms(10));
        world.system.lock().lost = true;
    }
    let opened = world.system.lock().opened;
    assert!((3..=5).contains(&opened), "{opened}");
}

/// Nor is one that is lost when nothing plays, until something does.
#[test]
fn a_device_that_is_lost_while_nothing_plays_is_not_opened_again() {
    let mut world = World::new();
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.play(1);
    world.run(ms(2_000));
    world.pause(1);
    world.run(ms(100));
    world.system.lock().lost = true;
    world.run(ms(100));
    assert_eq!(world.system.devices(), [1, 0]);
    assert!(world.next.is_none());
    world.play(1);
    world.run(ms(100));
    assert_eq!(world.system.devices(), [2, 1]);
}

#[test]
fn a_request_no_renderer_makes_is_refused() {
    use BadAudioRequest::*;
    let mut world = World::new();
    let format = |sample_rate, channels| AudioFormat {
        sample_rate,
        channels,
    };
    let open = |stream, format| AudioHostRequest::Open {
        stream: id(stream),
        format,
    };
    let data = |piece, frames: u64, last| AudioHostRequest::Data {
        stream: id(1),
        piece,
        samples: BoundedBigBuffer::try_new(vec![0; frames as usize * 8]).unwrap(),
        last,
    };
    world.open(1, (RATE, 2), u64::MAX, steady);
    world.source(1).answers = false;
    let ask = World::try_request;
    assert_eq!(ask(&world, open(1, format(RATE, 2))), Err(StreamOpen));
    assert_eq!(ask(&world, open(2, format(0, 2))), Err(OutOfRange));
    assert_eq!(ask(&world, open(2, format(RATE, 9))), Err(OutOfRange));
    let volume = AudioHostRequest::SetVolume {
        stream: id(1),
        volume: 2.0,
    };
    assert_eq!(ask(&world, volume), Err(OutOfRange));
    for request in [
        AudioHostRequest::Play { stream: id(2) },
        AudioHostRequest::Pause { stream: id(2) },
        AudioHostRequest::Flush { stream: id(2) },
        AudioHostRequest::Close { stream: id(2) },
        AudioHostRequest::SetVolume {
            stream: id(2),
            volume: 1.0,
        },
    ] {
        assert_eq!(ask(&world, request), Err(NoStream));
    }
    // The stream is another renderer's.
    let play = AudioHostRequest::Play { stream: id(1) };
    let mut state = world.shared.lock();
    assert_eq!(state.mixer.request(&client(2), play), Err(NoStream));
    drop(state);

    assert_eq!(ask(&world, data(0, PIECE, false)), Err(DataNotAskedFor));
    world.play(1);
    world.step();
    assert_eq!(ask(&world, data(1, PIECE, false)), Err(DataNotAskedFor));
    assert_eq!(ask(&world, data(0, PIECE - 1, false)), Err(DataLength));
    assert_eq!(ask(&world, data(0, PIECE + 1, true)), Err(DataLength));
    let not_whole = AudioHostRequest::Data {
        stream: id(1),
        piece: 0,
        samples: BoundedBigBuffer::try_new(vec![0; 12]).unwrap(),
        last: true,
    };
    assert_eq!(ask(&world, not_whole), Err(DataLength));
    assert_eq!(ask(&world, data(0, PIECE, false)), Ok(()));
    assert_eq!(ask(&world, data(1, 5, true)), Ok(()));
    // Two were asked for, and that was all of it.
    assert_eq!(ask(&world, data(2, 5, true)), Err(DataNotAskedFor));
}

/// The one after the last, though it was asked for.
#[test]
fn nothing_comes_after_the_last_piece() {
    let mut world = World::new();
    world.open(1, (RATE, 2), 100, steady);
    world.play(1);
    world.step();
    let (piece, _) = world.source(1).asks[0];
    let data = |frames: usize| AudioHostRequest::Data {
        stream: id(1),
        piece,
        samples: BoundedBigBuffer::try_new(vec![0; frames * 8]).unwrap(),
        last: true,
    };
    assert_eq!(
        world.try_request(data(1)),
        Err(BadAudioRequest::DataNotAskedFor)
    );
    // But after a flush.
    world.seek(1, 0);
    assert_eq!(world.try_request(data(1)), Ok(()));
}

#[test]
fn a_renderer_has_so_many_streams_open() {
    let mut mixer = AudioMixer::new(RATE);
    let open = |stream| AudioHostRequest::Open {
        stream: id(stream),
        format: AudioFormat {
            sample_rate: 96_000,
            channels: 2,
        },
    };
    let one = client(1);
    for stream in 0..MAX_OPEN_STREAMS as u32 {
        mixer.request(&one, open(stream)).unwrap();
    }
    let one_more = open(MAX_OPEN_STREAMS as u32);
    assert_eq!(
        mixer.request(&one, one_more.clone()),
        Err(BadAudioRequest::TooManyStreams)
    );
    assert_eq!(mixer.request(&client(2), one_more.clone()), Ok(()));
    let close = AudioHostRequest::Close { stream: id(7) };
    mixer.request(&one, close).unwrap();
    assert_eq!(mixer.request(&one, one_more), Ok(()));
    // All at one rate, by one kernel.
    assert_eq!(mixer.kernels(), 1);
}

/// The thread sets this back as it comes to life, and lets go of the lock when
/// it has looked at the streams: what is asked for later it has to wake for.
fn wait_until_it_looked(output: &AudioOutputDevice) {
    output.shared.wake(output.shared.lock());
    while output.shared.lock().woken {
        std::thread::yield_now();
    }
}

/// Nothing plays, so that only its end can wake the thread.
#[test]
fn the_thread_ends_with_the_device_while_it_waits() {
    let (tell, told) = mpsc::sync_channel(1);
    let manager = FakeAudioManager::new(RATE, |_: &[StereoFrame]| {});
    let output = AudioOutputDevice::new(Box::new(manager), move |_, event| {
        let _ = tell.send(event);
    })
    .unwrap();
    wait_until_it_looked(&output);
    // For it to sleep. If it doesn't yet, it sees its end before it does.
    std::thread::sleep(ms(20));
    drop(output);
    // It drops what tells, and has told nothing.
    assert_eq!(told.recv(), Err(mpsc::RecvError));
}

/// The thread itself, by the real clock: it wakes for a stream that is to
/// play, asks, and plays; and it ends with the device.
#[test]
fn the_thread_plays_what_a_renderer_has_it_play() {
    // More than it is told: two pieces are asked for, and it plays, and stops.
    let (tell, told) = mpsc::sync_channel(64);
    let (hears, heard) = mpsc::sync_channel(1);
    let manager = FakeAudioManager::new(RATE, move |frames: &[StereoFrame]| {
        if frames.contains(&[0.5; 2]) {
            // It may have heard already.
            let _ = hears.try_send(());
        }
    });
    let output = AudioOutputDevice::new(Box::new(manager), move |client, event| {
        let _ = tell.send((client, event));
    })
    .unwrap();
    wait_until_it_looked(&output);

    let playing = budget();
    let client = output.add_client(CLIENT, playing.clone());
    let request = |request| client.request(request).unwrap();
    request(AudioHostRequest::Open {
        stream: id(1),
        format: AudioFormat {
            sample_rate: RATE,
            channels: 1,
        },
    });
    request(AudioHostRequest::Play { stream: id(1) });
    let samples: Vec<u8> = (0..PIECE).flat_map(|_| 0.5f32.to_le_bytes()).collect();
    loop {
        match told.recv().unwrap() {
            (CLIENT, AudioClientEvent::Ask { stream, piece, .. }) => {
                request(AudioHostRequest::Data {
                    stream,
                    piece,
                    samples: BoundedBigBuffer::try_copy_from_slice(&samples).unwrap(),
                    last: false,
                });
            }
            (CLIENT, AudioClientEvent::Playing { frame: 0, .. }) => break,
            other => panic!("{other:?}"),
        }
    }
    heard.recv().unwrap();
    let no_stream = AudioHostRequest::Play { stream: id(2) };
    assert_eq!(client.request(no_stream), Err(BadAudioRequest::NoStream));
    assert_eq!(playing.used(), 1);
    // The renderer is gone, and what it had with it.
    drop(client);
    assert_eq!(playing.used(), 0);
    let client = output.add_client(CLIENT, playing);
    assert_eq!(
        client.request(AudioHostRequest::Play { stream: id(1) }),
        Err(BadAudioRequest::NoStream)
    );
    drop(output);
    // The thread is gone, with what it told by.
    while told.recv().is_ok() {}
}
