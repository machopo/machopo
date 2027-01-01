//! The system's output, by cpal: Core Audio, WASAPI, and on Linux PulseAudio
//! (or PipeWire's of the same protocol) or ALSA.

use std::convert::Infallible;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use base::memory::{self, Part};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, I24, OutputCallbackInfo, SampleFormat,
    SizedSample, SupportedBufferSize, SupportedStreamConfig,
};
use ipc::TimeTicks;

use crate::StereoFrame;
use crate::device::{AudioDevice, AudioManager};
use crate::ring::{RingReader, RingWriter, ring};

/// How long a device may take to open, where cpal can give it up.
const OPENING: Duration = Duration::from_secs(2);

/// How often it is seen whether the system's default is another device now,
/// where the one that was is opened by itself ([`default_output`]).
const FOLLOW: Duration = Duration::from_secs(1);

/// Opens the system's default output.
#[derive(Default)]
pub struct CpalAudioManager {
    /// The connection to Linux's sound server, whose devices the others are
    /// on: kept, as it stays open after it is dropped, and the server has a
    /// limited number for all programs.
    host: Option<cpal::Host>,
    /// There was such a server. When it is gone it comes back, and until then
    /// there is no output: ALSA's may be the hardware itself, which the
    /// server couldn't have then.
    server: Option<cpal::HostId>,
    /// There was none the last time.
    failed: bool,
}

impl CpalAudioManager {
    fn connect(&mut self) -> Result<cpal::Host, cpal::Error> {
        if let Some(server) = self.server {
            return cpal::host_from_id(server);
        }
        let host = cpal::default_host();
        if host.id().name() == "PulseAudio" {
            self.server = Some(host.id());
        }
        Ok(host)
    }

    fn open(&mut self, now: TimeTicks) -> Result<CpalDevice, cpal::Error> {
        let host = match self.host.take() {
            Some(host) => host,
            None => self.connect()?,
        };
        let opened = open_default(&host, now);
        if self.server.is_some() {
            self.host = Some(host);
        }
        opened
    }

    /// Whether the server is gone, and not only a device: both are none to
    /// `default_output_device`.
    fn is_disconnected(&self) -> bool {
        self.host
            .as_ref()
            .is_some_and(|host| host.output_devices().is_err())
    }
}

fn open_default(host: &cpal::Host, now: TimeTicks) -> Result<CpalDevice, cpal::Error> {
    let (device, follows) = default_output(host)?;
    // Always what the device is set to: on macOS another rate or format would
    // change the device's, for every program.
    let config = device.default_output_config()?;
    let opened = CpalDevice::open(&device, &config, follows, now)?;
    tracing::info!(host = host.id().name(), %device, ?config, "opened the output");
    Ok(opened)
}

/// The device that is the default now, and which it is where a stream on it
/// isn't told that the default has become another: on Windows.
///
/// There cpal has one that stands for the default, whichever it is, and tells
/// its streams. That can't be opened again once a device was unplugged: told
/// of it, cpal makes the thread it is told on a single-threaded apartment
/// (`current_default_endpoint`), and that is one of the system's pool, which
/// opening the default needs in the other kind. It fails from then on, for as
/// long as the process runs. So the device is opened by itself here, by which
/// cpal isn't told of any.
fn default_output(host: &cpal::Host) -> Result<(cpal::Device, Option<DeviceId>), cpal::Error> {
    let default = host
        .default_output_device()
        .ok_or(ErrorKind::DeviceNotAvailable)?;
    if !cfg!(windows) {
        return Ok((default, None));
    }
    let id = default.id()?;
    let device = host
        .device_by_id(&id)
        .ok_or(ErrorKind::DeviceNotAvailable)?;
    Ok((device, Some(id)))
}

/// Which device is the default now.
fn default_output_id() -> Option<DeviceId> {
    cpal::default_host().default_output_device()?.id().ok()
}

/// Asks for the `default` each time `every` has passed, and says so once it
/// isn't `id` any more (Chromium's `AudioDeviceListenerWin`, which the system
/// tells), until what this returns is dropped.
// On a thread of its own, of the usual priority: the system takes some
// milliseconds to answer, and more when the machine is busy, which the thread
// that mixes can't wait for.
fn follow<Id: PartialEq + Send + 'static>(
    id: Id,
    every: Duration,
    mut default: impl FnMut() -> Option<Id> + Send + 'static,
    changed: impl FnOnce() + Send + 'static,
) -> io::Result<mpsc::SyncSender<Infallible>> {
    let (open, closed) = mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("AudioDeviceListener".into())
        .spawn(move || {
            let _part = memory::part(Part::Media);
            while closed.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
                if default().as_ref() != Some(&id) {
                    changed();
                    return;
                }
            }
        })?;
    Ok(open)
}

impl AudioManager for CpalAudioManager {
    fn open_output(&mut self, now: TimeTicks) -> Option<Box<dyn AudioDevice>> {
        let mut opened = self.open(now);
        if opened.is_err() && self.is_disconnected() {
            self.host = None;
            opened = self.open(now);
        }
        match opened {
            Ok(device) => {
                self.failed = false;
                Some(Box::new(device))
            }
            Err(error) => {
                // It is tried again each second.
                if std::mem::replace(&mut self.failed, true) {
                    tracing::debug!(%error, "still can't open the output");
                } else {
                    tracing::warn!(%error, "can't open the output");
                }
                None
            }
        }
    }
}

struct CpalDevice {
    ring: RingWriter,
    /// Plays until it is dropped.
    _stream: cpal::Stream,
    /// Sees whether the default is another now, until it is dropped.
    _follows: Option<mpsc::SyncSender<Infallible>>,
}

