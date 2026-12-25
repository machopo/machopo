//! A player that is sent elsewhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use ipc::TimeTicks;
use media::{
    AudioEvent, DataSource, Error, Jumps, MediaThreads, PlayerEvent, Preload, ReadError, Ready,
    Rendered,
};
use protocol::audio::StopReason;

use crate::files::{File, counting, data, decode, jumps_if};
use crate::flac;
use crate::mp3_frames::{CD, Random};
use crate::mp4;
use crate::player::{
    HEADER, RATE, at_rest, counted, frame, has_been_heard, long_ago, player, player_of, playing,
    stopped,
};
use crate::speaker::{Call, Slow, Speaker, Told};

/// Frame `at`, in seconds.
pub(crate) fn moment(at: f64) -> f64 {
    at / f64::from(RATE)
}

/// Waits until it is `ready` where it was sent, after `seeks` seeks.
pub(crate) fn until_sought(told: &Told, seeks: u32, ready: Ready) {
    while told.next_of() != (seeks, PlayerEvent::Ready(ready)) {}
}

/// Asks for sound since `flushes` flushes, once there is so much, or no more.
pub(crate) fn ask_when_there(speaker: &Speaker, flushes: u32, frames: u32) -> (Rendered, Vec<i32>) {
    loop {
        speaker.calls();
        match speaker.ask(flushes, frames) {
            (Rendered::NotYet, _) => speaker.wait_for(Call::Ready),
            asked => return asked,
        }
    }
}

#[test]
fn paused_it_plays_from_there_as_it_plays_again() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 30_000)));
    told.until(Ready::Enough);
    assert_eq!(player.seek(moment(20_000.5)), 1);
    assert_eq!(frame(&player), 20_000.5);
    until_enough(&told, 1);
    assert_eq!(speaker.calls(), []);
    assert_eq!(frame(&player), 20_000.5);

    // And back.
    assert_eq!(player.seek(moment(100.0)), 2);
    until_sought(&told, 2, Ready::Enough);
    player.play();
    // In the middle, it fades in.
    assert_eq!(speaker.calls(), [Call::Flush, Call::Play]);
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(100, 420)));
    has_been_heard(&speaker, 1);
    assert_eq!(frame(&player), 420.0);
    assert!(told.has_none());
}

/// It is ready for less before.
fn until_enough(told: &Told, seeks: u32) {
    let mut last = Ready::Metadata;
    while last != Ready::Enough {
        let (of, event) = told.next_of();
        let PlayerEvent::Ready(ready) = event else {
            panic!("{event:?}");
        };
        assert!(
            of == seeks && ready > last,
            "{of}: {ready:?} after {last:?}"
        );
        last = ready;
    }
}

#[test]
fn as_it_plays_it_goes_on_from_there() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 30_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.calls();
    for (flushes, to) in [(1, 25_000_u16), (2, 5_000)] {
        player.seek(moment(to.into()));
        assert_eq!(but_ready(speaker.calls())[0], Call::Flush);
        // What is from before that comes late.
        speaker.tell(playing(flushes - 1, 300, long_ago()));
        speaker.tell(stopped(flushes - 1, 320, StopReason::Ended));
        assert_eq!(speaker.ask(flushes - 1, 320), (Rendered::NotYet, vec![]));
        assert_eq!(frame(&player), f64::from(to));
        until_sought(&told, flushes, Ready::Future);
        let asked = ask_when_there(&speaker, flushes, 320);
        assert_eq!(asked, (Rendered::All, counted(to, to + 320)));
        assert_eq!(frame(&player), f64::from(to));
        speaker.tell(playing(flushes, 80, TimeTicks::now()));
        assert!(frame(&player) >= f64::from(to) + 80.0);
        speaker.tell(playing(flushes, 80, long_ago()));
        assert_eq!(frame(&player), f64::from(to) + 320.0);
    }
    assert_eq!(but_ready(speaker.calls()), []);
}

/// The sink may be told that there is sound after it had it.
fn but_ready(mut calls: Vec<Call>) -> Vec<Call> {
    calls.retain(|call| *call != Call::Ready);
    calls
}

/// It is told once there is sound, though it asked before that.
#[test]
fn as_it_plays_its_sink_is_told_once_there_is_sound() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 30_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    speaker.calls();
    player.seek(moment(25_000.0));
    speaker.wait_for(Call::Ready);
    assert_eq!(speaker.ask(1, 10), (Rendered::All, counted(25_000, 25_010)));
}

