//! A player, with a speaker and a file that do what the test says. The files
//! count their frames, so that what is played says where it is from.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ipc::TimeTicks;
use media::{
    AudioEvent, DataSource, Error, Jumps, MediaThreads, Player, PlayerEvent, Preload, ReadError,
    Ready, Rendered,
};
use protocol::audio::{AudioFormat, StopReason};

use crate::files::{counting, data};
use crate::speaker::{Call, Sinks, Slow, Speaker, Told, client};

/// The rate of the files here, at which 200 ms are 1,600 frames, and a frame is
/// two bytes.
pub(crate) const RATE: u32 = 8_000;
pub(crate) const HEADER: usize = 44;

const HOUR: Duration = Duration::from_secs(3_600);

/// A time that has long passed, and one that is far off.
pub(crate) fn long_ago() -> TimeTicks {
    let now = TimeTicks::now();
    now.checked_sub(HOUR).unwrap_or_else(|| {
        // The computer has just started.
        now.checked_sub(Duration::from_secs(60)).unwrap()
    })
}

pub(crate) fn far_off() -> TimeTicks {
    TimeTicks::now().checked_add(HOUR).unwrap()
}

pub(crate) fn player_of(
    source: Arc<dyn DataSource>,
    threads: &MediaThreads,
    preload: Preload,
) -> (Player, Arc<Speaker>, Told) {
    let speaker = Speaker::new();
    let (client, told) = client();
    let sinks = Arc::new(Sinks(speaker.clone()));
    let player = Player::new(source, sinks, None, threads, preload, client);
    (player, speaker, told)
}

pub(crate) fn player(source: Arc<dyn DataSource>) -> (Player, Arc<Speaker>, Told) {
    player_of(source, &MediaThreads::new(4), Preload::Auto)
}

pub(crate) fn playing(flushes: u32, frame: u64, at: TimeTicks) -> AudioEvent {
    AudioEvent::Playing { flushes, frame, at }
}

pub(crate) fn stopped(flushes: u32, frame: u64, reason: StopReason) -> AudioEvent {
    AudioEvent::Stopped {
        flushes,
        frame,
        at: long_ago(),
        reason,
    }
}

pub(crate) fn counted(from: u16, to: u16) -> Vec<i32> {
    (i32::from(from)..i32::from(to)).collect()
}

/// `millis` after `at`.
fn after(at: TimeTicks, millis: u64) -> TimeTicks {
    at.checked_add(Duration::from_millis(millis)).unwrap()
}

/// Where it is, in frames: no further than what was asked for, so that what
/// [`has_been_heard`] is exact.
pub(crate) fn frame(player: &Player) -> f64 {
    player.position(TimeTicks::now()) * f64::from(RATE)
}

/// All that was asked for since `flushes` flushes.
pub(crate) fn has_been_heard(speaker: &Speaker, flushes: u32) {
    speaker.tell(playing(flushes, 0, long_ago()));
}

#[test]
fn a_file_is_played_from_its_start_to_its_end() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
    let duration = Some(0.125);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true
        }
    );
    told.until(Ready::Enough);
    assert_eq!(speaker.all_calls(), []);
    assert_eq!(frame(&player), 0.0);

    player.play();
    let format = AudioFormat {
        sample_rate: RATE,
        channels: 1,
    };
    assert_eq!(
        speaker.all_calls(),
        [Call::Create(format), Call::Volume(1.0), Call::Play]
    );
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(0, 320)));
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(320, 640)));
    // Its sound isn't out yet.
    assert_eq!(frame(&player), 0.0);
    speaker.tell(playing(0, 0, far_off()));
    assert_eq!(frame(&player), 0.0);
    has_been_heard(&speaker, 0);
    assert_eq!(frame(&player), 640.0);
    speaker.tell(playing(0, 640, far_off()));

    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(640, 960)));
    assert_eq!(speaker.ask(0, 320), (Rendered::Last, counted(960, 1_000)));
    assert!(told.has_none());
    let at = far_off();
    speaker.tell(AudioEvent::Stopped {
        flushes: 0,
        frame: 1_000,
        at,
        reason: StopReason::Ended,
    });
    assert_eq!(told.next(), PlayerEvent::Ended { at });
    assert_eq!(speaker.calls(), [Call::Close]);
    // It is over then, and exactly at its end.
    assert_eq!(frame(&player), 640.0);
    assert_eq!(player.position(at), 0.125);
    assert_eq!(player.position(TimeTicks::now()), 0.125);
    player.pause();
    player.play();
    assert_eq!(speaker.calls(), []);
    assert_eq!(player.position(TimeTicks::now()), 0.125);
}