impl CpalDevice {
    fn open(
        device: &cpal::Device,
        config: &SupportedStreamConfig,
        follows: Option<DeviceId>,
        now: TimeTicks,
    ) -> Result<Self, cpal::Error> {
        let (writer, reader) = ring(config.sample_rate(), now);
        let lose = reader.loser();
        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(device, config, reader),
            SampleFormat::I16 => build::<i16>(device, config, reader),
            SampleFormat::I24 => build::<I24>(device, config, reader),
            SampleFormat::I32 => build::<i32>(device, config, reader),
            // No system mixes in another.
            _ => Err(ErrorKind::UnsupportedConfig.into()),
        }?;
        stream.play()?;
        writer.started(TimeTicks::now());
        let follows = follows.and_then(|id| {
            follow(id, FOLLOW, default_output_id, move || {
                tracing::info!("the default output is another now");
                lose();
            })
            .inspect_err(|error| tracing::warn!(%error, "the default output isn't followed"))
            .ok()
        });
        Ok(Self {
            ring: writer,
            _stream: stream,
            _follows: follows,
        })
    }
}

fn build<Sample: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    mut ring: RingReader,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = usize::from(config.channels());
    let lose = ring.loser();
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size(config);
    device.build_output_stream::<Sample, _, _>(
        stream_config,
        move |samples: &mut [Sample], info: &OutputCallbackInfo| {
            // The stream's own times are by another clock on each system; how
            // far apart they are is by any.
            let time = info.timestamp();
            let delay = time.playback.duration_since(time.callback);
            let mut frames = samples.chunks_exact_mut(channels.max(1));
            ring.call(TimeTicks::now(), delay, frames.len(), |frame| {
                if let Some(samples) = frames.next() {
                    put(frame, samples);
                }
            });
        },
        move |error| match error.kind() {
            // It goes on, on the new device in the first case.
            ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                tracing::debug!(%error, "the output");
            }
            _ => {
                tracing::info!(%error, "lost the output");
                lose();
            }
        },
        Some(OPENING),
    )
}

/// How much the system asks for at once: what it does by itself, but on
/// Linux about 10 ms, as PulseAudio's own is seconds.
fn buffer_size(config: &SupportedStreamConfig) -> BufferSize {
    if !cfg!(target_os = "linux") {
        return BufferSize::Default;
    }
    match *config.buffer_size() {
        SupportedBufferSize::Range { min, max } => {
            let frames = (config.sample_rate() / 100).next_power_of_two();
            BufferSize::Fixed(frames.max(min).min(max))
        }
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

/// A frame as the device's channels have it: the first two are the left and
/// the right, and one alone has both.
fn put<Sample: SizedSample + FromSample<f32>>(frame: StereoFrame, samples: &mut [Sample]) {
    let [left, right] = frame;
    match samples {
        [middle] => *middle = Sample::from_sample((left + right) / 2.0),
        [first, second, others @ ..] => {
            *first = Sample::from_sample(left);
            *second = Sample::from_sample(right);
            others.fill(Sample::from_sample(0.0));
        }
        [] => {}
    }
}

impl AudioDevice for CpalDevice {
    fn sample_rate(&self) -> u32 {
        self.ring.sample_rate()
    }

    fn is_lost(&self, now: TimeTicks) -> bool {
        self.ring.is_lost(now)
    }

    fn room(&mut self, now: TimeTicks) -> usize {
        self.ring.room(now)
    }

    fn next_heard(&self) -> TimeTicks {
        self.ring.next_heard()
    }

    fn write(&mut self, frames: &[StereoFrame]) {
        self.ring.write(frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_put_in_the_devices_channels() {
        let frame = [0.5, -1.0];
        let mut one = [9.0f32];
        put(frame, &mut one);
        assert_eq!(one, [-0.25]);
        let mut two = [9i16; 2];
        put(frame, &mut two);
        assert_eq!(two, [16_384, i16::MIN]);
        let mut six = [9.0f32; 6];
        put(frame, &mut six);
        assert_eq!(six, [0.5, -1.0, 0.0, 0.0, 0.0, 0.0]);
    }

    /// What [`follow`]ing 1 says as the default is each of `defaults` in turn:
    /// whether by the last but one, and in the end.
    fn followed(defaults: [Option<u32>; 3]) -> (bool, bool) {
        // Each is taken before the next is given.
        let (is, default) = mpsc::sync_channel(0);
        let (says, said) = mpsc::channel();
        let ask = move || default.recv().unwrap();
        let every = Duration::from_millis(10);
        let start = std::time::Instant::now();
        let _open = follow(1, every, ask, move || says.send(()).unwrap()).unwrap();
        let [first, second, last] = defaults;
        is.send(first).unwrap();
        is.send(second).unwrap();
        // It is done with the first.
        let early = said.try_recv().is_ok();
        is.send(last).unwrap();
        assert!(start.elapsed() >= every * 3);
        // To ask again would end it.
        drop(is);
        (early, said.recv().is_ok())
    }

    #[test]
    fn the_default_is_followed_to_another_or_none() {
        assert_eq!(followed([Some(1), Some(1), Some(2)]), (false, true));
        assert_eq!(followed([Some(1), Some(1), None]), (false, true));
    }

    #[test]
    fn a_device_that_is_closed_follows_nothing() {
        let (asks, asked) = mpsc::channel::<()>();
        let says = asks.clone();
        let ask = move || {
            asks.send(()).unwrap();
            None
        };
        let hour = Duration::from_secs(3_600);
        let open = follow(1, hour, ask, move || says.send(()).unwrap()).unwrap();
        drop(open);
        // The thread has ended, and did neither.
        assert_eq!(asked.recv(), Err(mpsc::RecvError));
    }
}
