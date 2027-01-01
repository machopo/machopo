//! What renderers have the browser play (Chromium's audio service, and the
//! `RenderFrameAudioOutputStreamFactory` that connects a renderer to it):
//! one output for the whole browser, whichever tab or profile a sound is of.
//!
//! A renderer asks for a channel for its sound as it first plays any
//! (`RendererHostMsg::RequestAudioChannel`). A thread of its own reads them
//! all, not the IO thread, which everything else of every renderer waits on:
//! sound that comes late is heard to be missing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use audio::{AudioClient, AudioManager, AudioOutputDevice, ClientId, FakeAudioManager};
use base::budget::Budget;
use base::memory::{self, Part};
use ipc::core::channel::Gone;
use ipc::core::frame::BadMessage;
use ipc::endpoint::{self, Handler, IoLoop, LoopHandle, Received};
use ipc::platform::Channel;
use protocol::audio::{AudioHostRequest, TO_RENDERER, config};
use protocol::control_channel::{ChannelLink, SendError, send_over};

use crate::{BadMessageReason, RendererId};

/// The browser's sound output, for whoever launches renderers to give them.
/// Its device is opened and its threads are started once there is something
/// to play, and end with the last of the handles to it.
// Shared by the IO threads of the renderers in the browser's process and of
// those in processes, and by who launches them: none of them outlasts the
// others for sure.
#[derive(Clone)]
pub struct AudioService(Arc<Mutex<State>>);

impl Default for AudioService {
    fn default() -> Self {
        Self::silent()
    }
}

impl std::fmt::Debug for AudioService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AudioService")
    }
}

enum State {
    /// No renderer has played anything.
    Idle(Box<dyn AudioManager + Send>),
    Running(Running),
    /// The system gave no thread, or no way to wait: nothing is heard.
    Failed,
}

/// The way to each renderer that has a channel for its sound.
// A lock, as the thread that mixes reads it and the one that reads the
// channels changes it: held only to look one up.
type Links = Arc<Mutex<HashMap<ClientId, ChannelLink>>>;