#[test]
fn its_time_goes_on_from_when_a_frame_is_heard() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 8_000)));
    told.until(Ready::Enough);
    player.play();
    // Whether that is the last may not be known yet.
    assert_eq!(speaker.ask_when_there(8_000).1.len(), 8_000);
    let at = far_off();
    let is_at = |at, seconds: f64| {
        let position = player.position(at);
        assert!((position - seconds).abs() < 1e-9, "{position} {seconds}");
    };
    // Told a little before it is.
    speaker.tell(playing(0, 800, at));
    is_at(after(at, 0), 0.1);
    is_at(after(at, 250), 0.35);
    // It turns out to be later than that: time stands still until it is.
    speaker.tell(playing(0, 4_000, after(at, 500)));
    is_at(after(at, 300), 0.35);
    is_at(after(at, 400), 0.4);
    is_at(after(at, 500), 0.5);
    // No further than where it stops.
    speaker.tell(stopped(0, 4_800, StopReason::Starved));
    is_at(after(at, 5_000), 0.6);
}

#[test]
fn what_was_heard_was_even_if_nobody_asked_then() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.ask(0, 320);
    // The next comes much later, as after a lack of sound.
    speaker.tell(playing(0, 320, far_off()));
    assert_eq!(frame(&player), 640.0);
}

#[test]
fn paused_it_goes_on_from_the_last_frame_that_was_heard() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 100);
    has_been_heard(&speaker, 0);
    speaker.calls();

    player.pause();
    assert_eq!(speaker.calls(), [Call::Pause]);
    assert_eq!(frame(&player), 100.0);
    // What goes on for a moment isn't told, but isn't heard twice either.
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(100, 420)));
    has_been_heard(&speaker, 0);
    assert_eq!(frame(&player), 100.0);
    speaker.tell(stopped(0, 140, StopReason::Paused));
    assert_eq!(frame(&player), 100.0);
    assert_eq!(speaker.calls(), [Call::Close]);
    player.pause();

    // As it goes on in the middle, it fades in.
    player.play();
    assert_eq!(speaker.calls(), [Call::Flush, Call::Play]);
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(140, 460)));
    assert_eq!(frame(&player), 100.0);
    // Its frames are counted from there.
    let at = far_off();
    speaker.tell(playing(1, 80, at));
    assert_eq!(player.position(at), 220.0 / f64::from(RATE));
    player.pause();
    speaker.tell(stopped(1, 100, StopReason::Paused));
    player.play();
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(240, 560)));
    assert!(told.has_none());
}

#[test]
fn paused_it_still_has_what_was_not_heard() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 30_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.tell(playing(0, 320, far_off()));
    // So much that more is read.
    at_rest(&threads);
    assert_eq!(speaker.ask(0, 10_000).0, Rendered::All);
    at_rest(&threads);
    player.pause();
    speaker.tell(stopped(0, 340, StopReason::Paused));
    player.play();
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(340, 660)));
}

#[test]
fn paused_it_does_not_go_back_if_less_was_heard_than_told() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    player.pause();
    speaker.tell(stopped(0, 300, StopReason::Paused));
    player.play();
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(320, 640)));
}

#[test]
fn paused_before_it_is_heard_it_starts_again() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    speaker.calls();
    player.pause();
    player.pause();
    assert_eq!(speaker.calls(), [Call::Close]);
    player.play();
    player.play();
    assert_eq!(speaker.calls(), [Call::Play]);
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(0, 320)));
}

