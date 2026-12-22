//! The renderer's end of the sound it has the browser play (Chromium's
//! `media::AudioOutputDevice`, with the `AudioDeviceThread` that answers the
//! browser): streams, each with the sound of one source, over a channel for
//! nothing else.
//!
//! The browser asks for a piece as it is about to need it, and a thread that
//! does nothing else answers, so the sound goes on whatever the main thread
//! does. The channel is asked for, once, and the thread started, as something
//! first plays: most renderers never do.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ipc::TimeTicks;
use ipc::channel_end::ChannelEnd;
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, LoopHandle, Received};
use ipc::platform::Channel;
use protocol::BoundedBigBuffer;
use protocol::audio::{
    AudioClientEvent, AudioFormat, AudioHostRequest, AudioStreamId, MAX_OPEN_STREAMS, SAMPLE_BYTES,
    StopReason, TO_BROWSER, config,
};
use protocol::control_channel::{BrowserSender, ChannelLink, SendError, send_over};
use protocol::renderer::RendererHostMsg;

/// Where a stream's sound comes from, and who hears what becomes of it
/// (Chromium's `media::AudioRendererSink::RenderCallback`).
///
/// Called on the audio thread, or on the one that calls
/// [`AudioStream::ready`], and never with a lock of this module's held: a
/// source may keep a lock of its own as it calls its [`AudioStream`] (all but
/// `ready`), which is how what it does and what the stream does are one step
/// to whoever renders.
pub trait AudioSource: Send + Sync {
    /// Adds the next `frames` frames to `samples`, which is empty: the
    /// channels' samples, frame by frame. Soon: the sound of every stream of
    /// the renderer waits.
    fn render(&self, frames: u32, samples: &mut Vec<f32>) -> Rendered;

    fn event(&self, event: AudioEvent);
}

/// What a source had to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rendered {
    /// All that was asked for.
    All,
    /// The rest of its sound, which may be less, or none.
    Last,
    /// Not that many yet: nothing was taken. [`AudioStream::ready`] says when
    /// to ask again.
    NotYet,
}

/// What becomes of a stream. A moment of it is a frame, counted from a flush:
/// `flushes` is what [`AudioStream::flush`] returned then (0 before any), and
/// if that isn't the last one, the event is of the sound from before, and
/// nothing to the source any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioEvent {
    /// Its sound comes out, `frame` at `at` and the others after it at its
    /// rate, until `Stopped`; again, whenever that has turned out to be
    /// another time.
    Playing {
        flushes: u32,
        frame: u64,
        at: TimeTicks,
    },
    /// `frame` is the first that doesn't come out, at `at`.
    Stopped {
        flushes: u32,
        frame: u64,
        at: TimeTicks,
        reason: StopReason,
    },
    /// It is heard by nobody, though it plays: its time goes on by another
    /// clock, until `Room` or a pause.
    NoRoom,
    /// It is heard from now on: a flush has it go on from where it is by now.
    Room,
}

/// A renderer's sound.
// Shared by the threads that have streams, the audio thread, and the one the
// channel arrives on. One lock for all of it, held to change it and to write a
// message, so that the messages go in the order of the changes they tell of.
#[derive(Clone)]
pub struct AudioOutput(Arc<Mutex<State>>);

struct State {
    connection: Connection,
    streams: BTreeMap<AudioStreamId, Stream>,
    /// The next stream's number. None is used twice: what the browser says of
    /// one that is closed may still be on its way.
    next: u32,
}

enum Connection {
    /// Nothing has played.
    NotAsked(BrowserSender),
    Asked,
    Open {
        link: ChannelLink,
        audio_thread: LoopHandle<Channel>,
    },
    /// There is none to be had, or it is over: nothing is heard any more.
    Over,
}

struct Stream {
    format: AudioFormat,
    source: Arc<dyn AudioSource>,
    playing: bool,
    volume: f32,
    /// How many times it was flushed, and how many of those the browser never
    /// heard of: they were before the channel.
    flushes: u32,
    flushes_untold: u32,
    /// The browser has the last of its sound, and is sent no more until a
    /// flush.
    last: bool,
    /// What the browser asked for and has no answer to: a piece's number, and
    /// its frames.
    asks: VecDeque<(u32, u32)>,
    /// A thread renders for it, so that no other does; and it is to try again
    /// if it finds nothing, as there may be something since it looked.
    rendering: bool,
    again: bool,
}

