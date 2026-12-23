//! A player at another speed. What it makes of the sound is tested with
//! `AudioRendererAlgorithm`: here, when it is heard, and how much of the file
//! that takes.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ipc::TimeTicks;
use media::{AudioEvent, MediaThreads, Player, PlayerEvent, Preload, Ready, Rendered};
use protocol::audio::StopReason;

use crate::files::counting;
use crate::player::{
    HEADER, RATE, at_rest, counted, far_off, frame, has_been_heard, player, player_of, playing,
    stopped,
};
use crate::player_seek::{ask_when_there, moment, until_sought};
use crate::speaker::{Call, Slow, Speaker, Told};

/// One of `frames` at `rate`, that plays and has as much as it wants.
fn at(rate: f64, preserves_pitch: bool, frames: u32) -> (Player, Arc<Speaker>, Told) {
    let (player, speaker, told) = player(Slow::whole(counting(RATE, frames)));
    player.set_playback_rate(rate, preserves_pitch);
    told.until(Ready::Enough);
    player.play();
    (player, speaker, told)
}

/// The file counts: resampled, it counts faster.
fn assert_counts(samples: &[i32], from: f64, rate: f64) {
    for (n, sample) in samples.iter().enumerate() {
        let expected = from + n as f64 * rate;
        let off = (f64::from(*sample) - expected).abs();
        assert!(off < 3.0, "{sample}, not {expected}");
    }
}

fn is_at(player: &Player, at: TimeTicks, frame: f64) {
    let position = player.position(at) * f64::from(RATE);
    assert!((position - frame).abs() < 0.01, "{position}, not {frame}");
}

fn after(at: TimeTicks, frames: u32) -> TimeTicks {
    let duration = Duration::from_secs(frames.into()) / RATE;
    at.checked_add(duration).unwrap()
}

/// So much shorter or longer; and its time goes by as fast.
#[test]
fn a_file_is_over_so_much_sooner() {
    for preserves_pitch in [true, false] {
        for rate in [0.5, 1.25, 2.0, 16.0] {
            let (player, speaker, told) = at(rate, preserves_pitch, 8_000);
            let (mut samples, mut rendered) = (Vec::new(), Rendered::All);
            while rendered == Rendered::All {
                let more;
                (rendered, more) = ask_when_there(&speaker, 0, 100);
                samples.extend(more);
            }
            assert_eq!(rendered, Rendered::Last);
            assert_eq!(samples.len(), (8_000.0 / rate) as usize);
            if !preserves_pitch {
                // The file's end is a step, that sounds a bit before it too.
                let most = samples.len() * 3 / 4;
                assert_counts(&samples[..most], 0.0, rate);
            }
            let start = far_off();
            speaker.tell(playing(0, 0, start));
            is_at(&player, start, 0.0);
            is_at(&player, after(start, 200), 200.0 * rate);
            is_at(&player, after(start, 400), 400.0 * rate);
            let at = after(start, samples.len() as u32);
            speaker.tell(AudioEvent::Stopped {
                flushes: 0,
                frame: samples.len() as u64,
                at,
                reason: StopReason::Ended,
            });
            while told.next() != (PlayerEvent::Ended { at }) {}
            is_at(&player, at, 8_000.0);
        }
    }
}

/// What its sink has by then is heard as it is.
#[test]
fn it_may_change_as_it_plays() {
    let (player, speaker, _told) = at(1.0, false, 30_000);
    assert_eq!(
        ask_when_there(&speaker, 0, 400),
        (Rendered::All, counted(0, 400))
    );
    player.set_playback_rate(2.0, false);
    let (_, samples) = ask_when_there(&speaker, 0, 400);
    assert_counts(&samples, 400.0, 2.0);
    player.set_playback_rate(0.5, false);
    let (_, samples) = ask_when_there(&speaker, 0, 400);
    assert_counts(&samples, 1_200.0, 0.5);

    let start = far_off();
    speaker.tell(playing(0, 0, start));
    is_at(&player, after(start, 300), 300.0);
    is_at(&player, after(start, 500), 600.0);
    // By the speed that is heard, though it turns out to be later.
    speaker.tell(playing(0, 600, after(start, 700)));
    is_at(&player, after(start, 600), 600.0);
    is_at(&player, after(start, 750), 900.0);
    is_at(&player, after(start, 1_000), 1_250.0);
    // And no further than what it gave.
    is_at(&player, after(start, 9_000), 1_400.0);
}