#[test]
fn paused_and_played_at_once_it_keeps_its_sink() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 4_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    told.until(Ready::Enough);
    player.play();
    // It asks where it is as it reads the rest.
    at_rest(&threads);
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.calls();
    player.pause();
    player.play();
    assert_eq!(speaker.calls(), [Call::Pause, Call::Play]);
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(320, 640)));
    speaker.tell(stopped(0, 340, StopReason::Paused));
    assert_eq!(frame(&player), 340.0);
    speaker.tell(playing(0, 340, long_ago()));
    assert_eq!(frame(&player), 640.0);
    assert_eq!(speaker.calls(), []);
}

#[test]
fn paused_and_played_at_once_nobody_may_hear_it_any_more() {
    for told_later in [true, false] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
        told.until(Ready::Enough);
        player.play();
        speaker.ask(0, 320);
        has_been_heard(&speaker, 0);
        player.pause();
        speaker.dead.store(!told_later, Ordering::Relaxed);
        player.play();
        if told_later {
            speaker.tell(stopped(0, 320, StopReason::Paused));
            speaker.tell(AudioEvent::NoRoom);
        }
        told.until_ended();
        assert_eq!(frame(&player), 1_000.0);
    }
}

#[test]
fn paused_and_then_heard_by_nobody_it_is_not_waited_for() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    has_been_heard(&speaker, 0);
    speaker.calls();
    player.pause();
    speaker.tell(AudioEvent::NoRoom);
    assert_eq!(speaker.calls(), [Call::Pause, Call::Close]);
    player.play();
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(320, 640)));
    has_been_heard(&speaker, 1);
    assert_eq!(frame(&player), 640.0);
}

#[test]
fn paused_as_its_sound_ends_it_ends_once_it_plays_again() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 1_000)));
    told.until(Ready::Enough);
    player.play();
    assert_eq!(speaker.ask(0, 900).0, Rendered::All);
    has_been_heard(&speaker, 0);
    player.pause();
    assert_eq!(speaker.ask(0, 320).0, Rendered::Last);
    speaker.tell(stopped(0, 1_000, StopReason::Ended));
    assert!(told.has_none());
    assert_eq!(frame(&player), 900.0);
    speaker.calls();
    player.play();
    assert_eq!(speaker.calls(), [Call::Flush, Call::Play]);
    assert_eq!(speaker.ask(1, 320), (Rendered::Last, vec![]));
    speaker.tell(stopped(1, 0, StopReason::Ended));
    told.until_ended();
    assert_eq!(frame(&player), 1_000.0);
}

#[test]
fn a_sink_that_is_closed_takes_nothing_and_is_not_heard_of() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 320);
    let old = speaker.source(0);
    player.pause();
    for _ in 0..2 {
        let mut samples = Vec::new();
        assert_eq!(old.render(0, 320, &mut samples), Rendered::NotYet);
        assert!(samples.is_empty());
        old.event(playing(0, 200, far_off()));
        old.event(stopped(0, 300, StopReason::Ended));
        old.event(AudioEvent::NoRoom);
        assert_eq!(frame(&player), 0.0);
        // The next one's frames have the same numbers.
        player.play();
    }
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(0, 320)));
    assert!(told.has_none());
}

/// The `Media` thread that all of these share has nothing to do any more.
pub(crate) fn at_rest(threads: &MediaThreads) {
    let bytes = Slow::whole(counting(RATE, 10));
    let (_player, _speaker, told) = player_of(bytes, threads, Preload::Auto);
    told.until(Ready::Enough);
}

#[test]
fn a_file_that_does_not_come_keeps_no_other_waiting() {
    let threads = MediaThreads::new(2);
    let nothing = || Slow::new(counting(RATE, 10), 0);
    let _first = player_of(nothing(), &threads, Preload::Auto);
    at_rest(&threads);
}