impl State {
    fn send(&self, request: &AudioHostRequest) {
        if let Connection::Open { link, .. } = &self.connection {
            match send_over(link, TO_BROWSER, request) {
                // Of a channel that is gone the audio thread hears. (None is
                // refused: a piece is as long as a message may have one.)
                Ok(()) | Err(SendError::Gone | SendError::Refused) => {}
            }
        }
    }

    /// Changes stream `id` and tells the browser.
    fn tell(&mut self, id: AudioStreamId, change: impl FnOnce(&mut Stream) -> AudioHostRequest) {
        if let Some(stream) = self.streams.get_mut(&id) {
            let request = change(stream);
            self.send(&request);
        }
    }

    /// Tells the browser of a stream it hasn't heard of.
    fn introduce(&mut self, id: AudioStreamId) {
        let Connection::Open { .. } = self.connection else {
            return;
        };
        let Some(stream) = self.streams.get_mut(&id) else {
            return;
        };
        stream.flushes_untold = stream.flushes;
        let (format, volume, playing) = (stream.format, stream.volume, stream.playing);
        self.send(&AudioHostRequest::Open { stream: id, format });
        if volume < 1.0 {
            self.send(&AudioHostRequest::SetVolume { stream: id, volume });
        }
        if playing {
            self.send(&AudioHostRequest::Play { stream: id });
        }
    }
}