#[test]
fn paused_it_goes_on_from_what_was_heard() {
    for preserves_pitch in [true, false] {
        let (player, speaker, _told) = at(2.0, preserves_pitch, 30_000);
        ask_when_there(&speaker, 0, 1_000);
        speaker.tell(playing(0, 0, far_off()));
        player.pause();
        speaker.tell(stopped(0, 700, StopReason::Paused));
        // The page was told less.
        assert_eq!(frame(&player), 0.0);
        player.set_playback_rate(1.0, preserves_pitch);
        player.play();
        assert_eq!(
            ask_when_there(&speaker, 1, 100),
            (Rendered::All, counted(1_400, 1_500))
        );
        has_been_heard(&speaker, 1);
        assert_eq!(frame(&player), 1_500.0);
    }
}

#[test]
fn it_is_sent_elsewhere_at_its_speed() {
    let (player, speaker, told) = at(1.5, false, 30_000);
    ask_when_there(&speaker, 0, 333);
    player.seek(moment(20_000.0));
    until_sought(&told, 1, Ready::Enough);
    let (_, samples) = ask_when_there(&speaker, 1, 400);
    // The first few are of what isn't there any more, too.
    assert_counts(&samples[64..], 20_096.0, 1.5);
    let start = far_off();
    speaker.tell(playing(1, 0, start));
    is_at(&player, after(start, 200), 20_300.0);
}

/// Of what is decoded, no more is let go of than it still takes: it sounds the
/// same whether it was heard at once or hasn't been at all.
#[test]
fn what_it_still_takes_is_kept() {
    for (rate, preserves_pitch) in [(0.3, true), (1.4, true), (0.3, false), (1.4, false)] {
        let of = |is_heard: bool| {
            let (_player, speaker, _told) = at(rate, preserves_pitch, 60_000);
            let mut all = Vec::new();
            for _ in 0..100 {
                all.extend(ask_when_there(&speaker, 0, 400).1);
                if is_heard {
                    has_been_heard(&speaker, 0);
                }
            }
            all
        };
        assert!(of(true) == of(false), "{rate} {preserves_pitch}");
    }
}

/// As long as it is heard: that is more of the file if it plays faster.
#[test]
fn it_waits_for_as_much_as_it_plays() {
    // How many frames it takes for it to sound, and for it to be enough.
    for (rate, start, enough) in [
        (0.5, 1_600, 4_000),
        (1.0, 1_600, 4_000),
        (2.0, 3_200, 8_000),
        (16.0, 6_400, 16_000),
    ] {
        for (ready, frames) in [(Ready::Future, start), (Ready::Enough, enough)] {
            // They are decoded this many at a time.
            for (came, is_ready) in [(frames - 1, false), (frames + 1_152, true)] {
                let source = Slow::new(counting(RATE, 60_000), 0);
                let (player, speaker, told) = player(source.clone());
                player.set_playback_rate(rate, false);
                source.comes(HEADER + came * 2);
                if is_ready {
                    told.until(ready);
                } else {
                    source.until_waited_for();
                    let is_it = |event: &PlayerEvent| *event == PlayerEvent::Ready(ready);
                    assert!(!told.rest().iter().any(is_it), "{rate} {ready:?}");
                }
                if ready == Ready::Future {
                    player.play();
                    let is_there = speaker.ask(0, 100).0 == Rendered::All;
                    assert_eq!(is_there, is_ready, "{rate}");
                }
            }
        }
    }
}

/// With what it has by then it may go on at once if it gets slower.
#[test]
fn slower_it_may_have_enough() {
    let source = Slow::new(counting(RATE, 60_000), 0);
    let (player, speaker, told) = player(source.clone());
    player.set_playback_rate(4.0, false);
    source.comes(HEADER + 3_000 * 2);
    told.until(Ready::Current);
    source.until_waited_for();
    player.play();
    assert_eq!(speaker.ask(0, 100).0, Rendered::NotYet);
    speaker.calls();
    player.set_playback_rate(1.0, false);
    assert_eq!(speaker.calls(), [Call::Ready]);
    told.until(Ready::Future);
    assert_eq!(speaker.ask(0, 100), (Rendered::All, counted(0, 100)));
}