#[test]
fn as_much_is_read_ahead_as_there_is_use_for() {
    // A tenth of a second is 4,800 frames, and what is read at once.
    let rate = 48_000;
    let tenth = u64::from(rate) * 2 / 10;
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(rate, rate * 8));
    let (player, speaker, told) = player_of(source.clone(), &threads, Preload::Metadata);
    let tenths = || {
        at_rest(&threads);
        source.read_to() / tenth
    };
    // Its first sound is as much as is to be there.
    told.until(Ready::Enough);
    let first = tenths();
    assert!(first < 4, "{first}");
    assert!(told.has_none());

    player.set_preload(Preload::Auto);
    let some = tenths();
    assert!((5..10).contains(&some), "{some}");

    player.play();
    let more = tenths();
    assert!((20..26).contains(&more), "{more}");
    // It goes on as half of that is left.
    let play = |tenths| {
        for _ in 0..tenths {
            assert_eq!(speaker.ask(0, rate / 10).0, Rendered::All);
        }
    };
    play(8);
    assert_eq!(tenths(), more);
    play(5);
    let more = tenths();
    // Two seconds from where it was as its thread came to it.
    assert!((31..39).contains(&more), "{more}");
    // It was never asked for sound it hadn't.
    assert_eq!(speaker.calls(), [Call::Play]);
    assert!(told.has_none());
}

/// So that more of it is downloaded than the least there is to be, if it plays or
/// soon may.
#[test]
fn its_file_is_told_how_much_of_it_a_second_has() {
    let threads = MediaThreads::new(1);
    let of = |preload| {
        let source = Slow::whole(counting(RATE, RATE * 80));
        let (player, speaker, told) = player_of(source.clone(), &threads, preload);
        told.until(Ready::Enough);
        at_rest(&threads);
        (player, speaker, source)
    };
    // Two bytes a frame, and what its header has.
    let once = u64::from(RATE) * 2 + 1;
    let (_player, _speaker, source) = of(Preload::Auto);
    assert_eq!(source.byte_rate(), once);

    let (player, speaker, source) = of(Preload::Metadata);
    assert_eq!(source.byte_rate(), 0);
    player.play();
    at_rest(&threads);
    assert_eq!(source.byte_rate(), once);
    // The more, the faster it plays, but not less if it is slow.
    for (rate, bytes) in [(2.0, 2 * once), (0.5, once), (1.5, 24_001)] {
        player.set_playback_rate(rate, true);
        // It is told as more is read.
        for _ in 0..100 {
            speaker.ask_when_there(RATE / 10);
        }
        at_rest(&threads);
        assert_eq!(source.byte_rate(), bytes, "{rate}");
    }
}

#[test]
fn it_waits_for_some_sound_to_start_and_to_go_on() {
    let threads = MediaThreads::new(1);
    let source = Slow::new(counting(RATE, 60_000), HEADER + 2 * 1_500);
    let (player, speaker, told) = player_of(source.clone(), &threads, Preload::Auto);
    player.play();
    told.until(Ready::Current);
    speaker.calls();
    assert_eq!(speaker.ask(0, 320), (Rendered::NotYet, vec![]));
    source.comes(HEADER + 2 * 3_000);
    speaker.wait_for(Call::Ready);
    told.until(Ready::Future);
    assert_eq!(speaker.ask(0, 320), (Rendered::All, counted(0, 320)));
    has_been_heard(&speaker, 0);
    let mut from = 320;
    loop {
        let (rendered, samples) = speaker.ask(0, 700);
        if rendered == Rendered::NotYet {
            break;
        }
        assert_eq!(samples, counted(from, from + 700));
        from += 700;
    }
    assert!(from > 1_600, "{from}");
    // It isn't noticed until it is heard.
    assert!(told.has_none());
    speaker.tell(stopped(0, from.into(), StopReason::Starved));
    assert_eq!(told.next(), PlayerEvent::Ready(Ready::Current));
    // There is some left, but not enough to go on.
    assert_eq!(speaker.ask(0, 1), (Rendered::NotYet, vec![]));
    speaker.calls();
    source.comes(usize::MAX);
    speaker.wait_for(Call::Ready);
    told.until(Ready::Future);
    assert_eq!(
        speaker.ask(0, 320),
        (Rendered::All, counted(from, from + 320))
    );
    // It was told once, though more was read after that.
    speaker.calls();
    at_rest(&threads);
    assert_eq!(speaker.calls(), []);

    // Paused as there is none, there is nothing to wait for.
    speaker.tell(stopped(0, u64::from(from) + 320, StopReason::Starved));
    player.pause();
    assert_eq!(speaker.calls(), [Call::Close]);
}