/// Of each format, whose decoders have to start anew.
#[test]
fn it_sounds_the_same_from_there() {
    for name in [
        "no-xing.mp3",
        "vbr.mp3",
        "stereo.flac",
        "stereo.oga",
        "chirp.oga",
    ] {
        let all = decode(File::new(data(name))).unwrap();
        let channels = usize::from(all.track.config.channels);
        let rate = f64::from(all.track.config.sample_rate);
        let (player, speaker, told) = player(Slow::whole(data(name)));
        told.until(Ready::Enough);
        player.play();
        for (seeks, to) in (1..).zip([4_000, 0, 5_000, 1, 0]) {
            // Between two frames, for one that rounds.
            player.seek((to as f64 + 0.5) / rate);
            until_sought(&told, seeks, Ready::Enough);
            let (_, found) = ask_when_there(&speaker, seeks, 2_000);
            let expected = &all.samples[to * channels..][..2_000 * channels];
            let expected = expected.iter().map(|sample| (sample * 32_768.0) as i32);
            assert!(expected.eq(found), "{name}, {to}");
        }
    }
}

#[test]
fn as_its_sound_stops_it_has_no_more_of_it() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 30_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.calls();
    let old = speaker.source(0);
    player.pause();
    player.seek(0.0);
    assert_eq!(speaker.calls(), [Call::Pause, Call::Close]);
    old.event(stopped(0, 340, StopReason::Paused));
    assert_eq!(frame(&player), 0.0);
    until_sought(&told, 1, Ready::Enough);
    player.play();
    assert_eq!(speaker.calls(), [Call::Play]);
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(0, 320)));
}

#[test]
fn once_it_is_over_it_can_be_played_again() {
    for paused in [true, false] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
        told.until(Ready::Enough);
        player.play();
        assert_eq!(speaker.ask(0, 1_000).0, Rendered::Last);
        speaker.tell(stopped(0, 1_000, StopReason::Ended));
        assert!(matches!(told.next_of(), (0, PlayerEvent::Ended { .. })));
        if paused {
            player.pause();
        }
        speaker.calls();
        player.seek(0.0);
        assert_eq!(frame(&player), 0.0);
        until_sought(&told, 1, Ready::Enough);
        if paused {
            assert_eq!(speaker.calls(), []);
            player.play();
        }
        assert_eq!(
            ask_when_there(&speaker, 0, 1_000),
            (Rendered::Last, counted(0, 1_000))
        );
        speaker.tell(stopped(0, 1_000, StopReason::Ended));
        assert!(matches!(told.next_of(), (1, PlayerEvent::Ended { .. })));
        assert_eq!(frame(&player), 1_000.0);
    }
}

#[test]
fn it_goes_no_further_than_its_end() {
    for to in [1_000.0, 1_000.5, 1e18, f64::INFINITY] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
        told.until(Ready::Enough);
        player.seek(moment(to));
        assert_eq!(frame(&player), 1_000.0);
        until_sought(&told, 1, Ready::Enough);
        assert_eq!(frame(&player), 1_000.0);
        player.play();
        assert_eq!(speaker.ask(1, 320), (Rendered::Last, vec![]));
        speaker.tell(stopped(1, 0, StopReason::Ended));
        assert!(matches!(told.next(), PlayerEvent::Ended { .. }), "{to}");
        assert_eq!(frame(&player), 1_000.0);
    }
    let (player, _speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
    told.until(Ready::Enough);
    for to in [-1.0, f64::NEG_INFINITY, f64::NAN] {
        player.seek(to);
        assert_eq!(frame(&player), 0.0, "{to}");
    }
}

#[test]
fn it_stays_where_nothing_is_known_or_more_comes() {
    let source = Slow::new(counting(RATE, 30_000), 0);
    let (player, speaker, told) = player(source.clone());
    assert_eq!(player.seek(1.0), 0);
    source.comes(HEADER + 2 * 10_000);
    told.until(Ready::Enough);
    player.play();
    assert_eq!(speaker.ask(0, 10), (Rendered::All, counted(0, 10)));

    player.seek(moment(9_000.0));
    until_sought(&told, 1, Ready::Current);
    source.fails(ReadError::Network);
    told.until_event(PlayerEvent::Error(Error::Read(ReadError::Network)));
    speaker.calls();
    assert_eq!(player.seek(0.0), 1);
    assert_eq!(frame(&player), 9_000.0);
    assert_eq!(speaker.calls(), []);
    assert!(told.has_none());
}

