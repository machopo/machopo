//! The thread that mixes, and what it is told (Chromium's
//! `audio::OutputController` and the thread of its `OutputDeviceMixer`).

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use ipc::TimeTicks;
use protocol::audio::{AudioClientEvent, AudioHostRequest};

use crate::mixer::{AudioMixer, BadAudioRequest, Events};
use crate::output_stream::{duration_of, frames_in};
use crate::{AudioDevice, ClientId, StereoFrame};

/// How much is mixed at once: what a stream does it does within this.
const BLOCK: Duration = Duration::from_millis(10);

/// How long the device goes on when nothing plays: the last sound has to
/// fade and to be heard, and another often follows it, for which starting
/// the device again would take a while (Chromium's `kStreamCloseDelay`).
const IDLE: Duration = Duration::from_secs(5);

/// The device, and when a stream last played on it.
struct Output {
    device: Box<dyn AudioDevice + Send>,
    /// None while it is stopped.
    sounded: Option<TimeTicks>,
    /// Where a block is mixed; not empty.
    block: Vec<StereoFrame>,
}

impl Output {
    fn new(device: Box<dyn AudioDevice + Send>) -> Self {
        let frames = frames_in(BLOCK, device.sample_rate()).max(1);
        Self {
            device,
            sounded: None,
            block: vec![[0.0; 2]; frames],
        }
    }

    /// Gives the device what it takes now. How long until it takes more, if
    /// it isn't until a renderer asks for something.
    fn step(
        &mut self,
        mixer: &mut AudioMixer,
        now: TimeTicks,
        events: &mut Events,
    ) -> Option<Duration> {
        mixer.ask(events);
        if mixer.is_playing() && self.sounded.replace(now).is_none() {
            self.device.start(now);
        }
        if now.saturating_since(self.sounded?) >= IDLE {
            self.device.stop();
            self.sounded = None;
            return None;
        }
        let mut room = self.device.room(now);
        while let Some(left) = room.checked_sub(self.block.len()) {
            mixer.mix(&mut self.block, self.device.next_heard(), events);
            self.device.write(&self.block);
            // It may have got to the last piece of a stream.
            mixer.ask(events);
            room = left;
        }
        let missing = self.block.len().saturating_sub(room);
        Some(duration_of(missing as u64, self.device.sample_rate()))
    }
}

struct State {
    mixer: AudioMixer,
    /// There is something to do before the device takes more.
    woken: bool,
    closing: bool,
}

/// What the thread that mixes shares with those that ask: a lock, as what a
/// request does to a stream takes no longer than a block's mixing does, and
/// so it is known at once whether it is one a renderer may make.
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, mut state: MutexGuard<'_, State>) {
        state.woken = true;
        drop(state);
        self.wake.notify_one();
    }
}

/// An output device with every renderer's sound on it. Dropping it ends the
/// sound.
pub struct AudioOutputDevice {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AudioOutputDevice {
    /// `send` tells a renderer something, on the thread that mixes, which
    /// waits for it: one that is gone is nothing to it.
    pub fn new(
        device: Box<dyn AudioDevice + Send>,
        send: impl FnMut(ClientId, AudioClientEvent) + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                mixer: AudioMixer::new(device.sample_rate()),
                woken: false,
                closing: false,
            }),
            wake: Condvar::new(),
        });
        let thread = std::thread::Builder::new()
            .name("AudioOutputDevice".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || run(&shared, Output::new(device), send)
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// What a renderer asks for. An error is a renderer that isn't one of
    /// ours any more.
    pub fn request(
        &self,
        client: ClientId,
        request: AudioHostRequest,
    ) -> Result<(), BadAudioRequest> {
        // These have it ask for sound, which need not wait for the device;
        // to the others the next block is soon enough.
        let wakes = matches!(
            request,
            AudioHostRequest::Play { .. } | AudioHostRequest::Flush { .. }
        );
        let mut state = self.shared.lock();
        state.mixer.request(client, request)?;
        if wakes {
            self.shared.wake(state);
        }
        Ok(())
    }

    /// The renderer is gone, and its streams with it.
    pub fn forget_client(&self, client: ClientId) {
        self.shared.lock().mixer.forget_client(client);
    }
}

impl Drop for AudioOutputDevice {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closing = true;
        self.shared.wake(state);
        if let Some(thread) = self.thread.take() {
            // It only fails if the thread panicked, which said so itself.
            drop(thread.join());
        }
    }
}

fn run(shared: &Shared, mut output: Output, mut send: impl FnMut(ClientId, AudioClientEvent)) {
    let mut events = Vec::new();
    let mut state = shared.lock();
    while !state.closing {
        state.woken = false;
        let wait = output.step(&mut state.mixer, TimeTicks::now(), &mut events);
        if !events.is_empty() {
            // Only this thread tells them anything, so it is in order
            // without the lock too.
            drop(state);
            for (client, event) in events.drain(..) {
                send(client, event);
            }
            state = shared.lock();
        }
        state = match wait {
            Some(wait) => {
                shared
                    .wake
                    .wait_timeout_while(state, wait, |state| !state.woken)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => shared
                .wake
                .wait_while(state, |state| !state.woken)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
    if output.sounded.is_some() {
        output.device.stop();
    }
}

#[cfg(test)]
mod tests;