#[test]
fn it_is_not_asked_again_until_it_can_start() {
    let source = Slow::new(counting(RATE, 60_000), HEADER);
    let (player, speaker, told) = player(source.clone());
    player.play();
    speaker.wait_for(Call::Play);
    assert_eq!(speaker.ask(0, 320), (Rendered::NotYet, vec![]));
    source.comes(HEADER + 2 * 1_500);
    told.until(Ready::Current);
    source.until_waited_for();
    assert_eq!(speaker.calls(), [Call::Play]);
    source.comes(HEADER + 2 * 3_000);
    speaker.wait_for(Call::Ready);
}

#[test]
fn it_waits_for_some_sound_after_a_pause() {
    let source = Slow::new(counting(RATE, 60_000), HEADER + 2 * 3_000);
    let (player, speaker, told) = player(source.clone());
    player.play();
    told.until(Ready::Future);
    speaker.ask(0, 1_600);
    has_been_heard(&speaker, 0);
    player.pause();
    speaker.tell(stopped(0, 1_600, StopReason::Paused));
    player.play();
    speaker.calls();
    assert_eq!(speaker.ask(1, 1), (Rendered::NotYet, vec![]));
    source.comes(usize::MAX);
    speaker.wait_for(Call::Ready);
    assert_eq!(speaker.ask(1, 320), (Rendered::All, counted(1_600, 1_920)));
}

#[test]
fn sound_that_was_asked_for_late_is_no_lack_of_it() {
    // Neither if there is little left, as it ends then.
    for (frames, rendered) in [(60_000, Rendered::All), (640, Rendered::Last)] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, frames)));
        told.until(Ready::Enough);
        player.play();
        speaker.ask(0, 320);
        has_been_heard(&speaker, 0);
        speaker.tell(stopped(0, 320, StopReason::Starved));
        assert!(told.has_none());
        assert_eq!(speaker.ask(0, 320), (rendered, counted(320, 640)));
    }
}