#[test]
fn what_it_waits_for_is_not_waited_for_any_more() {
    let source = Slow::new(counting(RATE, 60_000), HEADER + 2 * 20_000);
    let (player, _speaker, told) = player(source.clone());
    told.until(Ready::Enough);
    player.seek(moment(50_000.0));
    source.until_waited_for();
    assert!(told.has_none());
    for (seeks, to) in [(2, 10_000.0), (3, 0.0)] {
        player.seek(moment(to));
        // Not of the first, nor that it is broken.
        until_enough(&told, seeks);
        assert_eq!(frame(&player), to);
    }
    // It comes in time if nothing else is wanted.
    player.seek(moment(50_000.0));
    source.comes(usize::MAX);
    until_sought(&told, 4, Ready::Enough);
}

/// Whichever was read for as it was sent on.
#[test]
fn sent_often_it_is_where_it_was_sent_last() {
    let source = Slow::whole(counting(RATE, 60_000));
    let (player, speaker, told) = player(source);
    told.until(Ready::Enough);
    player.play();
    for round in 0..200_u32 {
        let mut to = 0;
        let mut seeks = 0;
        for at in 0..=round % 4 {
            to = ((round * 7_919 + at * 20_011) % 30_000) as u16;
            seeks = player.seek(moment(to.into()));
            if round % 3 == 0 {
                std::thread::yield_now();
            }
        }
        until_sought(&told, seeks, Ready::Future);
        let asked = ask_when_there(&speaker, seeks, 100);
        assert_eq!(asked, (Rendered::All, counted(to, to + 100)), "{round}");
    }
}

#[test]
fn it_waits_for_some_sound_there() {
    let source = Slow::new(counting(RATE, 60_000), HEADER + 2 * 20_000);
    let (player, speaker, told) = player(source.clone());
    player.play();
    told.until(Ready::Future);
    // There are 1,000, which isn't enough to start with.
    player.seek(moment(19_000.0));
    until_sought(&told, 1, Ready::Current);
    source.until_waited_for();
    assert!(told.has_none());
    assert_eq!(speaker.ask(1, 10), (Rendered::NotYet, vec![]));
    speaker.calls();
    source.comes(usize::MAX);
    speaker.wait_for(Call::Ready);
    assert_eq!(speaker.ask(1, 10), (Rendered::All, counted(19_000, 19_010)));
}

#[test]
fn nobody_hears_it_and_it_goes_on_from_there_all_the_same() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 60_000)));
    speaker.none.store(true, Ordering::Relaxed);
    told.until(Ready::Enough);
    player.play();
    let mut least = Duration::MAX;
    for seeks in 1..=5 {
        // It sleeps until more is to be read.
        std::thread::sleep(Duration::from_millis(20));
        let since = TimeTicks::now();
        player.seek(moment(10_000.0));
        until_sought(&told, seeks, Ready::Future);
        least = least.min(TimeTicks::now().saturating_since(since));
        assert!(frame(&player) >= 10_000.0);
    }
    assert!(least < Duration::from_millis(300), "{least:?}");
    let since = TimeTicks::now();
    player.seek(moment(59_200.0));
    let took = told.until_ended().saturating_since(since);
    assert!(took >= Duration::from_millis(100), "{took:?}");
    assert_eq!(frame(&player), 60_000.0);
}

#[test]
fn no_room_for_its_sound_it_goes_on_from_there_all_the_same() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 30_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.play();
    speaker.tell(AudioEvent::NoRoom);
    player.seek(moment(20_000.0));
    until_sought(&told, 1, Ready::Future);
    assert!(frame(&player) >= 20_000.0);
    // From where it is by then.
    speaker.tell(AudioEvent::Room);
    let at = frame(&player);
    assert!(at < 28_000.0, "{at}");
    let (rendered, samples) = speaker.ask(2, 100);
    assert_eq!(rendered, Rendered::All);
    assert_eq!(samples, counted(at as u16, at as u16 + 100));
}