struct Running {
    device: AudioOutputDevice,
    io: LoopHandle<Channel>,
    links: Links,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.io.stop();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AudioService {
    /// Sound comes out of what `manager` opens.
    pub fn new(manager: Box<dyn AudioManager + Send>) -> Self {
        Self(Arc::new(Mutex::new(State::Idle(manager))))
    }

    /// Sound is heard by nobody, and takes as long as if it were.
    pub fn silent() -> Self {
        Self::new(Box::new(FakeAudioManager::new(48_000, |_: &[_]| {})))
    }

    /// None that can be started.
    #[cfg(test)]
    pub(crate) fn failed() -> Self {
        Self(Arc::new(Mutex::new(State::Failed)))
    }

    /// Whether a renderer can be connected: starts what it is connected to,
    /// the first time.
    pub(crate) fn start(&self) -> bool {
        let mut state = lock(&self.0);
        if let State::Idle(_) = &*state
            && let State::Idle(manager) = std::mem::replace(&mut *state, State::Failed)
        {
            match Running::start(manager) {
                Ok(running) => *state = State::Running(running),
                Err(error) => tracing::warn!(%error, "no sound: its threads don't start"),
            }
        }
        matches!(*state, State::Running(_))
    }

    /// Plays what `renderer` has it play over `channel`, until that is over;
    /// as many of its streams at once as `playing` has room for. `bad` is
    /// told, once, if it sends what no renderer does, after which the channel
    /// is over.
    pub(crate) fn connect(
        &self,
        renderer: RendererId,
        channel: Channel,
        playing: Arc<Budget>,
        bad: impl FnOnce(BadMessageReason) + Send + 'static,
    ) {
        let State::Running(running) = &*lock(&self.0) else {
            return;
        };
        let id = ClientId(renderer.number());
        let (link, endpoint) = endpoint::endpoint(channel, config(true));
        lock(&running.links).insert(id, link);
        let host = RendererAudioHost {
            id,
            client: running.device.add_client(id, playing),
            links: Arc::clone(&running.links),
            bad: Some(Box::new(bad)),
        };
        running.io.serve(endpoint, host);
    }
}

impl Running {
    fn start(manager: Box<dyn AudioManager + Send>) -> std::io::Result<Self> {
        let (io, handle) =
            IoLoop::new().ok_or_else(|| std::io::Error::other("no way to wait for channels"))?;
        let links = Links::default();
        let device = AudioOutputDevice::new(manager, {
            let links = Arc::clone(&links);
            move |client, event| {
                // Not held as it is sent.
                let link = lock(&links).get(&client).cloned();
                match link.map(|link| send_over(&link, TO_RENDERER, &event)) {
                    // One that has gone is told nothing. (No event is too
                    // long, which is said where it is refused.)
                    None | Some(Ok(()) | Err(SendError::Gone | SendError::Refused)) => {}
                }
            }
        })?;
        std::thread::Builder::new()
            .name("AudioIOThread".into())
            .spawn(move || {
                let _part = memory::part(Part::Media);
                ipc::platform::raise_thread_for_audio();
                io.run();
            })?;
        Ok(Self {
            device,
            io: handle,
            links,
        })
    }
}

/// A renderer's channel, as the thread that reads it has it until the channel
/// is over: what the renderer played ends with it.
struct RendererAudioHost {
    id: ClientId,
    client: AudioClient,
    links: Links,
    /// Who hears of a bad message; none once it did.
    bad: Option<Box<dyn FnOnce(BadMessageReason) + Send>>,
}

impl RendererAudioHost {
    fn bad(&mut self, reason: BadMessageReason) {
        if let Some(bad) = self.bad.take() {
            bad(reason);
        }
    }
}

impl Handler<Channel> for RendererAudioHost {
    fn message(&mut self, mut message: Received<'_, Channel>) -> Result<(), BadMessage> {
        let request = message.decode::<AudioHostRequest>()?;
        self.client.request(request).map_err(|reason| {
            self.bad(BadMessageReason::AudioRequest(reason));
            BadMessage::Rejected
        })
    }