#[test]
fn how_long_it_is_is_told_again_once_it_is_known() {
    let mut file = crate::files::File::new(data("no-xing.mp3"));
    file.says_len = false;
    let (_player, _speaker, told) = player(Arc::new(file));
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration: None,
            video: None,
            has_sound: true
        }
    );
    let whole = 10_368.0 / 22_050.0;
    told.until_event(PlayerEvent::Duration(whole));
    told.until(Ready::Enough);

    // One that said so rightly doesn't tell again.
    let (_player, _speaker, told) = player(Slow::whole(data("cbr.mp3")));
    let duration = Some(0.4);
    assert_eq!(
        told.next(),
        PlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true
        }
    );
    loop {
        match told.next() {
            PlayerEvent::Ready(Ready::Enough) => break,
            PlayerEvent::Ready(_) => {}
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn nobody_hears_it_and_it_ends_all_the_same() {
    for how in ["no room", "no sink", "no way out"] {
        let threads = MediaThreads::new(1);
        let source = Slow::whole(counting(RATE, 1_600));
        let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
        told.until(Ready::Enough);
        speaker.none.store(how == "no sink", Ordering::Relaxed);
        speaker.dead.store(how == "no way out", Ordering::Relaxed);
        let start = TimeTicks::now();
        player.play();
        if how == "no room" {
            speaker.tell(AudioEvent::NoRoom);
        }
        let at = told.until_ended();
        let took = at.saturating_since(start);
        assert!(took >= Duration::from_millis(200), "{how}: {took:?}");
        assert_eq!(frame(&player), 1_600.0, "{how}");
        // And only once.
        player.set_preload(Preload::Metadata);
        at_rest(&threads);
        assert_eq!(told.rest(), [], "{how}");
    }
}

#[test]
fn not_heard_any_more_it_goes_on_from_where_it_is() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 60_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.ask(0, 4_000);
    has_been_heard(&speaker, 0);
    speaker.tell(AudioEvent::NoRoom);
    assert!(frame(&player) >= 4_000.0);
}

#[test]
fn heard_from_now_on_it_goes_on_from_where_it_is() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 60_000)));
    told.until(Ready::Enough);
    player.play();
    speaker.tell(AudioEvent::NoRoom);
    // What became of its sound before that is late.
    speaker.tell(playing(0, 8_000, long_ago()));
    speaker.tell(stopped(0, 0, StopReason::Paused));
    assert!(frame(&player) < 4_000.0);
    while frame(&player) < 400.0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(10));
    speaker.calls();
    speaker.tell(AudioEvent::Room);
    assert_eq!(speaker.calls(), [Call::Flush, Call::Ready]);
    let at = frame(&player);
    assert!(at >= 480.0, "{at}");
    // Nor is what is from before the flush.
    speaker.tell(playing(0, 8_000, long_ago()));
    speaker.tell(stopped(0, 0, StopReason::Ended));
    assert_eq!(speaker.ask(0, 320), (Rendered::NotYet, vec![]));
    let (rendered, samples) = speaker.ask(1, 320);
    assert_eq!(rendered, Rendered::All);
    assert_eq!(samples, counted(at as u16, at as u16 + 320));
    // Its time is the sink's again.
    assert_eq!(frame(&player), at);
    let later = far_off();
    speaker.tell(playing(1, 80, later));
    assert_eq!(
        player.position(later),
        (at.floor() + 80.0) / f64::from(RATE)
    );
    has_been_heard(&speaker, 1);
    assert_eq!(frame(&player), at.floor() + 320.0);

    // It may be told again, and be paused then.
    speaker.tell(AudioEvent::NoRoom);
    speaker.calls();
    player.pause();
    assert_eq!(speaker.calls(), [Call::Close]);
    let at = frame(&player);
    assert_eq!(frame(&player), at);
    // The next sink is heard, or may be.
    player.play();
    assert_eq!(speaker.calls(), [Call::Flush, Call::Play]);
    let (rendered, samples) = speaker.ask(1, 320);
    assert_eq!(rendered, Rendered::All);
    assert_eq!(samples, counted(at as u16, at as u16 + 320));
    assert_eq!(frame(&player), at);
    has_been_heard(&speaker, 1);
    assert_eq!(frame(&player), at.floor() + 320.0);
}

#[test]
fn nobody_hears_it_and_it_waits_for_more_all_the_same() {
    let source = Slow::new(counting(RATE, 6_000), HEADER + 2 * 1_500);
    let (player, speaker, told) = player(source.clone());
    speaker.none.store(true, Ordering::Relaxed);
    player.play();
    told.until(Ready::Current);
    std::thread::sleep(Duration::from_millis(10));
    assert_eq!(frame(&player), 0.0);
    source.comes(HEADER + 2 * 3_000);
    assert_eq!(told.next(), PlayerEvent::Ready(Ready::Future));
    // It runs out, which is noticed whoever waits for the file.
    let at = loop {
        std::thread::sleep(Duration::from_millis(1));
        let at = frame(&player);
        let told = told.rest();
        if !told.is_empty() {
            assert_eq!(told, [PlayerEvent::Ready(Ready::Current)]);
            break at;
        }
    };
    assert!((1_600.0..=3_000.0).contains(&at), "{at}");
    std::thread::sleep(Duration::from_millis(300));
    let since = TimeTicks::now();
    source.comes(usize::MAX);
    // It goes on from there.
    assert_eq!(told.next(), PlayerEvent::Ready(Ready::Future));
    let position = frame(&player);
    let passed = TimeTicks::now().saturating_since(since).as_secs_f64();
    assert!(position <= at + passed * f64::from(RATE));
    told.until_ended();
    assert_eq!(frame(&player), 6_000.0);
}