/// Of which one can't tell where a moment is before all is read.
#[test]
fn where_it_is_about_it_ends_with_the_file() {
    let bytes = data("no-xing.mp3").repeat(20);
    let (player, speaker, told) = player(Slow::whole(bytes));
    let PlayerEvent::Metadata {
        duration: Some(duration),
        ..
    } = told.next()
    else {
        panic!("no duration");
    };
    told.until(Ready::Enough);
    player.seek(5.0);
    until_sought(&told, 1, Ready::Enough);
    player.play();
    let mut asked = 0;
    loop {
        let (rendered, samples) = ask_when_there(&speaker, 1, 2_205);
        asked += samples.len() as u64 / 2;
        has_been_heard(&speaker, 1);
        let position = player.position(TimeTicks::now());
        assert!(position <= duration, "{position}");
        if rendered == Rendered::Last {
            break;
        }
    }
    speaker.tell(stopped(1, asked, StopReason::Ended));
    // It wasn't told another.
    assert!(matches!(told.next(), PlayerEvent::Ended { .. }));
    assert_eq!(player.position(TimeTicks::now()), duration);
}

/// There may be more of it left there than until its end, as far as that is
/// known.
#[test]
fn where_it_is_about_it_is_never_after_its_end() {
    // It is taken for a short one by its loud start.
    let frames = CD.stream(&mut Random(1), 3_000, |at| if at < 1_000 { 11 } else { 1 });
    let (player, speaker, told) = player(Slow::whole(frames.concat()));
    let PlayerEvent::Metadata {
        duration: Some(duration),
        ..
    } = told.next()
    else {
        panic!("no duration");
    };
    assert!((33.0..36.0).contains(&duration), "{duration}");
    told.until(Ready::Enough);
    player.seek(28.0);
    until_sought(&told, 1, Ready::Enough);
    player.play();
    for second in 1..12 {
        let (rendered, _) = ask_when_there(&speaker, 1, 44_100);
        assert_eq!(rendered, Rendered::All);
        has_been_heard(&speaker, 1);
        let expected = (28.0 + f64::from(second)).min(duration);
        let position = player.position(TimeTicks::now());
        assert!((position - expected).abs() < 1e-6, "{position}, {expected}");
    }
}

#[test]
fn how_long_it_is_may_show_after_it_was_sent_elsewhere() {
    // The file says it is longer.
    let mut bytes = counting(RATE, 60_000);
    bytes.truncate(HEADER + 2 * 30_000);
    let source = Slow::whole(bytes);
    let (player, _speaker, told) = player_of(source, &MediaThreads::new(1), Preload::Metadata);
    let duration = Some(7.5);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true
        }
    );
    told.until(Ready::Enough);
    // After its end nothing shows.
    player.seek(moment(50_000.0));
    until_sought(&told, 1, Ready::Enough);
    player.seek(moment(29_900.0));
    until_sought(&told, 2, Ready::Enough);
    player.set_preload(Preload::Auto);
    told.until_event(PlayerEvent::Duration(3.75));
    player.seek(moment(50_000.0));
    assert_eq!(frame(&player), 30_000.0);
}

/// A file that can be asked for any part once `1` says so.
struct Later(File, AtomicBool);

impl DataSource for Later {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        self.0.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }

    fn can_jump(&self) -> Jumps {
        jumps_if(self.1.load(Ordering::Relaxed))
    }

    fn interrupt(&self, _: bool) {}

    fn abort(&self) {}
}

#[test]
fn how_long_it_is_may_show_as_it_is_sent_elsewhere() {
    let mut file = File::new(data("chirp.oga"));
    file.in_order = false;
    let source = Arc::new(Later(file, AtomicBool::new(false)));
    let threads = MediaThreads::new(1);
    let (player, _speaker, told) = player_of(source.clone(), &threads, Preload::Metadata);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration: None,
            video: None,
            has_sound: true
        }
    );
    told.until(Ready::Enough);
    source.1.store(true, Ordering::Relaxed);
    player.seek(1.0);
    assert_eq!(told.next_of(), (1, PlayerEvent::Duration(5.0)));
    until_enough(&told, 1);
    assert_eq!(player.position(TimeTicks::now()), 1.0);
}

/// What nobody knows the length of, or a file, and of which what is before
/// `gone` is gone.
pub(crate) struct Station {
    bytes: Arc<Slow>,
    is_file: AtomicBool,
    gone: AtomicU64,
}