/// It starts again as much sooner, and when is told by the time it is heard.
#[test]
fn it_starts_again_by_its_speed() {
    for preserves_pitch in [true, false] {
        let (player, speaker, told) = player(Slow::whole(counting(RATE, 3_000)));
        player.set_loop(true);
        player.set_playback_rate(2.0, preserves_pitch);
        told.until(Ready::Enough);
        player.play();
        assert_eq!(ask_when_there(&speaker, 0, 1_400).0, Rendered::All);
        let start = far_off();
        speaker.tell(playing(0, 0, start));
        assert!(told.has_none());
        assert_eq!(ask_when_there(&speaker, 0, 400).0, Rendered::All);
        let PlayerEvent::StartsAgain { at } = told.next() else {
            panic!("it isn't told");
        };
        let off = at.saturating_since(after(start, 1_500));
        assert!(
            at >= after(start, 1_500) && off <= Duration::from_micros(250),
            "{off:?}"
        );
        has_been_heard(&speaker, 0);
        assert_eq!(player.rounds(TimeTicks::now()), 1);
        assert!((frame(&player) - 600.0).abs() < 0.01);
    }
}

/// Its time goes by as fast.
#[test]
fn nobody_hears_it_at_its_speed() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 8_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    speaker.none.store(true, Ordering::Relaxed);
    player.set_playback_rate(4.0, true);
    told.until(Ready::Enough);
    let start = TimeTicks::now();
    player.play();
    let took = told.until_ended().saturating_since(start);
    assert!(took >= Duration::from_millis(250), "{took:?}");
    assert!(took < Duration::from_millis(900), "{took:?}");
}

/// Its thread sleeps until the end, which is sooner now.
#[test]
fn nobody_hears_it_and_it_gets_faster() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 60_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    speaker.none.store(true, Ordering::Relaxed);
    // At this speed it would take two minutes.
    player.set_playback_rate(0.0625, true);
    told.until(Ready::Enough);
    player.seek(moment(52_000.0));
    until_sought(&told, 1, Ready::Enough);
    player.play();
    // For 50 ms: by then its thread sleeps.
    while frame(&player) < 52_025.0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let start = TimeTicks::now();
    let from = frame(&player);
    assert!(from < 56_000.0, "{from}");
    player.set_playback_rate(16.0, true);
    assert!(frame(&player) >= from);
    let took = told.until_ended().saturating_since(start);
    assert!(took < Duration::from_secs(8), "{took:?}");
}

/// Until then its time went by as it was.
#[test]
fn nobody_hears_it_and_it_gets_slower() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 60_000));
    let (player, speaker, told) = player_of(source, &threads, Preload::Auto);
    speaker.none.store(true, Ordering::Relaxed);
    player.set_playback_rate(4.0, true);
    told.until(Ready::Enough);
    player.play();
    std::thread::sleep(Duration::from_millis(50));
    player.set_playback_rate(0.0625, true);
    let position = frame(&player);
    assert!(position >= 1_600.0, "{position}");
}

/// Paused, it has more of it decoded at once if it is to be faster.
#[test]
fn faster_it_wants_more() {
    let threads = MediaThreads::new(1);
    let source = Slow::whole(counting(RATE, 60_000));
    let (player, _speaker, told) = player_of(source.clone(), &threads, Preload::Auto);
    told.until(Ready::Enough);
    at_rest(&threads);
    let before = source.read_to();
    assert!(before < 20_000, "{before}");
    player.set_playback_rate(4.0, true);
    at_rest(&threads);
    assert!(source.read_to() >= 32_000);
}

/// And goes on with its sound where it is by then.
#[test]
fn it_is_heard_again_at_its_speed() {
    let (player, speaker, _told) = at(2.0, false, 60_000);
    ask_when_there(&speaker, 0, 500);
    has_been_heard(&speaker, 0);
    speaker.tell(AudioEvent::NoRoom);
    std::thread::sleep(Duration::from_millis(30));
    // As fast, from where it was.
    let position = frame(&player);
    assert!(position >= 1_480.0, "{position}");
    speaker.calls();
    speaker.tell(AudioEvent::Room);
    let heard = frame(&player);
    let (_, samples) = ask_when_there(&speaker, 1, 400);
    assert_counts(&samples, heard.floor(), 2.0);
    let start = far_off();
    speaker.tell(playing(1, 0, start));
    is_at(&player, after(start, 200), heard.floor() + 400.0);
}
