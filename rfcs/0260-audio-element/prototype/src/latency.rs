//! A click every so often, recorded by the same machine's microphone: when
//! each was heard against when cpal said it would leave the speaker. The
//! difference is both sides' error, the speaker's and the microphone's, plus
//! the way through the air (3 ms a metre).

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, InputCallbackInfo, SampleFormat, SizedSample, Stream};

use crate::{name, open_output, secs, stream_clock_offset, stream_config};

const CLICK_SECONDS: f64 = 0.005;

/// What is looked at around each click, before and after it is said to be
/// heard.
const BEFORE: f64 = 0.1;
const AFTER: f64 = 0.4;

/// How long after a click is heard the microphone's callbacks still bring
/// what was heard around it.
const SETTLED: f64 = 0.65;

/// When the latest click is said to be heard (an `f64`'s bits).
static LATEST_CLICK: AtomicU64 = AtomicU64::new(f64::NEG_INFINITY.to_bits());

/// When the click to keep the recording around is said to be heard: the next,
/// known well before it is (a recording kept only from the callback that
/// plays it starts in the middle, and the start was taken for the click).
/// What the microphone hears away from it isn't kept: a long run would be a
/// recording of the room.
static KEPT_CLICK: AtomicU64 = AtomicU64::new(f64::NEG_INFINITY.to_bits());

/// A 2 to 8 kHz chirp, and the same a quarter turn on, so that how well a
/// recording matches doesn't depend on the phase it arrives with.
fn click(rate: f64) -> Vec<(f32, f32)> {
    let len = (CLICK_SECONDS * rate) as usize;
    (0..len)
        .map(|at| {
            let t = at as f64 / rate;
            let window = 0.5 - 0.5 * (TAU * at as f64 / len as f64).cos();
            let phase = TAU * (2000.0 * t + 6000.0 / CLICK_SECONDS * t * t / 2.0);
            ((phase.sin() * window) as f32, (phase.cos() * window) as f32)
        })
        .collect()
}

/// One callback's buffer: its first frame's index, and when that frame is at
/// the speaker or was at the microphone.
#[derive(Clone, Copy)]
pub struct Report {
    pub frame: u64,
    /// The time the callback ran, plus or minus cpal's delay.
    pub ours: f64,
    /// cpal's timestamp itself, on the stream's clock.
    cpal: f64,
    /// The time the callback ran.
    ran: f64,
}

pub struct Recorded {
    pub report: Report,
    pub samples: Vec<f32>,
}

/// `everything`: not only what is near a click.
pub fn open_input(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    recorded: mpsc::Sender<Recorded>,
    everything: bool,
) -> Result<Stream, cpal::Error> {
    fn typed<T: SizedSample>(
        device: &cpal::Device,
        config: &cpal::SupportedStreamConfig,
        recorded: mpsc::Sender<Recorded>,
        everything: bool,
    ) -> Result<Stream, cpal::Error>
    where
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels());
        let mut frame = 0;
        device.build_input_stream::<T, _, _>(
            stream_config(config),
            move |data: &[T], info: &InputCallbackInfo| {
                let ran = secs(Instant::now());
                let stamp = info.timestamp();
                let delay = stamp.callback.duration_since(stamp.capture).as_secs_f64();
                let at = ran - delay;
                let click = f64::from_bits(KEPT_CLICK.load(Ordering::Relaxed));
                let kept = everything || at > click - BEFORE - 0.05 && at < click + AFTER + 0.05;
                let samples: Vec<f32> = data
                    .chunks(channels)
                    .map(|frame| {
                        if kept {
                            <f32 as FromSample<T>>::from_sample_(frame[0])
                        } else {
                            0.0
                        }
                    })
                    .collect();
                let report = Report {
                    frame,
                    ours: at,
                    cpal: stamp.capture.as_nanos() as f64 / 1e9,
                    ran,
                };
                frame += samples.len() as u64;
                let _ = recorded.send(Recorded { report, samples });
            },
            |error| println!("input: {:?}: {error}", error.kind()),
            None,
        )
    }
    match config.sample_format() {
        SampleFormat::F32 => typed::<f32>(device, config, recorded, everything),
        SampleFormat::I16 => typed::<i16>(device, config, recorded, everything),
        SampleFormat::I24 => typed::<I24>(device, config, recorded, everything),
        SampleFormat::I32 => typed::<i32>(device, config, recorded, everything),
        other => panic!("the microphone's format is {other}, which this doesn't read"),
    }
}

