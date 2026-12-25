//! A way out for sound that does what a test says, and a file that comes as far
//! as it says.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use ipc::TimeTicks;
use media::{
    AudioEvent, AudioSink, AudioSinkFactory, AudioSource, DataSource, Jumps, PlayerClient,
    PlayerEvent, ReadError, Ready, Rendered,
};
use protocol::audio::AudioFormat;

use crate::files::jumps_if;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Call {
    Create(AudioFormat),
    Play,
    Pause,
    Flush,
    Volume(f32),
    Ready,
    Close,
}

/// All sinks there are, one after another.
pub(crate) struct Speaker {
    calls: Mutex<Vec<Call>>,
    /// Each sink's source, whether or not it is closed.
    sources: Mutex<Vec<Arc<dyn AudioSource>>>,
    /// What has one channel is heard on both sides: whoever asks has it once.
    pub(crate) has_both: AtomicBool,
    /// There are none to be had.
    pub(crate) none: AtomicBool,
    /// Nobody hears what plays.
    pub(crate) dead: AtomicBool,
    called: Condvar,
}

struct Sink {
    speaker: Arc<Speaker>,
    flushes: Mutex<u32>,
}

/// To make sinks of, which keep it.
pub(crate) struct Sinks(pub(crate) Arc<Speaker>);

impl AudioSinkFactory for Sinks {
    fn create(
        &self,
        format: AudioFormat,
        source: Arc<dyn AudioSource>,
    ) -> Option<Arc<dyn AudioSink>> {
        assert!(format.check());
        if self.0.none.load(Ordering::Relaxed) {
            return None;
        }
        assert!(format.channels == 2 || !self.0.has_both.load(Ordering::Relaxed));
        self.0.sources.lock().unwrap().push(source);
        self.0.call(Call::Create(format));
        Some(Arc::new(Sink {
            speaker: self.0.clone(),
            flushes: Mutex::new(0),
        }))
    }
}

impl AudioSink for Sink {
    fn play(&self) -> bool {
        self.speaker.call(Call::Play);
        !self.speaker.dead.load(Ordering::Relaxed)
    }

    fn pause(&self) {
        self.speaker.call(Call::Pause);
    }

    fn flush(&self) -> u32 {
        self.speaker.call(Call::Flush);
        let mut flushes = self.flushes.lock().unwrap();
        *flushes += 1;
        *flushes
    }

    fn set_volume(&self, volume: f32) {
        self.speaker.call(Call::Volume(volume));
    }

    fn ready(&self) {
        self.speaker.call(Call::Ready);
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.speaker.call(Call::Close);
    }
}

impl Speaker {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::default(),
            sources: Mutex::default(),
            has_both: AtomicBool::new(false),
            none: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            called: Condvar::new(),
        })
    }

    fn call(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
        self.called.notify_all();
    }

    /// What was called since this was asked last, but how it was to be heard.
    pub(crate) fn calls(&self) -> Vec<Call> {
        let calls = std::mem::take(&mut *self.calls.lock().unwrap());
        let told = |call: &Call| !matches!(call, Call::Create(_) | Call::Volume(_));
        calls.into_iter().filter(told).collect()
    }

    /// And that.
    pub(crate) fn all_calls(&self) -> Vec<Call> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    /// Waits until `call` is among the calls since they were asked for last.
    pub(crate) fn wait_for(&self, call: Call) {
        let calls = self.calls.lock().unwrap();
        let there = |calls: &mut Vec<Call>| !calls.contains(&call);
        drop(self.called.wait_while(calls, there).unwrap());
    }

    pub(crate) fn source(&self, sink: usize) -> Arc<dyn AudioSource> {
        self.sources.lock().unwrap()[sink].clone()
    }

    /// Asks the last sink's source for sound since `flushes` flushes: as whole
    /// numbers, of which there are 32,768 up to the loudest.
    pub(crate) fn ask(&self, flushes: u32, frames: u32) -> (Rendered, Vec<i32>) {
        let source = self.sources.lock().unwrap().last().unwrap().clone();
        let mut samples = Vec::new();
        let rendered = source.render(flushes, frames, &mut samples);
        if self.has_both.load(Ordering::Relaxed) {
            assert!(samples.chunks(2).all(|frame| frame[0] == frame[1]));
            samples = samples.into_iter().step_by(2).collect();
        }
        let samples = samples.iter().map(|sample| (sample * 32_768.0) as i32);
        (rendered, samples.collect())
    }

    /// Asks once there is so much, or no more.
    pub(crate) fn ask_when_there(&self, frames: u32) -> (Rendered, Vec<i32>) {
        self.wait_for_source();
        loop {
            self.calls();
            match self.ask(0, frames) {
                (Rendered::NotYet, _) => self.wait_for(Call::Ready),
                asked => return asked,
            }
        }
    }

    /// Waits until there is a sink.
    pub(crate) fn wait_for_source(&self) {
        let calls = self.calls.lock().unwrap();
        let none = |_: &mut Vec<Call>| self.sources.lock().unwrap().is_empty();
        drop(self.called.wait_while(calls, none).unwrap());
    }

    pub(crate) fn forget_sources(&self) {
        self.sources.lock().unwrap().clear();
    }

    pub(crate) fn tell(&self, event: AudioEvent) {
        let source = self.sources.lock().unwrap().last().unwrap().clone();
        source.event(event);
    }
}

pub(crate) struct Client(Mutex<Sender<(u32, PlayerEvent)>>);

/// What a player tells, to read it by.
pub(crate) struct Told(Receiver<(u32, PlayerEvent)>);

