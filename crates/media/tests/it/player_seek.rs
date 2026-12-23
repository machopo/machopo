//! A player that is sent elsewhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ipc::TimeTicks;
use media::{
    AudioEvent, DataSource, Error, Jumps, MediaThreads, PlayerEvent, Preload, ReadError, Ready,
    Rendered,
};
use protocol::audio::StopReason;

use crate::files::{File, counting, data, decode, jumps_if};
use crate::mp3_frames::{CD, Random};
use crate::player::{
    HEADER, RATE, counted, frame, has_been_heard, long_ago, player, player_of, playing, stopped,
};
use crate::speaker::{Call, Slow, Speaker, Told};

/// Frame `at`, in seconds.
fn moment(at: f64) -> f64 {
    at / f64::from(RATE)
}

/// Waits until it is where it was sent, and `ready`; both after `seeks` seeks.
fn until_sought(told: &Told, seeks: u32, ready: Ready) {
    while told.next_of() != (seeks, PlayerEvent::Sought) {}
    while told.next_of() != (seeks, PlayerEvent::Ready(ready)) {}
}

/// Asks for sound since `flushes` flushes, once there is so much, or no more.
fn ask_when_there(speaker: &Speaker, flushes: u32, frames: u32) -> (Rendered, Vec<i32>) {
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
    assert_eq!(told.next_of(), (1, PlayerEvent::Sought));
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
        assert_eq!(told.next_of(), (seeks, PlayerEvent::Sought));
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
    assert_eq!(told.next(), PlayerEvent::Metadata { duration });
    told.until(Ready::Enough);
    // After its end nothing shows.
    player.seek(moment(50_000.0));
    until_sought(&told, 1, Ready::Enough);
    player.seek(moment(29_900.0));
    assert_eq!(told.next_of(), (2, PlayerEvent::Sought));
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
    assert_eq!(told.next(), PlayerEvent::Metadata { duration: None });
    told.until(Ready::Enough);
    source.1.store(true, Ordering::Relaxed);
    player.seek(1.0);
    assert_eq!(told.next_of(), (1, PlayerEvent::Duration(5.0)));
    assert_eq!(told.next_of(), (1, PlayerEvent::Sought));
    assert_eq!(player.position(TimeTicks::now()), 1.0);
}
