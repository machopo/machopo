//! The thread that mixes, and what it is told (Chromium's
//! `audio::OutputController` and the thread of its `OutputDeviceMixer`).

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::budget::Budget;
use base::memory::{self, Part};
use ipc::TimeTicks;
use protocol::audio::{AudioClientEvent, AudioHostRequest};

use crate::device::{AudioDevice, AudioManager, FakeAudioDevice};
use crate::mixer::{AudioMixer, BadAudioRequest, Client, Events};
use crate::output_stream::{after, duration_of, frames_in};
use crate::{ClientId, StereoFrame};

/// How much is mixed at once: what a stream does it does within this.
const BLOCK: Duration = Duration::from_millis(10);

/// How many blocks are mixed before the renderers have had time to answer:
/// fewer than are in the piece a stream has left when it asks for the next,
/// so that it doesn't run out when a device takes many at once (one that has
/// just been opened, or as this thread was late).
const AT_ONCE: usize = 2;

/// The time they have for it: one answers within a fraction of this, unless
/// it is late.
const ANSWER: Duration = Duration::from_millis(2);

/// How long the device goes on when nothing plays: the last sound has to
/// fade and to be heard, and another often follows it, for which starting
/// the device again would take a while (Chromium's `kStreamCloseDelay`).
const IDLE: Duration = Duration::from_secs(5);

/// How long after a device couldn't be opened, or was lost as soon as it was,
/// it is tried again.
const RETRY: Duration = Duration::from_secs(1);

/// What there is mixed for until a device was opened, and where there is
/// none: most have it.
const USUAL_RATE: u32 = 48_000;

/// The device, while there is something to play.
struct Output {
    manager: Box<dyn AudioManager + Send>,
    device: Option<Box<dyn AudioDevice>>,
    /// When that was opened.
    opened: TimeTicks,
    /// It is one nobody hears, in the place of one that is to be tried again
    /// then: time goes on for what plays.
    stand_in_until: Option<TimeTicks>,
    /// The mixer doesn't know it yet.
    is_new: bool,
    /// When a stream last played.
    played: TimeTicks,
    /// Where a block is mixed; not empty.
    block: Vec<StereoFrame>,
}

impl Output {
    fn new(manager: Box<dyn AudioManager + Send>, now: TimeTicks) -> Self {
        Self {
            manager,
            device: None,
            opened: now,
            stand_in_until: None,
            is_new: false,
            played: now,
            block: vec![[0.0; 2]],
        }
    }

    /// Does what there is to do now. How long until there is more, if that
    /// isn't when a renderer asks for something.
    fn step(
        &mut self,
        shared: &Shared,
        clock: impl Fn() -> TimeTicks,
        send: &mut impl FnMut(ClientId, AudioClientEvent),
    ) -> Option<Duration> {
        // Only this thread tells the renderers anything, so that is in order
        // without the lock too.
        let mut events = Vec::new();
        let playing = {
            let mut state = shared.lock();
            state.woken = false;
            state.mixer.ask(&mut events);
            state.mixer.is_playing()
        };
        events.drain(..).for_each(|(to, event)| send(to, event));
        // Nor does the system, which may take its time, have it: meanwhile
        // the renderers answer.
        self.have_device(playing, &clock);
        let wait = self.fill(&mut shared.lock().mixer, clock(), &mut events);
        events.drain(..).for_each(|(to, event)| send(to, event));
        wait
    }

    /// Opens and closes the device, as there is something to play.
    fn have_device(&mut self, playing: bool, clock: &impl Fn() -> TimeTicks) {
        let now = clock();
        let lost = self.device.as_ref().is_some_and(|it| it.is_lost(now));
        if !playing {
            if lost || now.saturating_since(self.played) >= IDLE {
                self.close();
            }
            return;
        }
        self.played = now;
        if self.device.is_some() && !lost && self.stand_in_until.is_none_or(|until| now < until) {
            return;
        }
        let gone_already = lost && now.saturating_since(self.opened) < RETRY;
        if lost {
            // Before another is opened: it may be the same.
            self.close();
        }
        let opened = if gone_already {
            None
        } else {
            self.manager.open_output(now)
        };
        // It may have taken a while.
        let now = clock();
        let device = if let Some(device) = opened {
            self.stand_in_until = None;
            device
        } else {
            self.stand_in_until = Some(after(now, RETRY));
            if self.device.is_some() {
                return;
            }
            Box::new(FakeAudioDevice::new(
                USUAL_RATE,
                now,
                |_: &[StereoFrame]| {},
            ))
        };
        self.opened = now;
        let frames = frames_in(BLOCK, device.sample_rate()).max(1);
        self.block.resize(frames, [0.0; 2]);
        self.device = Some(device);
        self.is_new = true;
    }