    fn gone(&mut self, gone: Gone) {
        match gone {
            Gone::BadMessage(_) => self.bad(BadMessageReason::Channel),
            Gone::QueueFull => self.bad(BadMessageReason::NotReadingAudio),
            Gone::PeerClosed | Gone::Closed => {}
        }
        lock(&self.links).remove(&self.id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc;
    use std::thread::JoinHandle;

    use ipc::channel_end::ChannelEnd;
    use protocol::audio::{AudioFormat, AudioStreamId, TO_BROWSER};

    use super::*;

    const RENDERER: RendererId = RendererId(7);

    /// A renderer's end of a channel, which makes nothing of what it is told;
    /// closed as it is dropped. Served, as a renderer's is: on Windows nothing
    /// is written before a loop has the channel.
    pub(crate) struct End {
        pub(crate) link: ChannelLink,
        io: LoopHandle<Channel>,
        thread: Option<JoinHandle<()>>,
    }

    struct Ignores;

    impl Handler<Channel> for Ignores {
        fn message(&mut self, _message: Received<'_, Channel>) -> Result<(), BadMessage> {
            Ok(())
        }
    }

    impl End {
        pub(crate) fn new(end: ChannelEnd<Channel>) -> Self {
            let (link, endpoint) = endpoint::endpoint(end.into_channel().unwrap(), config(false));
            let (io, handle) = IoLoop::new().unwrap();
            handle.serve(endpoint, Ignores);
            Self {
                link,
                io: handle,
                thread: Some(std::thread::spawn(move || io.run())),
            }
        }
    }

    impl Drop for End {
        fn drop(&mut self) {
            self.io.stop();
            let ended = self.thread.take().unwrap().join();
            assert!(ended.is_ok() || std::thread::panicking());
        }
    }

    /// Its end of a channel to `service`, and what was bad.
    fn connect(
        service: &AudioService,
        playing: &Arc<Budget>,
    ) -> (End, mpsc::Receiver<BadMessageReason>) {
        assert!(service.start());
        let (ours, theirs) = ipc::platform::channel_to_self().unwrap();
        let (bad, was_bad) = mpsc::channel();
        service.connect(RENDERER, ours, Arc::clone(playing), move |reason| {
            bad.send(reason).unwrap();
        });
        (End::new(theirs), was_bad)
    }

    fn play(end: &End) {
        let stream = AudioStreamId(1);
        let format = AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let open = AudioHostRequest::Open { stream, format };
        end.link.send(TO_BROWSER, &open).unwrap();
        end.link
            .send(TO_BROWSER, &AudioHostRequest::Play { stream })
            .unwrap();
    }

    fn wait_until(playing: &Budget, streams: u64) {
        while playing.used() != streams {
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_renderer_whose_channel_is_over_plays_nothing_any_more() {
        let service = AudioService::silent();
        let playing = Arc::new(Budget::new(1));
        let (end, was_bad) = connect(&service, &playing);
        play(&end);
        wait_until(&playing, 1);
        drop(end);
        wait_until(&playing, 0);
        // It went, which is nothing bad: the channel's handler is gone, and
        // has said nothing.
        assert_eq!(was_bad.recv(), Err(mpsc::RecvError));
        let State::Running(running) = &*lock(&service.0) else {
            panic!("it doesn't run");
        };
        assert!(lock(&running.links).is_empty());
    }

    #[test]
    fn what_is_no_message_of_it_is_bad_once() {
        let service = AudioService::silent();
        let playing = Arc::new(Budget::new(1));
        let (end, was_bad) = connect(&service, &playing);
        play(&end);
        wait_until(&playing, 1);
        end.link
            .send(TO_BROWSER, "no message of a renderer's")
            .unwrap();
        assert_eq!(was_bad.recv(), Ok(BadMessageReason::Channel));
        assert_eq!(was_bad.recv(), Err(mpsc::RecvError));
        wait_until(&playing, 0);
    }

    #[test]
    fn a_request_that_is_wrong_is_the_last_that_is_read() {
        let service = AudioService::silent();
        let playing = Arc::new(Budget::new(1));
        let (end, was_bad) = connect(&service, &playing);
        play(&end);
        wait_until(&playing, 1);
        let stream = AudioStreamId(2);
        end.link
            .send(TO_BROWSER, &AudioHostRequest::Play { stream })
            .unwrap();
        let reason = audio::BadAudioRequest::NoStream;
        assert_eq!(was_bad.recv(), Ok(BadMessageReason::AudioRequest(reason)));
        wait_until(&playing, 0);
    }

    #[test]
    fn a_renderer_that_doesnt_read_is_told_from_one_that_sends_what_is_bad() {
        let manager = FakeAudioManager::new(48_000, |_: &[_]| {});
        let device = AudioOutputDevice::new(Box::new(manager), |_, _| {}).unwrap();
        for (gone, reason) in [
            (Gone::QueueFull, Some(BadMessageReason::NotReadingAudio)),
            (Gone::PeerClosed, None),
            (Gone::Closed, None),
        ] {
            let (bad, was_bad) = mpsc::channel();
            let mut host = RendererAudioHost {
                id: ClientId(7),
                client: device.add_client(ClientId(7), Arc::new(Budget::new(1))),
                links: Links::default(),
                bad: Some(Box::new(move |reason| bad.send(reason).unwrap())),
            };
            host.gone(gone);
            assert_eq!(was_bad.try_recv().ok(), reason, "{gone:?}");
        }
    }

    /// The last handle to it takes the device and the threads with it.
    #[test]
    fn it_ends_with_the_last_handle() {
        let (alive, ended) = mpsc::channel::<()>();
        let manager = FakeAudioManager::new(48_000, move |_: &[_]| {
            let _alive = &alive;
        });
        let service = AudioService::new(Box::new(manager));
        let (end, was_bad) = connect(&service.clone(), &Arc::new(Budget::new(1)));
        play(&end);
        drop(service);
        assert_eq!(ended.recv(), Err(mpsc::RecvError));
        assert_eq!(was_bad.recv(), Err(mpsc::RecvError));
    }
}
