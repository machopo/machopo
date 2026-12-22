//! A quiet tone on the system's output, played as a renderer's is, and what
//! becomes of it as it does: for changing the default device, unplugging it
//! and sleeping, which no test can do.
//!
//! `cargo run -p audio --example play -- [seconds] [volume]`

use std::f64::consts::TAU;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use audio::{AudioOutputDevice, ClientId, CpalAudioManager};
use base::budget::Budget;
use ipc::TimeTicks;
use protocol::BoundedBigBuffer;
use protocol::audio::{AudioClientEvent, AudioFormat, AudioHostRequest, AudioStreamId};

/// Not a device's, so that it is resampled.
const FORMAT: AudioFormat = AudioFormat {
    sample_rate: 44_100,
    channels: 2,
};
const STREAM: AudioStreamId = AudioStreamId(1);

/// How far `at` is after `other`, or before it, in milliseconds.
fn ms_after(at: TimeTicks, other: TimeTicks) -> f64 {
    (at.as_secs_f64() - other.as_secs_f64()) * 1e3
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("audio=debug")
        .init();
    let mut numbers = std::env::args()
        .skip(1)
        .map(|arg| arg.parse::<f64>().expect("a number"));
    let seconds = numbers.next().unwrap_or(10.0);
    let volume = numbers.next().unwrap_or(0.05);

    let (tell, told) = mpsc::sync_channel(256);
    let output = AudioOutputDevice::new(Box::<CpalAudioManager>::default(), move |_, event| {
        // It is over.
        let _ = tell.send(event);
    })
    .expect("a thread");
    let playing = Arc::new(Budget::new(audio::MAX_PLAYING_OF_CLIENT));
    let client = output.add_client(ClientId(1), playing);
    let request = |request| client.request(request).expect("a good request");
    request(AudioHostRequest::Open {
        stream: STREAM,
        format: FORMAT,
    });
    request(AudioHostRequest::Play { stream: STREAM });

    let start = TimeTicks::now();
    let mut frames = 0u32;
    let mut asks = 0u32;
    // Where the sound is: a frame, and when it is heard.
    let mut playing: Option<(u64, TimeTicks)> = None;
    let mut next_line = 1.0;
    while TimeTicks::now().saturating_since(start).as_secs_f64() < seconds {
        match told.recv_timeout(Duration::from_millis(50)) {
            Ok(AudioClientEvent::Ask {
                piece,
                frames: asked,
                ..
            }) => {
                asks = asks.saturating_add(1);
                let end = frames.saturating_add(asked);
                let samples: Vec<u8> = (frames..end)
                    .flat_map(|frame| {
                        let turns = f64::from(frame) * 440.0 / f64::from(FORMAT.sample_rate);
                        #[expect(clippy::cast_possible_truncation, reason = "a sample is an `f32`")]
                        let sample = ((turns.fract() * TAU).sin() * volume) as f32;
                        [sample.to_le_bytes(); 2].concat()
                    })
                    .collect();
                frames = end;
                request(AudioHostRequest::Data {
                    stream: STREAM,
                    piece,
                    samples: BoundedBigBuffer::try_new(samples).expect("as many as asked"),
                    last: false,
                });
            }
            Ok(AudioClientEvent::Playing { frame, at, .. }) => {
                let ahead = ms_after(at, TimeTicks::now());
                if let Some((before, then)) = playing {
                    let passed =
                        frame.saturating_sub(before) as f64 / f64::from(FORMAT.sample_rate) * 1e3;
                    let off = ms_after(at, then) - passed;
                    println!("  frame {frame} heard in {ahead:.1} ms: {off:+.1} ms from expected");
                } else {
                    println!("  frame {frame} heard in {ahead:.1} ms");
                }
                playing = Some((frame, at));
            }
            Ok(event) => {
                println!("  {event:?}");
                playing = None;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("the thread that mixes ended"),
        }
        let now = TimeTicks::now().saturating_since(start).as_secs_f64();
        if now >= next_line {
            // The time of day shows a sleep; the other clock may leave it out.
            let day = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() % 86_400);
            println!(
                "{now:6.1} s, utc {:02}:{:02}:{:02}: asked for {asks} pieces, {:.1} s of sound",
                day / 3_600,
                day / 60 % 60,
                day % 60,
                f64::from(frames) / f64::from(FORMAT.sample_rate),
            );
            asks = 0;
            next_line = now.floor() + 1.0;
        }
    }
    request(AudioHostRequest::Pause { stream: STREAM });
    while let Ok(event) = told.recv_timeout(Duration::from_millis(200)) {
        println!("  {event:?}");
    }
}