impl AudioOutput {
    /// Asks for its channel by `to_browser`.
    pub fn new(to_browser: BrowserSender) -> Self {
        Self(Arc::new(Mutex::new(State {
            connection: Connection::NotAsked(to_browser),
            streams: BTreeMap::new(),
            next: 0,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A stream of what `source` has, paused, at full volume. None of a format
    /// there is no stream of, or with [`MAX_OPEN_STREAMS`] open.
    pub fn open(&self, format: AudioFormat, source: Arc<dyn AudioSource>) -> Option<AudioStream> {
        let mut state = self.lock();
        if !format.check() || state.streams.len() >= MAX_OPEN_STREAMS {
            return None;
        }
        let id = AudioStreamId(state.next);
        state.next = state.next.checked_add(1)?;
        state.streams.insert(
            id,
            Stream {
                format,
                source,
                playing: false,
                volume: 1.0,
                flushes: 0,
                flushes_untold: 0,
                last: false,
                asks: VecDeque::new(),
                rendering: false,
                again: false,
            },
        );
        state.introduce(id);
        Some(AudioStream {
            output: self.clone(),
            id,
        })
    }

    /// The browser's answer: the renderer's end of the channel, if there is
    /// one.
    pub fn connected(&self, end: Option<ChannelEnd<Channel>>) {
        let started = end
            .and_then(ChannelEnd::into_channel)
            .and_then(|channel| self.start(channel));
        if started.is_none() {
            self.over();
        }
    }

    /// Starts the audio thread, on `channel`.
    fn start(&self, channel: Channel) -> Option<()> {
        let mut state = self.lock();
        let Connection::Asked = state.connection else {
            // Closed since, or never asked for.
            return None;
        };
        let (io, audio_thread) = IoLoop::new()?;
        let (link, endpoint) = endpoint::endpoint(channel, config(false));
        std::thread::Builder::new()
            .name("AudioDeviceThread".into())
            .spawn(move || {
                ipc::platform::raise_thread_for_audio();
                io.run();
            })
            .inspect_err(|error| tracing::warn!(%error, "no thread for sound"))
            .ok()?;
        audio_thread.serve(endpoint, FromBrowser(self.clone()));
        state.connection = Connection::Open { link, audio_thread };
        let ids: Vec<_> = state.streams.keys().copied().collect();
        for id in ids {
            state.introduce(id);
        }
        Some(())
    }

    /// The renderer ends: nothing is heard any more, and nothing here keeps
    /// the way to the browser.
    pub fn close(&self) {
        let mut state = self.lock();
        let was = std::mem::replace(&mut state.connection, Connection::Over);
        drop(state);
        if let Connection::Open { audio_thread, .. } = was {
            audio_thread.stop();
        }
    }

    /// There is no channel, or none any more: what plays is heard by nobody.
    fn over(&self) {
        self.close();
        let state = self.lock();
        let playing = state.streams.values().filter(|stream| stream.playing);
        let sources: Vec<_> = playing.map(|stream| Arc::clone(&stream.source)).collect();
        drop(state);
        for source in sources {
            source.event(AudioEvent::NoRoom);
        }
    }

    /// Answers what stream `id` was asked for, as far as its source can.
    fn answer(&self, id: AudioStreamId) {
        let mut samples = Vec::new();
        let mut state = self.lock();
        match state.streams.get_mut(&id) {
            Some(stream) if stream.rendering => {
                stream.again = true;
                return;
            }
            _ => {}
        }
        while let Some(stream) = state.streams.get_mut(&id) {
            let ask = stream.asks.front().filter(|_| !stream.last);
            let Some(&(piece, frames)) = ask else {
                stream.rendering = false;
                return;
            };
            stream.rendering = true;
            stream.again = false;
            let (source, channels) = (Arc::clone(&stream.source), stream.format.channels);
            let flushes = stream.flushes;
            drop(state);
            samples.clear();
            let rendered = source.render(frames, &mut samples);
            let request = (rendered != Rendered::NotYet).then(|| {
                let last = rendered == Rendered::Last;
                let samples = piece_of(&mut samples, frames, channels, last);
                AudioHostRequest::Data {
                    stream: id,
                    piece,
                    samples,
                    last,
                }
            });

            state = self.lock();
            let Some(stream) = state.streams.get_mut(&id) else {
                return;
            };
            if stream.flushes != flushes {
                // It is of the sound from before.
                continue;
            }
            if let Some(request) = request {
                stream.asks.pop_front();
                stream.last = rendered == Rendered::Last;
                state.send(&request);
            } else if !stream.again {
                stream.rendering = false;
                return;
            }
        }
    }
}

/// The samples of a piece of `frames` frames, of which only the last may have
/// less: a source that is wrong about it is heard to be, and no more.
fn piece_of(
    samples: &mut Vec<f32>,
    frames: u32,
    channels: u8,
    last: bool,
) -> BoundedBigBuffer<{ protocol::audio::MAX_PIECE_BYTES }> {
    let channels = usize::from(channels);
    let whole = (frames as usize).saturating_mul(channels);
    if last {
        let has = samples.len().min(whole);
        samples.truncate(has.saturating_sub(has.checked_rem(channels).unwrap_or(0)));
    } else {
        samples.resize(whole, 0.0);
    }
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(SAMPLE_BYTES));
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    // The browser asks for no more than a piece, which fits.
    BoundedBigBuffer::try_new(bytes).unwrap_or_default()
}

/// One of the renderer's streams (Chromium's `media::AudioRendererSink`):
/// closed as it is dropped.
pub struct AudioStream {
    output: AudioOutput,
    id: AudioStreamId,
}

impl AudioStream {
    /// Its sound comes out from now on, as soon as there is some. False if
    /// nobody will hear it, as after [`AudioEvent::NoRoom`].
    #[must_use = "nobody may hear it"]
    pub fn play(&self) -> bool {
        let mut state = self.output.lock();
        state.tell(self.id, |stream| {
            stream.playing = true;
            AudioHostRequest::Play { stream: self.id }
        });
        if let Connection::NotAsked(_) = &state.connection
            && let Connection::NotAsked(to_browser) =
                std::mem::replace(&mut state.connection, Connection::Asked)
        {
            match to_browser.send(RendererHostMsg::RequestAudioChannel) {
                // The browser has gone, and the renderer ends.
                Ok(()) | Err(SendError::Gone | SendError::Refused) => {}
            }
        }
        !matches!(state.connection, Connection::Over)
    }

    pub fn pause(&self) {
        self.output.lock().tell(self.id, |stream| {
            stream.playing = false;
            AudioHostRequest::Pause { stream: self.id }
        });
    }

    /// Drops what the browser has of it and hasn't played: what the source
    /// renders next is from elsewhere. Returns how many flushes there have
    /// been, by which it knows what events are of that. [`ready`](Self::ready)
    /// has what was asked for before it answered.
    #[must_use = "events of an earlier flush are of the sound from before"]
    pub fn flush(&self) -> u32 {
        let mut state = self.output.lock();
        let mut flushes = 0;
        state.tell(self.id, |stream| {
            stream.flushes = stream.flushes.wrapping_add(1);
            stream.last = false;
            flushes = stream.flushes;
            AudioHostRequest::Flush { stream: self.id }
        });
        flushes
    }

    /// Between 0 and 1.
    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
        self.output.lock().tell(self.id, |stream| {
            stream.volume = volume;
            AudioHostRequest::SetVolume {
                stream: self.id,
                volume,
            }
        });
    }

    /// The source has sound where it had [none yet](Rendered::NotYet), or it
    /// was flushed. Renders, if the browser waits for it, on this thread: not
    /// to be called with a lock held that the source takes.
    pub fn ready(&self) {
        self.output.answer(self.id);
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        let mut state = self.output.lock();
        let stream = state.streams.remove(&self.id);
        state.send(&AudioHostRequest::Close { stream: self.id });
        // Not under the lock: its source may go with it.
        drop(state);
        drop(stream);
    }
}

/// What the audio thread does with what the browser sends.
struct FromBrowser(AudioOutput);

impl Handler<Channel> for FromBrowser {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let event = message.decode::<AudioClientEvent>()?;
        let mut state = self.0.lock();
        // One of a stream that was closed is nothing.
        let mut stream = |id| {
            let stream = state.streams.get_mut(&id)?;
            Some((Arc::clone(&stream.source), stream.flushes_untold))
        };
        let told = match event {
            AudioClientEvent::Ask {
                stream: id,
                piece,
                frames,
            } => {
                if let Some(stream) = state.streams.get_mut(&id) {
                    stream.asks.push_back((piece, frames));
                    drop(state);
                    self.0.answer(id);
                }
                return Ok(());
            }
            AudioClientEvent::Playing {
                stream: id,
                flushes,
                frame,
                at,
            } => stream(id).map(|(source, untold)| {
                let flushes = flushes.wrapping_add(untold);
                (source, AudioEvent::Playing { flushes, frame, at })
            }),
            AudioClientEvent::Stopped {
                stream: id,
                flushes,
                frame,
                at,
                reason,
            } => stream(id).map(|(source, untold)| {
                let stopped = AudioEvent::Stopped {
                    flushes: flushes.wrapping_add(untold),
                    frame,
                    at,
                    reason,
                };
                (source, stopped)
            }),
            AudioClientEvent::NoRoom { stream: id } => {
                stream(id).map(|(source, _)| (source, AudioEvent::NoRoom))
            }
            AudioClientEvent::Room { stream: id } => {
                stream(id).map(|(source, _)| (source, AudioEvent::Room))
            }
        };
        drop(state);
        if let Some((source, event)) = told {
            source.event(event);
        }
        Ok(())
    }

    fn gone(&mut self, gone: Gone) {
        tracing::debug!(?gone, "the channel for sound is over");
        self.0.over();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use protocol::renderer::Routed;

    use super::*;

    const FORMAT: AudioFormat = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
    };

    /// The browser's end of the channel.
    struct Browser {
        link: ChannelLink,
        io: LoopHandle<Channel>,
        thread: Option<JoinHandle<()>>,
        requests: mpsc::Receiver<AudioHostRequest>,
    }

    struct Requests(mpsc::Sender<AudioHostRequest>);

    impl Handler<Channel> for Requests {
        fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
            let request = message.decode::<AudioHostRequest>()?;
            assert!(request.check(), "{request:?}");
            let _ = self.0.send(request);
            Ok(())
        }
    }

    impl Browser {
        /// It, and the end that is the renderer's.
        fn new() -> (Self, ChannelEnd<Channel>) {
            let (ours, theirs) = ipc::platform::channel_to_self().unwrap();
            let (io, handle) = IoLoop::new().unwrap();
            let (link, endpoint) = endpoint::endpoint(ours, config(true));
            let (sender, requests) = mpsc::channel();
            handle.serve(endpoint, Requests(sender));
            let browser = Self {
                link,
                io: handle,
                thread: Some(std::thread::spawn(move || io.run())),
                requests,
            };
            (browser, theirs)
        }

        fn next(&self) -> AudioHostRequest {
            self.requests.recv().unwrap()
        }

        fn tell(&self, event: AudioClientEvent) {
            send_over(&self.link, protocol::audio::TO_RENDERER, &event).unwrap();
        }

        fn ask(&self, stream: AudioStreamId, piece: u32, frames: u32) {
            self.tell(AudioClientEvent::Ask {
                stream,
                piece,
                frames,
            });
        }

        /// The next request, which is an answer: its piece, its samples, and
        /// whether it is the last.
        fn data(&self) -> (u32, Vec<f32>, bool) {
            match self.next() {
                AudioHostRequest::Data {
                    piece,
                    samples,
                    last,
                    ..
                } => (piece, samples_of(&samples), last),
                other => panic!("{other:?}"),
            }
        }
    }

    impl Drop for Browser {
        fn drop(&mut self) {
            self.io.stop();
            let ended = self.thread.take().unwrap().join();
            assert!(ended.is_ok() || std::thread::panicking());
        }
    }

    fn samples_of(buffer: &[u8]) -> Vec<f32> {
        buffer
            .chunks(SAMPLE_BYTES)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
            .collect()
    }

    /// Renders what the test says, one piece at a time, and tells it what it
    /// hears.
    struct Source<F> {
        render: F,
        rendering: AtomicBool,
        events: Mutex<mpsc::Sender<AudioEvent>>,
    }

    impl<F: Fn(u32, &mut Vec<f32>) -> Rendered + Send + Sync> AudioSource for Source<F> {
        fn render(&self, frames: u32, samples: &mut Vec<f32>) -> Rendered {
            assert!(samples.is_empty());
            assert!(!self.rendering.swap(true, Ordering::Relaxed));
            let rendered = (self.render)(frames, samples);
            self.rendering.store(false, Ordering::Relaxed);
            rendered
        }

        fn event(&self, event: AudioEvent) {
            let _ = self.events.lock().unwrap().send(event);
        }
    }

    fn source<F: Fn(u32, &mut Vec<f32>) -> Rendered + Send + Sync + 'static>(
        render: F,
    ) -> (Arc<Source<F>>, mpsc::Receiver<AudioEvent>) {
        let (sender, events) = mpsc::channel();
        let events_of = Mutex::new(sender);
        let source = Source {
            render,
            rendering: AtomicBool::new(false),
            events: events_of,
        };
        (Arc::new(source), events)
    }