pub(crate) fn client() -> (Box<Client>, Told) {
    let (sender, receiver) = channel();
    (Box::new(Client(Mutex::new(sender))), Told(receiver))
}

impl PlayerClient for Client {
    fn event(&self, seeks: u32, event: PlayerEvent) {
        let _ = self.0.lock().unwrap().send((seeks, event));
    }
}

impl Told {
    pub(crate) fn next(&self) -> PlayerEvent {
        self.next_of().1
    }

    /// And how many seeks there were before it.
    pub(crate) fn next_of(&self) -> (u32, PlayerEvent) {
        self.0.recv().unwrap()
    }

    pub(crate) fn has_none(&self) -> bool {
        self.0.try_recv().is_err()
    }

    /// All there is by now.
    pub(crate) fn rest(&self) -> Vec<PlayerEvent> {
        self.0.try_iter().map(|(_, event)| event).collect()
    }

    /// Waits until it is `ready`, whatever else it tells before that.
    pub(crate) fn until(&self, ready: Ready) {
        self.until_event(PlayerEvent::Ready(ready));
    }

    pub(crate) fn until_event(&self, event: PlayerEvent) {
        while self.next() != event {}
    }

    /// Waits until it is known what the file has.
    pub(crate) fn until_known(&self) {
        while !matches!(self.next(), PlayerEvent::Metadata { .. }) {}
    }

    /// Whether it has told by now that it ended.
    pub(crate) fn has_ended(&self) -> bool {
        let is_end = |event: &PlayerEvent| matches!(event, PlayerEvent::Ended { .. });
        self.rest().iter().any(is_end)
    }

    pub(crate) fn until_ended(&self) -> TimeTicks {
        loop {
            if let PlayerEvent::Ended { at } = self.next() {
                return at;
            }
        }
    }
}

/// A file of which so much has come, and that waits for the rest.
pub(crate) struct Slow {
    bytes: Vec<u8>,
    came: Mutex<Came>,
    changed: Condvar,
    /// How far it was read.
    read: AtomicU64,
    /// How fast it is, as was told last: 0 if nobody did.
    byte_rate: AtomicU64,
    /// Any part of it may be asked for next.
    jumps: bool,
}

struct Came {
    bytes: usize,
    /// How much is there once its end was read, if that is less.
    after_end: Option<usize>,
    /// A read waits for more.
    waited_for: bool,
    over: Option<ReadError>,
    interrupted: bool,
}

impl Slow {
    pub(crate) fn new(bytes: Vec<u8>, came: usize) -> Arc<Self> {
        Arc::new(Self {
            bytes,
            came: Mutex::new(Came {
                bytes: came,
                after_end: None,
                waited_for: false,
                over: None,
                interrupted: false,
            }),
            changed: Condvar::new(),
            read: AtomicU64::new(0),
            byte_rate: AtomicU64::new(0),
            jumps: true,
        })
    }

    pub(crate) fn whole(bytes: Vec<u8>) -> Arc<Self> {
        let all = bytes.len();
        Self::new(bytes, all)
    }

    /// So much has come now.
    pub(crate) fn comes(&self, bytes: usize) {
        let mut came = self.came.lock().unwrap();
        (came.bytes, came.waited_for) = (bytes, false);
        self.changed.notify_all();
    }

    /// Once its end is read, all but so much has to come again.
    pub(crate) fn forgets_from(&self, bytes: usize) {
        self.came.lock().unwrap().after_end = Some(bytes);
    }

    /// Waits until all that has come is read, and more is waited for.
    pub(crate) fn until_waited_for(&self) {
        let came = self.came.lock().unwrap();
        let not_yet = |came: &mut Came| !came.waited_for;
        drop(self.changed.wait_while(came, not_yet).unwrap());
    }

    pub(crate) fn fails(&self, error: ReadError) {
        self.came.lock().unwrap().over.get_or_insert(error);
        self.changed.notify_all();
    }

    pub(crate) fn read_to(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }

    pub(crate) fn byte_rate(&self) -> u64 {
        self.byte_rate.load(Ordering::Relaxed)
    }
}

impl DataSource for Slow {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        let at = position as usize;
        let mut came = self.came.lock().unwrap();
        let waits = |came: &mut Came| {
            let there = at < came.bytes || at >= self.bytes.len();
            !there && came.over.is_none() && !came.interrupted
        };
        if waits(&mut came) {
            came.waited_for = true;
            self.changed.notify_all();
        }
        let mut came = self.changed.wait_while(came, waits).unwrap();
        if came.interrupted {
            return Err(ReadError::Interrupted);
        }
        if let Some(error) = came
            .over
            .filter(|error| *error == ReadError::Aborted || at >= came.bytes)
        {
            return Err(error);
        }
        let there = came.bytes.min(self.bytes.len()).saturating_sub(at);
        let read = buffer.len().min(there);
        if read > 0 {
            buffer[..read].copy_from_slice(&self.bytes[at..at + read]);
            self.read.fetch_max((at + read) as u64, Ordering::Relaxed);
        }
        if at + read == self.bytes.len()
            && let Some(bytes) = came.after_end.take()
        {
            came.bytes = bytes;
        }
        Ok(read)
    }

    fn set_byte_rate(&self, bytes_a_second: u64) {
        self.byte_rate.store(bytes_a_second, Ordering::Relaxed);
    }

    fn available(&self, position: u64) -> u64 {
        position
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }

    fn can_jump(&self) -> Jumps {
        jumps_if(self.jumps)
    }

    fn interrupt(&self, interrupted: bool) {
        self.came.lock().unwrap().interrupted = interrupted;
        self.changed.notify_all();
    }

    fn abort(&self) {
        self.fails(ReadError::Aborted);
    }
}
