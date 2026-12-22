//! A quiet tone, and a line a second about how it goes: for changing the
//! default device, unplugging it, sleeping, and other programs playing at the
//! same time. Reopens the default device when the stream is over.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Error, ErrorKind, Stream};

use crate::{name, open_output, secs};

#[derive(Default)]
struct Second {
    callbacks: u32,
    frames: u64,
    last: Option<Instant>,
    longest_gap: Duration,
    delay: Option<(f64, f64)>,
}

fn open(
    host: &cpal::Host,
    volume: f32,
    stats: &Arc<Mutex<Second>>,
    errors: &mpsc::Sender<Error>,
) -> Result<Stream, String> {
    let device = host.default_output_device().ok_or("no output device")?;
    let config = device
        .default_output_config()
        .map_err(|error| error.to_string())?;
    println!("opening {} as {config:?}", name(&device));
    let channels = usize::from(config.channels());
    let step = 440.0 * std::f32::consts::TAU / config.sample_rate() as f32;
    let mut phase = 0.0f32;
    let stats = stats.clone();
    let errors = errors.clone();
    let stream = open_output(
        &device,
        &config,
        move |data, info| {
            let now = Instant::now();
            for frame in data.chunks_mut(channels) {
                frame.fill(phase.sin() * volume);
                phase = (phase + step) % std::f32::consts::TAU;
            }
            let stamp = info.timestamp();
            let delay = stamp.playback.duration_since(stamp.callback).as_secs_f64();
            let mut stats = stats.lock().unwrap();
            stats.callbacks += 1;
            stats.frames += (data.len() / channels) as u64;
            if let Some(last) = stats.last.replace(now) {
                stats.longest_gap = stats.longest_gap.max(now - last);
            }
            let (low, high) = stats.delay.unwrap_or((delay, delay));
            stats.delay = Some((low.min(delay), high.max(delay)));
        },
        move |error| {
            let _ = errors.send(error);
        },
    )
    .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    Ok(stream)
}

/// `keep` doesn't reopen the stream for `StreamInvalidated`, which is what cpal
/// says on Windows when the default device changes: whether the system moves
/// the stream itself.
pub fn run(seconds: f64, volume: f32, keep: bool) {
    let stats = Arc::new(Mutex::new(Second::default()));
    let (errors, error) = mpsc::channel();
    // One for the whole run: on PulseAudio each is a connection that stays
    // open after it is dropped, and the server takes 64 from all programs.
    let mut host = cpal::default_host();
    let mut stream = open(&host, volume, &stats, &errors)
        .map_err(|error| println!("can't open: {error}"))
        .ok();
    while secs(Instant::now()) < seconds {
        std::thread::sleep(Duration::from_secs(1));
        let at = secs(Instant::now());
        // The wall clock shows a sleep; the monotonic one may leave it out.
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() % 86_400);
        for error in error.try_iter() {
            println!("{at:7.1} {:?}: {error}", error.kind());
            let kept = keep && error.kind() == ErrorKind::StreamInvalidated;
            if !kept
                && !matches!(
                    error.kind(),
                    ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied
                )
            {
                stream = None;
            }
        }
        if stream.is_none() {
            // PulseAudio's connection can be what was lost.
            host = cpal::default_host();
            stream = open(&host, volume, &stats, &errors)
                .map_err(|error| println!("{at:7.1} can't open: {error}"))
                .ok();
        }
        let default = host
            .default_output_device()
            .map_or("none".to_owned(), |device| {
                let rate = device
                    .default_output_config()
                    .map_or(0, |config| config.sample_rate());
                format!("{} {rate} Hz", name(&device))
            });
        // Not held while asking Core Audio anything: it waits for the callback,
        // which waits for this lock.
        let stats = {
            let mut stats = stats.lock().unwrap();
            let last = stats.last;
            std::mem::replace(
                &mut *stats,
                Second {
                    last,
                    ..Second::default()
                },
            )
        };
        let (low, high) = stats.delay.unwrap_or_default();
        println!(
            "{at:7.1} utc {:02}:{:02}:{:02}  {:4} callbacks {:6} frames  longest gap {:6.1} ms  \
             delay {:.1}..{:.1} ms  default: {default}{}",
            wall / 3600,
            wall / 60 % 60,
            wall % 60,
            stats.callbacks,
            stats.frames,
            stats.longest_gap.as_secs_f64() * 1e3,
            low * 1e3,
            high * 1e3,
            if stats.callbacks == 0 { "  SILENT" } else { "" },
        );
    }
}
