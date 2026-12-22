//! The microphone's side alone (macOS): the sound of a key against when the
//! keyboard says it went down, no speaker in it. What is left of `latency`'s
//! difference after this is the speaker's.
//!
//! The keyboard says so some time after the key closes, how long isn't known,
//! and the key is heard when it hits the bottom, a little after it closes. The
//! first is likely the longer, so this is about the least the microphone is
//! late by, and what is left about the most the speaker is.

use std::io::BufRead;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::latency::{at, by_callback, open_input, sorted};
use crate::{secs, stream_clock_offset};

pub fn run() {
    let microphone = cpal::default_host()
        .default_input_device()
        .expect("a microphone");
    let config = microphone.default_input_config().expect("a config");
    let rate = f64::from(config.sample_rate());
    let (sender, receiver) = mpsc::channel();
    let input = open_input(&microphone, &config, sender, true).expect("the microphone opens");
    input.play().expect("the microphone starts");
    let clock = stream_clock_offset(&input);

    let mut keys = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line");
        let (what, value) = line.split_once(' ').expect("two words");
        let on_ours = value.parse::<f64>().expect("a number") + clock;
        match what {
            "now" => println!(
                "the keyboard's clock is ours to {:.2} ms (the pipe is in it)",
                (secs(Instant::now()) - on_ours) * 1e3
            ),
            _ => keys.push(on_ours),
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    drop(input);
    let (mut reports, mut heard) = (Vec::new(), Vec::new());
    for recorded in receiver.iter() {
        reports.push(recorded.report);
        heard.extend(recorded.samples);
    }

    let block = (rate / 2000.0) as usize;
    let (mut starts, mut peaks) = (Vec::new(), Vec::new());
    for key in keys {
        // The energy above a few kHz, half a millisecond at a time.
        let energy = |from: f64, to: f64| -> Vec<(f64, f32)> {
            let first = reports
                .partition_point(|report| report.ours <= from)
                .saturating_sub(1);
            let start = (reports[first].frame as f64 + (from - reports[first].ours) * rate).max(2.0)
                as usize;
            let blocks = ((to - from) * rate) as usize / block;
            (0..blocks)
                .map_while(|index| {
                    let frame = start + index * block;
                    let samples = heard.get(frame - 2..frame + block)?;
                    let sum: f32 = samples
                        .windows(3)
                        .map(|w| (w[2] - 2.0 * w[1] + w[0]).powi(2))
                        .sum();
                    Some((
                        by_callback(&reports, rate, frame as f64, |report| report.ours),
                        sum,
                    ))
                })
                .collect()
        };
        let quiet = sorted(
            energy(key - 0.2, key - 0.05)
                .iter()
                .map(|&(_, energy)| f64::from(energy)),
        );
        let sound = energy(key - 0.02, key + 0.12);
        let Some(&(peak_at, peak)) = sound.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            continue;
        };
        let noise = quiet.last().map_or(0.0, |_| at(&quiet, 0.99)) as f32;
        if peak < noise * 10.0 {
            println!("a key too quiet to tell, left out");
            continue;
        }
        let threshold = (noise * 4.0).max(peak * 0.1);
        let start = sound
            .iter()
            .find(|(_, energy)| *energy > threshold)
            .map_or(peak_at, |found| found.0);
        starts.push(start - key);
        peaks.push(peak_at - key);
    }
    println!("{} keys heard", starts.len());
    if starts.is_empty() {
        return;
    }
    for (what, values) in [("starts ", starts), ("loudest", peaks)] {
        let values = sorted(values.into_iter());
        println!(
            "after the keyboard's time stamp, {what}: {:6.1} ms (median), middle half {:.1} to \
             {:.1}, all {:.1} to {:.1}",
            at(&values, 0.5) * 1e3,
            at(&values, 0.25) * 1e3,
            at(&values, 0.75) * 1e3,
            values[0] * 1e3,
            at(&values, 1.0) * 1e3,
        );
    }
}