impl Station {
    pub(crate) fn new(bytes: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            bytes: Slow::whole(bytes),
            is_file: AtomicBool::new(false),
            gone: AtomicU64::new(0),
        })
    }

    /// All of it has come, and that was it.
    pub(crate) fn is_over(&self) {
        self.is_file.store(true, Ordering::Relaxed);
    }

    pub(crate) fn lets_go_before(&self, byte: u64) {
        self.gone.store(byte, Ordering::Relaxed);
    }
}

impl DataSource for Station {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        assert!(position >= self.kept_from(), "{position} is gone");
        self.bytes.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        let is_kept = position >= self.kept_from();
        let all = self.byte_len().filter(|_| is_kept);
        all.unwrap_or(position).max(position)
    }

    fn byte_len(&self) -> Option<u64> {
        let is_file = self.is_file.load(Ordering::Relaxed);
        self.bytes.byte_len().filter(|_| is_file)
    }

    fn kept_from(&self) -> u64 {
        self.gone.load(Ordering::Relaxed)
    }

    fn can_jump(&self) -> Jumps {
        jumps_if(self.is_file.load(Ordering::Relaxed))
    }

    fn interrupt(&self, interrupted: bool) {
        self.bytes.interrupt(interrupted);
    }

    fn abort(&self) {
        self.bytes.abort();
    }
}

#[test]
fn of_a_station_it_goes_back_as_far_as_is_there() {
    // 78 s of 320 kbit/s.
    let bytes = CD.stream(&mut Random(1), 3_000, |_| 14).concat();
    let all = decode(File::new(bytes.clone())).unwrap();
    let byte_rate = 40_000.0;
    let station = Station::new(bytes);
    let threads = MediaThreads::new(1);
    let (player, speaker, told) = player_of(station.clone(), &threads, Preload::Auto);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration: None,
            video: None,
            has_sound: true
        }
    );
    told.until(Ready::Enough);
    player.play();
    for _ in 0..60 {
        ask_when_there(&speaker, 0, 44_100);
    }
    let (from, mut to) = player.reach().unwrap();
    assert!(from == 0.0 && (60.0..64.0).contains(&to), "{from} to {to}");

    let mut seeks = 0;
    for gone in [1_u64 << 20, 1 << 21] {
        station.lets_go_before(gone);
        let (from, reached) = player.reach().unwrap();
        // A few seconds are left out, as more may go meanwhile.
        let gone = gone as f64 / byte_rate;
        assert!((gone + 5.0..gone + 8.0).contains(&from), "{from}, {gone}");
        assert!(reached >= to, "it is known though it was gone back from");
        to = reached;
        // What is there is where it is read, at the last.
        for to in [from, reached, from, reached] {
            player.seek(to);
            seeks += 1;
            until_sought(&told, seeks, Ready::Enough);
            let (_, found) = ask_when_there(&speaker, seeks, 1_000);
            let at = (to * 44_100.0) as usize * 2;
            let expected = all.samples[at..][..2_000].iter();
            let expected = expected.map(|sample| (sample * 32_768.0) as i32);
            assert!(expected.eq(found), "{to}");
            let still = player.reach().unwrap();
            assert!(still.0 == from && still.1 >= reached, "{still:?}");
        }
    }
    // There is less than those few seconds; and nothing.
    at_rest(&threads);
    let (_, to) = player.reach().unwrap();
    let nearly_all = (to * byte_rate) as u64 - (3 << 16);
    for gone in [nearly_all, 1 << 30] {
        station.lets_go_before(gone);
        assert_eq!(player.reach(), None, "{gone}");
    }
}