#[test]
fn nobody_hears_it_nor_asks_and_it_runs_out_all_the_same() {
    let source = Slow::new(counting(RATE, 6_000), HEADER + 2 * 3_000);
    let (player, speaker, told) = player(source.clone());
    speaker.none.store(true, Ordering::Relaxed);
    player.play();
    told.until(Ready::Future);
    // Longer than what there is.
    std::thread::sleep(Duration::from_millis(400));
    source.comes(usize::MAX);
    assert_eq!(told.next(), PlayerEvent::Ready(Ready::Current));
    assert_eq!(told.next(), PlayerEvent::Ready(Ready::Future));
}

#[test]
fn nobody_hears_it_and_its_time_goes_on_as_it_waits_for_the_file() {
    // The file says it is longer.
    let mut bytes = counting(RATE, 60_000);
    bytes.truncate(HEADER + 2 * 15_500);
    let source = Slow::new(bytes, HEADER + 2 * 15_000);
    let (player, speaker, told) = player(source.clone());
    speaker.none.store(true, Ordering::Relaxed);
    player.play();
    told.until(Ready::Enough);
    let position = player.position(TimeTicks::now());
    let at = TimeTicks::now();
    std::thread::sleep(Duration::from_millis(50));
    source.comes(usize::MAX);
    told.until_event(PlayerEvent::Duration(15_500.0 / f64::from(RATE)));
    let now = TimeTicks::now();
    // Unless the computer was so busy that it has run out since.
    let passed = now.saturating_since(at).as_secs_f64().min(1.5);
    assert!(player.position(now) >= position + passed - 1e-9);
}

#[test]
fn the_volume_is_the_sinks() {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, 4_000)));
    told.until(Ready::Enough);
    player.set_volume(0.25);
    player.play();
    assert!(speaker.all_calls().contains(&Call::Volume(0.25)));
    player.set_volume(0.5);
    assert_eq!(speaker.all_calls(), [Call::Volume(0.5)]);
}

#[test]
fn a_file_that_breaks_off_is_an_error() {
    let source = Slow::new(counting(RATE, 60_000), HEADER + 2 * 4_000);
    let (player, speaker, told) = player(source.clone());
    player.play();
    told.until(Ready::Future);
    speaker.calls();
    source.fails(ReadError::Network);
    let error = Error::Read(ReadError::Network);
    told.until_event(PlayerEvent::Error(error));
    assert_eq!(speaker.calls(), [Call::Close]);
    player.pause();
    player.play();
    assert_eq!(speaker.calls(), []);
    assert!(told.has_none());
}

#[test]
fn what_it_has_no_way_to_play_is_an_error() {
    let too_slow = counting(1_000, 100);
    for bytes in [b"<!doctype html>".to_vec(), too_slow] {
        let (player, speaker, told) = player(Slow::whole(bytes));
        player.play();
        assert_eq!(told.next(), PlayerEvent::Error(Error::NotSupported));
        assert_eq!(speaker.calls(), []);
    }
}

#[test]
fn sound_that_is_missing_is_silence() {
    let mut bytes = data("no-xing.mp3").repeat(20);
    let whole = bytes.len();
    // All but the first frames and the last: 200 kB of nothing but headers.
    let mut at = 0;
    while let Some(next) = bytes[at + 4..]
        .windows(2)
        .position(|two| two == [0xff, 0xf3])
    {
        if (4_000..whole - 4_000).contains(&at) {
            bytes[at + 4..at + 21].fill(0xff);
        }
        at += 4 + next;
    }
    let (player, speaker, told) = player(Slow::whole(bytes));
    player.play();
    let (mut frames, mut silent) = (0, 0);
    loop {
        match speaker.ask_when_there(882) {
            (Rendered::Last, samples) => {
                frames += samples.len() / 2;
                break;
            }
            (_, samples) => {
                frames += samples.len() / 2;
                silent += usize::from(samples.iter().all(|sample| *sample == 0));
            }
        }
    }
    let expected = 20 * 10_368;
    assert_eq!(frames, expected);
    assert!(silent > expected / 882 / 2, "{silent}");
    drop(told);
}

