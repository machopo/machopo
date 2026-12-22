//! Whether cpal can be what sound goes out through (RFC 0260's stage 1).
//! `devices`, `latency`, `keys` and `play`: see README.md.

mod keys;
mod latency;
mod play;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, Error, FromSample, I24, OutputCallbackInfo, SampleFormat, SizedSample,
    Stream, StreamConfig, SupportedStreamConfig,
};

/// Seconds since the program started, on the clock machopo's `TimeTicks`
/// would be on.
pub fn secs(at: Instant) -> f64 {
    at.duration_since(epoch()).as_secs_f64()
}

pub fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// `--buffer`'s frames a callback, 0 for what the system has.
static BUFFER: AtomicU32 = AtomicU32::new(0);

/// `config` with `--buffer`. PulseAudio's own default is 2 seconds; on macOS
/// this would change the device's, for every program.
pub fn stream_config(config: &SupportedStreamConfig) -> StreamConfig {
    let mut config = config.config();
    match BUFFER.load(Ordering::Relaxed) {
        0 => {}
        frames => config.buffer_size = BufferSize::Fixed(frames),
    }
    config
}

/// What a stream's own clock reads at the program's start, so its timestamps
/// can be put on the program's clock. Each platform's stream has a clock of
/// its own (host time, QPC, or since the stream was made).
pub fn stream_clock_offset(stream: &Stream) -> f64 {
    let (mut best, mut offset) = (f64::MAX, 0.0);
    for _ in 0..50 {
        let before = secs(Instant::now());
        let stream_now = stream.now().as_nanos() as f64 / 1e9;
        let after = secs(Instant::now());
        if after - before < best {
            best = after - before;
            offset = (before + after) / 2.0 - stream_now;
        }
    }
    offset
}

/// Opens `device` as it is now set (never another rate or format: on macOS
/// that would change the hardware's), filling interleaved `f32`.
pub fn open_output(
    device: &Device,
    config: &SupportedStreamConfig,
    fill: impl FnMut(&mut [f32], &OutputCallbackInfo) + Send + 'static,
    error: impl FnMut(Error) + Send + 'static,
) -> Result<Stream, Error> {
    fn typed<T: SizedSample + FromSample<f32>>(
        device: &Device,
        config: &SupportedStreamConfig,
        mut fill: impl FnMut(&mut [f32], &OutputCallbackInfo) + Send + 'static,
        error: impl FnMut(Error) + Send + 'static,
    ) -> Result<Stream, Error> {
        let mut scratch = Vec::new();
        device.build_output_stream::<T, _, _>(
            stream_config(config),
            move |data, info| {
                scratch.clear();
                scratch.resize(data.len(), 0.0);
                fill(&mut scratch, info);
                for (out, sample) in data.iter_mut().zip(&scratch) {
                    *out = T::from_sample(*sample);
                }
            },
            error,
            None,
        )
    }
    match config.sample_format() {
        SampleFormat::F32 => typed::<f32>(device, config, fill, error),
        SampleFormat::I16 => typed::<i16>(device, config, fill, error),
        SampleFormat::I24 => typed::<I24>(device, config, fill, error),
        SampleFormat::I32 => typed::<i32>(device, config, fill, error),
        other => panic!("the device's format is {other}, which this doesn't write"),
    }
}

pub fn name(device: &Device) -> String {
    device
        .description()
        .map_or_else(|error| format!("? ({error})"), |d| d.name().to_owned())
}

fn devices() {
    println!("hosts: {:?}", cpal::available_hosts());
    let host = cpal::default_host();
    println!("default host: {:?}", host.id());
    for (what, device) in [
        ("output", host.default_output_device()),
        ("input", host.default_input_device()),
    ] {
        let Some(device) = device else {
            println!("default {what}: none");
            continue;
        };
        let config = if what == "output" {
            device.default_output_config()
        } else {
            device.default_input_config()
        };
        println!("default {what}: {} {config:?}", name(&device));
    }
}

/// `--name value` as a number.
fn option(args: &[String], name: &str, default: f64) -> f64 {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|at| args.get(at + 1))
        .map_or(default, |value| value.parse().expect("a number"))
}

/// `--name value` as it is written.
fn text<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == name)?;
    args.get(at + 1).map(String::as_str)
}

fn main() {
    epoch();
    let args: Vec<String> = std::env::args().skip(1).collect();
    BUFFER.store(option(&args, "--buffer", 0.0) as u32, Ordering::Relaxed);
    match args.first().map(String::as_str) {
        Some("devices") => devices(),
        Some("latency") => latency::run(
            option(&args, "--seconds", 60.0),
            option(&args, "--every", 1.0),
            option(&args, "--volume", 0.5) as f32,
            option(&args, "--late-ms", 0.0) / 1e3,
            args.iter().any(|arg| arg == "--say"),
            text(&args, "--input"),
            text(&args, "--output"),
        ),
        Some("keys") => keys::run(),
        Some("play") => play::run(
            option(&args, "--seconds", 60.0),
            option(&args, "--volume", 0.05) as f32,
            args.iter().any(|arg| arg == "--keep"),
        ),
        _ => {
            eprintln!(
                "usage: cpal-prototype devices\n       \
                 cpal-prototype keys\n       \
                 cpal-prototype latency [--seconds 60] [--every 1] [--volume 0.5] [--late-ms 0] [--input NAME] [--output NAME]\n       \
                 cpal-prototype play [--seconds 60] [--volume 0.05] [--keep]\n\
                 all: [--buffer FRAMES], else as the system has it (on Linux 2 seconds)"
            );
            std::process::exit(2);
        }
    }
}