/// Its index is what is kept of the start.
#[test]
fn of_an_mp4_it_goes_back_as_far_as_is_there() {
    // 34 s of 2 bytes a frame.
    let count = 1_500_000;
    let station = Station::new(mp4::counting(count).file(mp4::Index::First, 0));
    let threads = MediaThreads::new(1);
    let (player, speaker, told) = player_of(station.clone(), &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.play();
    for _ in 0..30 {
        ask_when_there(&speaker, 0, 44_100);
    }
    let gone = 1 << 20;
    station.lets_go_before(gone);
    let (from, to) = player.reach().unwrap();
    let gone = gone as f64 / 88_200.0;
    assert!((gone + 1.0..gone + 4.0).contains(&from), "{from}, {gone}");
    assert!(to > 29.0, "{to}");
    for (seeks, to) in (1..).zip([from, to, from]) {
        player.seek(to);
        until_sought(&told, seeks, Ready::Enough);
        let (_, found) = ask_when_there(&speaker, seeks, 1_000);
        // A player takes the frame that it is in.
        let at = (to * 44_100.0) as i32;
        let expected = (at..at + 1_000).map(|at| i32::from(at as i16));
        assert!(expected.eq(found), "{to}");
    }
}

#[test]
fn of_a_webm_it_goes_back_as_far_as_is_there() {
    let bytes = crate::webm::long("chirp-opus.oga", 8).file();
    let len = bytes.len() as f64;
    let all = decode(File::new(bytes.clone())).unwrap();
    let station = Station::new(bytes);
    let threads = MediaThreads::new(1);
    let (player, speaker, told) = player_of(station.clone(), &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.play();
    for _ in 0..35 {
        ask_when_there(&speaker, 0, 48_000);
    }
    let gone = 1 << 21;
    station.lets_go_before(gone);
    let (from, to) = player.reach().unwrap();
    let gone = gone as f64 / len * all.frames() as f64 / 48_000.0;
    assert!((gone + 1.0..gone + 4.0).contains(&from), "{from}, {gone}");
    assert!(to > 34.0, "{to}");
    for (seeks, to) in (1..).zip([from, to, from]) {
        player.seek(to);
        until_sought(&told, seeks, Ready::Enough);
        let (_, found) = ask_when_there(&speaker, seeks, 1_000);
        // A player takes the frame that it is in.
        let at = (to * 48_000.0) as usize;
        let expected = all.samples[at..at + 1_000].iter();
        let mut both = expected.map(|was| (was * 32_768.0) as i32).zip(found);
        assert!(both.all(|(was, found)| (was - found).abs() < 40), "{to}");
    }
}

/// The sound of others can't be read from its middle on.
#[test]
fn of_a_station_of_another_format_it_goes_back_while_all_is_there() {
    let station = Station::new(data("stereo.flac"));
    let (player, _speaker, told) = player(station.clone());
    told.until(Ready::Enough);
    let (from, to) = player.reach().unwrap();
    assert!(from == 0.0 && to >= 0.4, "{from} to {to}");
    station.lets_go_before(1);
    assert_eq!(player.reach(), None);
}

/// Of another file, what isn't there is asked for again.
#[test]
fn of_a_file_it_goes_back_to_what_is_gone() {
    let file = Station::new(counting(RATE, 30_000));
    file.is_over();
    let (player, _speaker, told) = player(file.clone());
    told.until(Ready::Enough);
    file.lets_go_before(1);
    assert_eq!(player.reach().unwrap().0, 0.0);
}

#[test]
fn of_a_file_it_goes_back_to_its_start() {
    let source = Slow::new(counting(RATE, 30_000), 0);
    let (player, _speaker, told) = player(source.clone());
    assert_eq!(player.reach(), None);
    source.comes(HEADER + 2 * 10_000);
    told.until(Ready::Enough);
    let (from, to) = player.reach().unwrap();
    assert!(from == 0.0 && (0.5..=1.25).contains(&to), "{from} to {to}");
    source.fails(ReadError::Network);
    player.play();
    player.seek(moment(20_000.0));
    told.until_event(PlayerEvent::Error(Error::Read(ReadError::Network)));
    assert_eq!(player.reach(), None);
}

/// As if it were opened then: the same length as of one that says so at once.
#[test]
fn how_long_it_is_shows_once_all_of_it_is_there() {
    for name in ["no-xing.mp3", "chirp.oga"] {
        let bytes = if name == "no-xing.mp3" {
            data(name).repeat(20)
        } else {
            data(name)
        };
        let (_known, _, told) = player(Slow::whole(bytes.clone()));
        let PlayerEvent::Metadata {
            duration: Some(duration),
            ..
        } = told.next()
        else {
            panic!("{name}: no duration");
        };

        let threads = MediaThreads::new(1);
        let station = Station::new(bytes);
        let (player, _speaker, told) = player_of(station.clone(), &threads, Preload::Metadata);
        assert_eq!(
            told.next(),
            PlayerEvent::Metadata {
                duration: None,
                video: None,
                has_sound: true
            }
        );
        told.until(Ready::Enough);
        // There is more to come.
        player.loaded();
        at_rest(&threads);
        assert_eq!(told.rest(), [], "{name}");
        station.is_over();
        player.loaded();
        assert_eq!(told.next(), PlayerEvent::Duration(duration), "{name}");
        // Only once.
        player.loaded();
        at_rest(&threads);
        assert_eq!(told.rest(), [], "{name}");
        // And it can be sent to what nobody has read.
        player.seek(duration * 0.75);
        until_sought(&told, 1, Ready::Enough);
        assert_eq!(player.position(TimeTicks::now()), duration * 0.75);
    }
}

/// FLAC may not say it, and how long its bytes are says nothing. Nobody looks for it
/// again and again.
#[test]
fn how_long_it_is_may_not_show_though_all_of_it_is_there() {
    let threads = MediaThreads::new(1);
    let station = Station::new(flac::counting(20_000, 0, None));
    let (player, _speaker, told) = player_of(station.clone(), &threads, Preload::Metadata);
    told.until(Ready::Enough);
    station.is_over();
    player.loaded();
    at_rest(&threads);
    assert_eq!(told.rest(), []);
}

/// Of one that is played nobody needs to say so.
#[test]
fn how_long_it_is_shows_as_it_is_read() {
    let station = Station::new(data("no-xing.mp3").repeat(20));
    let (player, speaker, told) = player(station.clone());
    told.until(Ready::Enough);
    player.play();
    station.is_over();
    ask_when_there(&speaker, 0, 44_100);
    while !matches!(told.next(), PlayerEvent::Duration(_)) {}
}

#[test]
fn how_long_it_is_does_not_show_if_its_start_is_gone() {
    let threads = MediaThreads::new(1);
    let station = Station::new(data("no-xing.mp3").repeat(20));
    let (player, _speaker, told) = player_of(station.clone(), &threads, Preload::Metadata);
    told.until(Ready::Enough);
    station.lets_go_before(1);
    station.is_over();
    player.loaded();
    at_rest(&threads);
    assert_eq!(told.rest(), []);
}

/// A file that says how long it is once it has ended, and that tells when it is
/// opened.
struct Held {
    file: Arc<Slow>,
    ended: AtomicBool,
    opened: AtomicU64,
    /// As it is opened next, that waits until something else is wanted.
    holds: AtomicBool,
    interrupted: AtomicBool,
}

impl Held {
    fn new(ended: bool) -> Arc<Self> {
        Arc::new(Self {
            file: Slow::whole(data("no-xing.mp3").repeat(20)),
            ended: AtomicBool::new(ended),
            opened: AtomicU64::new(0),
            holds: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
        })
    }
}

impl DataSource for Held {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        if position == 0 {
            let before = self.opened.load(Ordering::Relaxed);
            self.opened.store(before + 1, Ordering::Relaxed);
            while self.holds.load(Ordering::Relaxed) && !self.interrupted.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.holds.store(false, Ordering::Relaxed);
        }
        if self.interrupted.load(Ordering::Relaxed) {
            return Err(ReadError::Interrupted);
        }
        self.file.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        self.byte_len().unwrap_or(position).max(position)
    }

    fn byte_len(&self) -> Option<u64> {
        let ended = self.ended.load(Ordering::Relaxed);
        self.file.byte_len().filter(|_| ended)
    }

    fn can_jump(&self) -> Jumps {
        Jumps::No
    }

    fn interrupt(&self, interrupted: bool) {
        self.interrupted.store(interrupted, Ordering::Relaxed);
    }

    fn abort(&self) {
        self.interrupted.store(true, Ordering::Relaxed);
    }
}

#[test]
fn sent_elsewhere_it_is_looked_at_again_later() {
    let file = Held::new(false);
    let (player, _speaker, told) = player(file.clone());
    told.until(Ready::Enough);
    file.holds.store(true, Ordering::Relaxed);
    file.ended.store(true, Ordering::Relaxed);
    player.loaded();
    while file.opened.load(Ordering::Relaxed) < 2 {
        std::thread::sleep(Duration::from_millis(1));
    }
    player.seek(0.0);
    let mut told = std::iter::from_fn(|| Some(told.next()));
    let found = told.find(|event| !matches!(event, PlayerEvent::Ready(_)));
    assert!(matches!(found, Some(PlayerEvent::Duration(_))), "{found:?}");
}

#[test]
fn what_says_how_long_it_is_is_not_looked_at_again() {
    let threads = MediaThreads::new(1);
    let file = Held::new(true);
    let (player, _speaker, told) = player_of(file.clone(), &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.loaded();
    at_rest(&threads);
    assert_eq!(file.opened.load(Ordering::Relaxed), 1);
}