/// The least-squares line through the points: `(at zero, slope)`.
fn line(points: impl Iterator<Item = (f64, f64)> + Clone) -> (f64, f64) {
    let n = points.clone().count() as f64;
    let (x, y) = points
        .clone()
        .fold((0.0, 0.0), |(sx, sy), (x, y)| (sx + x / n, sy + y / n));
    let (above, below) = points.fold((0.0, 0.0), |(above, below), (px, py)| {
        (above + (px - x) * (py - y), below + (px - x) * (px - x))
    });
    let slope = if below > 0.0 { above / below } else { 0.0 };
    (y - slope * x, slope)
}

/// The slope of a line that a few points far off don't move: the median of
/// the slopes between every two (Theil and Sen).
fn slope_without_outliers(points: &[(f64, f64)]) -> f64 {
    let slopes = sorted(points.iter().enumerate().flat_map(|(index, a)| {
        points[index + 1..]
            .iter()
            .map(|b| (b.1 - a.1) / (b.0 - a.0))
    }));
    if slopes.is_empty() {
        0.0
    } else {
        at(&slopes, 0.5)
    }
}

pub fn sorted(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values
}

pub fn at(sorted: &[f64], part: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

/// When `frame` is, by the callback it was in.
pub fn by_callback(
    reports: &[Report],
    rate: f64,
    frame: f64,
    time: impl Fn(&Report) -> f64,
) -> f64 {
    let next = reports.partition_point(|report| report.frame as f64 <= frame);
    let report = &reports[next.max(1) - 1];
    time(report) + (frame - report.frame as f64) / rate
}

/// How far each callback's time is from the line through them all.
fn steadiness(what: &str, reports: &[Report]) -> (f64, f64) {
    let points = reports
        .iter()
        .map(|report| (report.frame as f64, report.ours));
    let (zero, slope) = line(points.clone());
    let off = sorted(points.map(|(x, y)| (y - (zero + slope * x)).abs()));
    println!(
        "{what}: {} callbacks, {:.1} frames a second by the clock; a callback's time is off the \
         line by {:.2} ms (median), {:.2} (99%), {:.2} (most)",
        reports.len(),
        1.0 / slope,
        at(&off, 0.5) * 1e3,
        at(&off, 0.99) * 1e3,
        at(&off, 1.0) * 1e3,
    );
    (zero, slope)
}

/// Where in `samples` the click starts and how much it stands out.
fn find(samples: &[f32], click: &[(f32, f32)]) -> Option<(usize, f32)> {
    // Without the microphone's own offset from zero.
    let offset = samples.iter().sum::<f32>() / samples.len() as f32;
    let matches: Vec<f32> = samples
        .windows(click.len())
        .map(|window| {
            let (sin, cos) = window
                .iter()
                .map(|sample| sample - offset)
                .zip(click)
                .fold((0.0f32, 0.0f32), |(sin, cos), (sample, click)| {
                    (sin + sample * click.0, cos + sample * click.1)
                });
            sin.hypot(cos)
        })
        .collect();
    let most = matches.iter().copied().fold(0.0, f32::max);
    // The first that is half as good as the best: an echo can be louder.
    let mut start = matches.iter().position(|&value| value >= most / 2.0)?;
    while matches
        .get(start + 1)
        .is_some_and(|&next| next > matches[start])
    {
        start += 1;
    }
    let noise = at(&sorted(matches.iter().map(|&value| f64::from(value))), 0.5) as f32;
    (most > 0.0).then_some((start, most / noise.max(f32::MIN_POSITIVE)))
}

/// `late` plays each click that many seconds after when it is said to be: the
/// measurement has to show it. `input` and `output` are parts of the names of
/// what records and what plays, the defaults without them.
pub fn run(
    seconds: f64,
    every: f64,
    volume: f32,
    late: f64,
    say: bool,
    input: Option<&str>,
    output: Option<&str>,
) {
    let host = cpal::default_host();
    let speaker = match output {
        Some(part) => host
            .output_devices()
            .expect("the outputs")
            .find(|device| name(device).contains(part))
            .expect("an output of that name"),
        None => host.default_output_device().expect("an output device"),
    };
    let microphone = match input {
        Some(part) => host
            .input_devices()
            .expect("the inputs")
            .find(|device| name(device).contains(part))
            // WASAPI records what an output is given (loopback).
            .or_else(|| {
                host.output_devices()
                    .expect("the outputs")
                    .find(|device| cfg!(windows) && name(device).contains(part))
            })
            .expect("an input of that name"),
        None => host.default_input_device().expect("a microphone"),
    };
    let out_config = speaker.default_output_config().expect("a config");
    let in_config = microphone
        .default_input_config()
        .or_else(|_| microphone.default_output_config())
        .expect("a config");
    println!("host {:?}", host.id());
    println!("out: {} {out_config:?}", name(&speaker));
    println!("in:  {} {in_config:?}", name(&microphone));
    let out_rate = f64::from(out_config.sample_rate());
    let in_rate = f64::from(in_config.sample_rate());

    let (recorded_sender, recorded_receiver) = mpsc::channel();
    let input =
        open_input(&microphone, &in_config, recorded_sender, false).expect("the microphone opens");
    input.play().expect("the microphone starts");

    let (played, reports) = mpsc::channel();
    let sound = click(out_rate);
    let period = (every * out_rate) as u64;
    let late = (late * out_rate) as u64;
    let channels = usize::from(out_config.channels());
    let mut frame = 0u64;
    let output = open_output(
        &speaker,
        &out_config,
        move |data, info| {
            let ran = secs(Instant::now());
            let stamp = info.timestamp();
            let delay = stamp.playback.duration_since(stamp.callback).as_secs_f64();
            let _ = played.send(Report {
                frame,
                ours: ran + delay,
                cpal: stamp.playback.as_nanos() as f64 / 1e9,
                ran,
            });
            let frames = (data.len() / channels) as u64;
            let next = frame.next_multiple_of(period);
            if next >= period && next < frame + frames {
                let at = ran + delay + (next - frame) as f64 / out_rate;
                LATEST_CLICK.store(at.to_bits(), Ordering::Relaxed);
            }
            // The first click not yet settled, by the frame heard now.
            let heard_now = frame as f64 - delay * out_rate;
            let settled = (heard_now - SETTLED * out_rate).max(1.0) as u64;
            let kept = settled.next_multiple_of(period) as f64;
            let at = ran + (kept - heard_now) / out_rate;
            KEPT_CLICK.store(at.to_bits(), Ordering::Relaxed);
            for out in data.chunks_mut(channels) {
                // The first click is one period in, when both have settled.
                let sample = (frame >= period)
                    .then(|| sound.get((frame % period).checked_sub(late)? as usize))
                    .flatten()
                    .map_or(0.0, |click| click.0 * volume);
                out.fill(sample);
                frame += 1;
            }
        },
        |error| println!("output: {:?}: {error}", error.kind()),
    )
    .expect("the speaker opens");
    output.play().expect("the speaker starts");
    let (out_clock, in_clock) = (stream_clock_offset(&output), stream_clock_offset(&input));
    // Each click as `keys` takes a key: to check it against this.
    let (start, mut said, mut told) = (Instant::now(), f64::NEG_INFINITY, 0);
    while start.elapsed().as_secs_f64() < seconds {
        std::thread::sleep(Duration::from_millis(50));
        let click = f64::from_bits(LATEST_CLICK.load(Ordering::Relaxed));
        if say && click != said {
            said = click;
            println!("key {}", click - out_clock);
        }
        let minutes = (start.elapsed().as_secs() / 300) * 5;
        if minutes > told {
            told = minutes;
            println!("{minutes} minutes");
        }
    }
    let clocks_moved = (stream_clock_offset(&output) - out_clock)
        .abs()
        .max((stream_clock_offset(&input) - in_clock).abs());
    drop(output);
    std::thread::sleep(Duration::from_millis(500));
    drop(input);

    let played: Vec<Report> = reports.iter().collect();
    let (mut recordings, mut heard) = (Vec::new(), Vec::new());
    for recorded in recorded_receiver.iter() {
        recordings.push(recorded.report);
        heard.extend(recorded.samples);
    }
    if heard.iter().all(|&sample| sample == 0.0) {
        println!("the microphone gave only zeros: it isn't allowed, or is muted");
        return;
    }
    println!(
        "stream clocks moved against ours by {:.3} ms",
        clocks_moved * 1e3
    );
    let (out_zero, out_slope) = steadiness("out", &played);
    let (in_zero, in_slope) = steadiness("in ", &recordings);

    let delays = sorted(played.iter().map(|report| report.ours - report.ran));
    println!(
        "cpal's delay from the callback to the speaker: {:.2} ms (median), {:.2} to {:.2}",
        at(&delays, 0.5) * 1e3,
        delays[0] * 1e3,
        at(&delays, 1.0) * 1e3,
    );
    let ahead = sorted(
        played
            .iter()
            .map(|report| report.cpal + out_clock - report.ours),
    );
    println!(
        "cpal's own playback time less ours (now + delay): {:.2} ms (median), {:.2} to {:.2}",
        at(&ahead, 0.5) * 1e3,
        ahead[0] * 1e3,
        at(&ahead, 1.0) * 1e3,
    );

    let sound = click(in_rate);
    let end = played.last().map_or(0, |report| report.frame);
    let mut rows = Vec::new();
    let (mut missed, mut standing_out) = (0, Vec::new());
    for frame in (period..end).step_by(period as usize) {
        let frame = frame as f64;
        let said = out_zero + out_slope * frame;
        let from = ((said - BEFORE - in_zero) / in_slope).max(0.0) as usize;
        let to = (((said + AFTER - in_zero) / in_slope).max(0.0) as usize).min(heard.len());
        if to <= from + sound.len() {
            continue;
        }
        let found = find(&heard[from..to], &sound);
        standing_out.extend(found.map(|(_, stands_out)| f64::from(stands_out)));
        match found {
            Some((start, stands_out)) if stands_out > 10.0 => {
                let heard_frame = (from + start) as f64;
                let line_error = in_zero + in_slope * heard_frame - said;
                let raw_error = by_callback(&recordings, in_rate, heard_frame, |r| r.ours)
                    - by_callback(&played, out_rate, frame, |r| r.ours);
                let cpal_error = by_callback(&recordings, in_rate, heard_frame, |r| r.cpal)
                    + in_clock
                    - by_callback(&played, out_rate, frame, |r| r.cpal)
                    - out_clock;
                rows.push((said, line_error, raw_error, cpal_error));
            }
            _ => missed += 1,
        }
    }
    println!("{} clicks heard, {missed} missed", rows.len());
    if !standing_out.is_empty() {
        let standing_out = sorted(standing_out.into_iter());
        println!(
            "a click stands out of the noise {:.0} times (median), {:.0} to {:.0}; heard over 10",
            at(&standing_out, 0.5),
            standing_out[0],
            at(&standing_out, 1.0),
        );
    } else if missed > 0 {
        println!("the microphone gave one value all along: it is muted, or switched off");
    }
    if rows.is_empty() {
        return;
    }
    for (what, errors) in [
        (
            "now + delay, on the line ",
            sorted(rows.iter().map(|r| r.1)),
        ),
        (
            "now + delay, one callback",
            sorted(rows.iter().map(|r| r.2)),
        ),
        (
            "cpal's timestamps        ",
            sorted(rows.iter().map(|r| r.3)),
        ),
    ] {
        println!(
            "heard later than said, {what}: {:7.2} ms (median), middle 90% {:.2} to {:.2}, \
             all {:.2} to {:.2}",
            at(&errors, 0.5) * 1e3,
            at(&errors, 0.05) * 1e3,
            at(&errors, 0.95) * 1e3,
            errors[0] * 1e3,
            at(&errors, 1.0) * 1e3,
        );
    }
    // Something else in the room is taken for a click now and then. A jump
    // would be here too, but not alone.
    let middle = at(&sorted(rows.iter().map(|row| row.2)), 0.5);
    let off: Vec<String> = rows
        .iter()
        .filter(|row| (row.2 - middle).abs() > 0.01)
        .map(|row| {
            let (when, error) = (row.0 - rows[0].0, row.2 * 1e3);
            format!("{error:.1} ms at {when:.0} s")
        })
        .collect();
    println!("{} clicks over 10 ms off the median: {off:?}", off.len());
    let mut minutes: Vec<Vec<f64>> = Vec::new();
    for row in &rows {
        let minute = ((row.0 - rows[0].0) / 60.0) as usize;
        minutes.resize(minutes.len().max(minute + 1), Vec::new());
        minutes[minute].push(row.2);
    }
    let minutes: Vec<String> = minutes
        .into_iter()
        .filter(|minute| !minute.is_empty())
        .map(|minute| format!("{:.2}", at(&sorted(minute.into_iter()), 0.5) * 1e3))
        .collect();
    println!("the median of each minute, ms: {}", minutes.join(" "));
    // By the first five minutes and by it all: whether the short run would
    // have said the same.
    let whole = rows.last().unwrap().0 - rows[0].0;
    for seconds in [300.0, f64::INFINITY] {
        if seconds < f64::INFINITY && whole < seconds {
            continue;
        }
        let part: Vec<(f64, f64)> = rows
            .iter()
            .filter(|row| row.0 - rows[0].0 <= seconds)
            .map(|row| (row.0, row.2))
            .collect();
        let drift = slope_without_outliers(&part);
        println!(
            "drift over {:.0} s: {:.2} ms; at that pace, {:.2} ms in 30 minutes",
            whole.min(seconds),
            drift * whole.min(seconds) * 1e3,
            drift * 1800.0 * 1e3,
        );
    }
}