    fn close(&mut self) {
        self.device = None;
        self.stand_in_until = None;
    }

    /// Gives the device what it takes now. How long until it takes more.
    fn fill(
        &mut self,
        mixer: &mut AudioMixer,
        now: TimeTicks,
        events: &mut Events,
    ) -> Option<Duration> {
        let device = self.device.as_mut()?;
        if std::mem::take(&mut self.is_new) {
            mixer.set_output(device.sample_rate());
        }
        for _ in 0..AT_ONCE {
            let missing = self.block.len().saturating_sub(device.room(now));
            if missing > 0 {
                return Some(duration_of(missing as u64, device.sample_rate()));
            }
            mixer.mix(&mut self.block, device.next_heard(), events);
            device.write(&self.block);
            // It may have got to the last piece of a stream.
            mixer.ask(events);
        }
        Some(ANSWER)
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
    fn new() -> Self {
        Self {
            state: Mutex::new(State {
                mixer: AudioMixer::new(USUAL_RATE),
                woken: false,
                closing: false,
            }),
            wake: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, mut state: MutexGuard<'_, State>) {
        state.woken = true;
        drop(state);
        self.wake.notify_one();
    }

    /// Until a request that can't wait for the device comes, but no longer
    /// than `wait`.
    fn sleep(&self, wait: Option<Duration>) {
        let state = self.lock();
        let asleep = |state: &mut State| !state.woken && !state.closing;
        if let Some(wait) = wait {
            drop(self.wake.wait_timeout_while(state, wait, asleep));
        } else {
            drop(self.wake.wait_while(state, asleep));
        }
    }
}

/// An output device with every renderer's sound on it. Dropping it ends the
/// sound.
pub struct AudioOutputDevice {
    shared: Arc<Shared>,
}

impl AudioOutputDevice {
    /// `send` tells a renderer something, on the thread that mixes, which
    /// waits for it: one that is gone is nothing to it.
    pub fn new(
        manager: Box<dyn AudioManager + Send>,
        mut send: impl FnMut(ClientId, AudioClientEvent) + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared::new());
        std::thread::Builder::new()
            .name("AudioOutputDevice".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    let _part = memory::part(Part::Media);
                    ipc::platform::raise_thread_for_audio();
                    let mut output = Output::new(manager, TimeTicks::now());
                    while !shared.lock().closing {
                        let wait = output.step(&shared, TimeTicks::now, &mut send);
                        shared.sleep(wait);
                    }
                }
            })?;
        Ok(Self { shared })
    }

    /// Renderer `id`, which has no streams yet. As many of them play at once
    /// as `playing` has room for, each a charge of 1
    /// ([`MAX_PLAYING_OF_CLIENT`](crate::MAX_PLAYING_OF_CLIENT)).
    pub fn add_client(&self, id: ClientId, playing: Arc<Budget>) -> AudioClient {
        AudioClient {
            shared: Arc::clone(&self.shared),
            client: Client { id, playing },
        }
    }
}

impl Drop for AudioOutputDevice {
    /// The thread ends by itself, and nothing waits for it: it may be
    /// waiting for a sound system that hangs, which the browser is not to do
    /// as it closes.
    fn drop(&mut self) {
        self.shared.lock().closing = true;
        self.shared.wake.notify_one();
    }
}

/// A renderer, to the device its sound is on. Dropping it is the renderer
/// gone, and its streams with it.
pub struct AudioClient {
    // The device's own: a renderer goes on having streams, silent, if the
    // device is dropped before it.
    shared: Arc<Shared>,
    client: Client,
}

impl AudioClient {
    /// What the renderer asks for. An error is a renderer that isn't one of
    /// ours any more.
    pub fn request(&self, request: AudioHostRequest) -> Result<(), BadAudioRequest> {
        // These have it ask for sound, which need not wait for the device;
        // to the others the next block is soon enough.
        let wakes = matches!(
            request,
            AudioHostRequest::Play { .. } | AudioHostRequest::Flush { .. }
        );
        let mut state = self.shared.lock();
        state.mixer.request(&self.client, request)?;
        if wakes {
            self.shared.wake(state);
        }
        Ok(())
    }
}

impl Drop for AudioClient {
    fn drop(&mut self) {
        self.shared.lock().mixer.forget_client(self.client.id);
    }
}

#[cfg(test)]
mod tests;