    /// Frames of nothing but `sample`.
    fn all_of(sample: f32) -> impl Fn(u32, &mut Vec<f32>) -> Rendered + Send + Sync {
        move |frames, samples| {
            samples.resize(frames as usize * 2, sample);
            Rendered::All
        }
    }

    type ToBrowser = crossbeam_channel::Receiver<Routed<RendererHostMsg>>;

    fn output() -> (AudioOutput, ToBrowser) {
        let (sender, to_browser) = crossbeam_channel::unbounded();
        (AudioOutput::new(sender.into()), to_browser)
    }

    /// An output with its channel, asked for by a stream that is closed.
    fn connected() -> (AudioOutput, Browser) {
        let (output, _to_browser) = output();
        let first = output.open(FORMAT, source(all_of(0.0)).0).unwrap();
        assert!(first.play());
        drop(first);
        let (browser, end) = Browser::new();
        output.connected(Some(end));
        (output, browser)
    }

    fn opened(browser: &Browser) -> AudioStreamId {
        match browser.next() {
            AudioHostRequest::Open { stream, format } => {
                assert_eq!(format, FORMAT);
                stream
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_channel_is_asked_for_once_as_something_plays_and_hears_what_was_before_it() {
        let (output, to_browser) = output();
        let (one, one_hears) = source(all_of(0.25));
        let one = output.open(FORMAT, one).unwrap();
        let two = output.open(FORMAT, source(all_of(0.5)).0).unwrap();
        one.set_volume(0.5);
        assert_eq!((one.flush(), one.flush()), (1, 2));
        two.pause();
        assert!(to_browser.try_recv().is_err());

        assert!(one.play() && one.play() && two.play());
        two.pause();
        let asked = to_browser.try_recv().unwrap();
        assert!(matches!(asked.msg, RendererHostMsg::RequestAudioChannel));
        assert_eq!(asked.local_root, None);
        // That was the last of it: no way to the browser is kept.
        assert_eq!(
            to_browser.try_recv().unwrap_err(),
            crossbeam_channel::TryRecvError::Disconnected
        );

        let (browser, end) = Browser::new();
        output.connected(Some(end));
        let stream = opened(&browser);
        let volume = AudioHostRequest::SetVolume {
            stream,
            volume: 0.5,
        };
        assert_eq!(browser.next(), volume);
        assert_eq!(browser.next(), AudioHostRequest::Play { stream });
        assert_ne!(opened(&browser), stream);

        // The browser counts the flushes it knows of.
        let at = TimeTicks::now();
        browser.tell(AudioClientEvent::Playing {
            stream,
            flushes: 0,
            frame: 7,
            at,
        });
        let playing = |flushes| AudioEvent::Playing {
            flushes,
            frame: 7,
            at,
        };
        assert_eq!(one_hears.recv(), Ok(playing(2)));
        assert_eq!(one.flush(), 3);
        assert_eq!(browser.next(), AudioHostRequest::Flush { stream });
        browser.tell(AudioClientEvent::Stopped {
            stream,
            flushes: 1,
            frame: 7,
            at,
            reason: StopReason::Starved,
        });
        let stopped = AudioEvent::Stopped {
            flushes: 3,
            frame: 7,
            at,
            reason: StopReason::Starved,
        };
        assert_eq!(one_hears.recv(), Ok(stopped));
        browser.tell(AudioClientEvent::NoRoom { stream });
        browser.tell(AudioClientEvent::Room { stream });
        assert_eq!(one_hears.recv(), Ok(AudioEvent::NoRoom));
        assert_eq!(one_hears.recv(), Ok(AudioEvent::Room));
    }

    #[test]
    fn what_a_stream_does_is_told_as_it_does_it() {
        let (output, browser) = connected();
        let one = output.open(FORMAT, source(all_of(0.0)).0).unwrap();
        let stream = opened(&browser);
        assert!(one.play());
        assert_eq!(browser.next(), AudioHostRequest::Play { stream });
        one.pause();
        assert_eq!(browser.next(), AudioHostRequest::Pause { stream });
        for (volume, is) in [(0.25, 0.25), (7.0, 1.0), (-1.0, 0.0), (f32::NAN, 0.0)] {
            one.set_volume(volume);
            let set = AudioHostRequest::SetVolume { stream, volume: is };
            assert_eq!(browser.next(), set);
        }
        drop(one);
        assert_eq!(browser.next(), AudioHostRequest::Close { stream });
        // What was on its way to it is nothing, and its number isn't used
        // again.
        browser.ask(stream, 0, 1_920);
        browser.tell(AudioClientEvent::Room { stream });
        let _two = output.open(FORMAT, source(all_of(0.0)).0).unwrap();
        let two = opened(&browser);
        assert_ne!(two, stream);
        browser.ask(two, 0, 1);
        assert_eq!(browser.data(), (0, vec![0.0; 2], false));
    }

    #[test]
    fn a_piece_is_as_long_as_was_asked_for() {
        let (output, browser) = connected();
        // How many samples the source gives, whatever it is asked for.
        let gives = Arc::new(Mutex::new((0, Rendered::All)));
        let (one, _events) = source({
            let gives = gives.clone();
            move |_, samples| {
                let (len, rendered) = *gives.lock().unwrap();
                samples.resize(len, 0.5);
                rendered
            }
        });
        let one = output.open(FORMAT, one).unwrap();
        let stream = opened(&browser);
        let half = |len| vec![0.5; len];
        let cases = [
            ((8, Rendered::All), (half(8), false)),
            ((9, Rendered::All), (half(8), false)),
            (
                (6, Rendered::All),
                (vec![0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.0, 0.0], false),
            ),
            ((0, Rendered::Last), (half(0), true)),
            ((5, Rendered::Last), (half(4), true)),
            ((11, Rendered::Last), (half(8), true)),
        ];
        for (piece, (given, (samples, last))) in (0..).zip(cases) {
            *gives.lock().unwrap() = given;
            browser.ask(stream, piece, 4);
            assert_eq!(browser.data(), (piece, samples, last));
            if last {
                let _ = one.flush();
                assert_eq!(browser.next(), AudioHostRequest::Flush { stream });
            }
        }
    }

    #[test]
    fn what_there_is_no_sound_for_yet_is_answered_in_order_when_there_is() {
        let (output, browser) = connected();
        let has = Arc::new(Mutex::new(VecDeque::new()));
        let (asked, was_asked) = mpsc::channel();
        let (one, _events) = source({
            let (has, asked) = (has.clone(), Mutex::new(asked));
            move |_, samples| {
                let _ = asked.lock().unwrap().send(());
                match has.lock().unwrap().pop_front() {
                    Some(sample) => {
                        samples.resize(2, sample);
                        Rendered::All
                    }
                    None => Rendered::NotYet,
                }
            }
        });
        let one = output.open(FORMAT, one).unwrap();
        let stream = opened(&browser);
        // Nothing was asked for.
        one.ready();
        browser.ask(stream, 0, 1);
        browser.ask(stream, 1, 1);
        was_asked.recv().unwrap();
        was_asked.recv().unwrap();
        has.lock().unwrap().extend([0.1, 0.2]);
        one.ready();
        assert_eq!(browser.data(), (0, vec![0.1; 2], false));
        assert_eq!(browser.data(), (1, vec![0.2; 2], false));
    }

    /// The source finds nothing, and before the thread that asked it has said
    /// so, there is something: nobody would ask again. It is asked once more
    /// for that, and not whenever it finds nothing from then on.
    #[test]
    fn sound_that_comes_as_its_source_is_asked_is_not_missed() {
        let (output, browser) = connected();
        let stream = Arc::new(Mutex::new(None::<AudioStream>));
        let (one, _events) = source({
            let (stream, times) = (stream.clone(), Mutex::new(0..));
            move |_, samples| match times.lock().unwrap().next().unwrap() {
                0 => {
                    stream.lock().unwrap().as_ref().unwrap().ready();
                    Rendered::NotYet
                }
                1 => {
                    samples.resize(2, 0.5);
                    Rendered::All
                }
                2 => Rendered::NotYet,
                _ => panic!("nothing has come since"),
            }
        });
        *stream.lock().unwrap() = output.open(FORMAT, one);
        let id = opened(&browser);
        browser.ask(id, 0, 1);
        assert_eq!(browser.data(), (0, vec![0.5; 2], false));
        let other = output.open(FORMAT, source(all_of(0.25)).0).unwrap();
        let other_id = opened(&browser);
        browser.ask(id, 1, 1);
        // The thread is done with that one when it answers this one.
        browser.ask(other_id, 7, 1);
        assert_eq!(browser.data(), (7, vec![0.25; 2], false));
        drop(other);
        // It holds its own stream.
        stream.lock().unwrap().take();
    }

    #[test]
    fn what_was_rendered_before_a_flush_is_not_sent_after_it() {
        let (output, browser) = connected();
        let stream = Arc::new(Mutex::new(None::<AudioStream>));
        let (one, _events) = source({
            let (stream, renders) = (stream.clone(), Mutex::new(0));
            move |_, samples| {
                let mut renders = renders.lock().unwrap();
                *renders += 1;
                samples.resize(2, *renders as f32);
                if *renders == 1 {
                    // Another thread's, as this one renders.
                    let stream = stream.lock().unwrap();
                    assert_eq!(stream.as_ref().unwrap().flush(), 1);
                    return Rendered::Last;
                }
                Rendered::All
            }
        });
        *stream.lock().unwrap() = output.open(FORMAT, one);
        let id = opened(&browser);
        browser.ask(id, 0, 1);
        assert_eq!(browser.next(), AudioHostRequest::Flush { stream: id });
        assert_eq!(browser.data(), (0, vec![2.0; 2], false));
        stream.lock().unwrap().take();
    }

    #[test]
    fn nothing_comes_after_the_last_until_a_flush() {
        let (output, browser) = connected();
        let (one, _events) = source(|_, samples| {
            samples.resize(2, 0.5);
            Rendered::Last
        });
        let one = output.open(FORMAT, one).unwrap();
        let stream = opened(&browser);
        browser.ask(stream, 0, 1);
        browser.ask(stream, 1, 1);
        assert_eq!(browser.data(), (0, vec![0.5; 2], true));
        one.ready();
        one.set_volume(0.5);
        let set = AudioHostRequest::SetVolume {
            stream,
            volume: 0.5,
        };
        assert_eq!(browser.next(), set);
        // What it was asked for it still is.
        assert_eq!(one.flush(), 1);
        assert_eq!(browser.next(), AudioHostRequest::Flush { stream });
        one.ready();
        assert_eq!(browser.data(), (1, vec![0.5; 2], true));
    }

    #[test]
    fn there_are_so_many_streams_of_formats_there_are() {
        let (output, browser) = connected();
        let open = |channels| {
            let format = AudioFormat { channels, ..FORMAT };
            output.open(format, source(all_of(0.0)).0)
        };
        assert!(open(0).is_none() && open(9).is_none());
        let mut streams: Vec<_> = (0..MAX_OPEN_STREAMS).map(|_| open(2).unwrap()).collect();
        assert!(open(2).is_none());
        streams.pop();
        assert!(open(2).is_some());
        for _ in 0..MAX_OPEN_STREAMS {
            opened(&browser);
        }
    }

    #[test]
    fn without_a_channel_what_plays_is_told_nobody_hears_it() {
        let (output, _to_browser) = output();
        let (one, one_hears) = source(all_of(0.0));
        let (two, two_hears) = source(all_of(0.0));
        let one = output.open(FORMAT, one).unwrap();
        let two = output.open(FORMAT, two).unwrap();
        assert!(one.play());
        output.connected(None);
        assert_eq!(one_hears.try_recv(), Ok(AudioEvent::NoRoom));
        assert!(two_hears.try_recv().is_err());
        assert!(!two.play());
        // One that comes after all is let go of.
        let (browser, end) = Browser::new();
        output.connected(Some(end));
        assert!(!two.play());
        assert_eq!(browser.requests.recv(), Err(mpsc::RecvError));
    }

    #[test]
    fn a_channel_that_is_over_is_as_none() {
        let (output, browser) = connected();
        let (one, one_hears) = source(all_of(0.0));
        let one = output.open(FORMAT, one).unwrap();
        assert!(one.play());
        drop(browser);
        assert_eq!(one_hears.recv(), Ok(AudioEvent::NoRoom));
        assert!(!one.play());
    }

    #[test]
    fn closing_lets_go_of_the_way_to_the_browser_and_ends_the_thread() {
        let (output, to_browser) = output();
        output.close();
        assert_eq!(
            to_browser.try_recv().unwrap_err(),
            crossbeam_channel::TryRecvError::Disconnected
        );

        let (output, browser) = connected();
        let (one, one_hears) = source(all_of(0.0));
        let one = output.open(FORMAT, one).unwrap();
        opened(&browser);
        output.close();
        // The browser's end hears it, whatever is still open.
        let gone = browser.requests.recv_timeout(Duration::from_secs(60));
        assert_eq!(gone, Err(mpsc::RecvTimeoutError::Disconnected));
        assert!(!one.play());
        // The thread has nothing more to do with the source, which is the
        // stream's alone.
        drop(one);
        assert_eq!(one_hears.recv(), Err(mpsc::RecvError));
    }
}