/// Tells when it is let go of.
pub(crate) struct Kept(pub(crate) Arc<Slow>, pub(crate) std::sync::mpsc::Sender<()>);

impl DataSource for Kept {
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
        self.0.can_jump()
    }

    fn interrupt(&self, interrupted: bool) {
        self.0.interrupt(interrupted);
    }

    fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = self.1.send(());
    }
}

#[test]
fn dropped_it_lets_go_of_everything_whatever_it_does() {
    for (came, silent) in [(0, false), (HEADER + 6_000, false), (usize::MAX, true)] {
        let (dropped, drops) = std::sync::mpsc::channel();
        let source = Kept(Slow::new(counting(RATE, 60_000), came), dropped);
        let (player, speaker, told) = player(Arc::new(source));
        speaker.none.store(silent, Ordering::Relaxed);
        player.play();
        if came > 0 {
            told.until(Ready::Future);
        }
        speaker.calls();
        drop(player);
        if came > 0 && !silent {
            speaker.wait_for(Call::Close);
        }
        // The speaker here keeps what it was given.
        speaker.forget_sources();
        drops.recv().unwrap();
        // Nobody wants to know that it broke off.
        assert!(
            told.rest()
                .iter()
                .all(|event| !matches!(event, PlayerEvent::Error(_)))
        );
    }
}

#[test]
fn those_that_wait_for_a_thread_get_theirs_in_turn_those_that_play_first() {
    let threads = MediaThreads::new(1);
    let (order, turns) = std::sync::mpsc::channel();
    let turn = |number, frames| {
        let source = Slow::whole(counting(RATE, frames));
        let source = Turn(source, number, order.clone());
        player_of(Arc::new(source), &threads, Preload::Metadata)
    };
    let (rested, _rested_speaker, told) = turn(9, 60_000);
    told.until(Ready::Enough);
    at_rest(&threads);
    while turns.try_recv().is_ok() {}

    let blocked = Turn(Slow::new(counting(RATE, 100), 0), 8, order.clone());
    let blocked = player_of(Arc::new(blocked), &threads, Preload::Auto);
    assert_eq!(turns.recv(), Ok(8));
    let mut waiting: Vec<_> = (0..5).map(|number| turn(number, 100)).collect();
    waiting[3].0.play();
    rested.play();
    waiting[2].0.play();
    waiting.remove(1);
    assert!(turns.try_recv().is_err());
    let (blocked, _blocked_speaker, blocked_told) = blocked;
    drop(blocked);
    for (_, _, told) in &waiting {
        told.until(Ready::Enough);
    }
    at_rest(&threads);
    let mut told: Vec<_> = turns.try_iter().collect();
    told.dedup();
    assert_eq!(told, [3, 9, 2, 0, 4]);
    assert!(blocked_told.has_none());
}

#[test]
fn dropped_it_waits_for_no_thread() {
    let threads = MediaThreads::new(1);
    let (read, reads) = std::sync::mpsc::channel();
    let blocked = Turn(Slow::new(counting(RATE, 100), 0), 0, read);
    let _blocked = player_of(Arc::new(blocked), &threads, Preload::Auto);
    reads.recv().unwrap();
    for plays in [false, true] {
        let (dropped, drops) = std::sync::mpsc::channel();
        let source = Kept(Slow::whole(counting(RATE, 100)), dropped);
        let (player, _speaker, _told) = player_of(Arc::new(source), &threads, Preload::Auto);
        if plays {
            player.play();
        }
        drop(player);
        assert_eq!(drops.try_recv(), Ok(()));
    }
}

/// Tells whenever it is read.
struct Turn(Arc<Slow>, u32, std::sync::mpsc::Sender<u32>);

impl DataSource for Turn {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        self.2.send(self.1).unwrap();
        self.0.read(position, buffer)
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }

    fn can_jump(&self) -> Jumps {
        self.0.can_jump()
    }

    fn interrupt(&self, interrupted: bool) {
        self.0.interrupt(interrupted);
    }

    fn abort(&self) {
        self.0.abort();
    }
}
