//! The players of the page's `<audio>`s (Blink's `WebMediaPlayerImpl`, and the
//! `MultiBufferDataSource` it reads): each has a request for its file, a
//! [`media::Player`] that plays what comes, and an element that is told what
//! becomes of it.
//!
//! The file's bytes don't pass through the main thread: they are taken out of
//! the response's pipe on the thread they arrive on, and read by the player on
//! its own. What becomes of either is told to the main thread in tasks
//! ([`MediaEvent`]), as an element changes there alone.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use bytes::Bytes;
use dom::{MediaFailure, MediaPlayerEvent, MediaPreload, MediaReadyState, NodeId};
use ipc::TimeTicks;
use ipc::data_pipe::{Consumer, Read};
use media::{
    AudioSink, AudioSinkFactory, AudioSource, DataSource, Error, MAX_MEDIA_THREADS, MediaThreads,
    Player, PlayerClient, PlayerEvent, Preload, ReadError, Ready,
};
use protocol::audio::AudioFormat;
use protocol::control_channel::BrowserSender;
use protocol::network::{ResponseHead, ResponseTainting};

use crate::loader::RequestUrls;
use crate::task_queue::MainThreadScheduler;

/// How much of a file is downloaded before it is read (Chromium's
/// `MultiBufferDataSource` has as much for one of a low bit rate): a file that
/// is no longer than that has its connection for others at once, played or not.
/// More is asked for when half of it is left.
const AHEAD: usize = 2 * 1024 * 1024;

/// What becomes of a player or its file, for the main thread to tell the
/// element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MediaEvent {
    Player(PlayerEvent),
    /// Whether more of the file is being downloaded: it isn't if there is
    /// enough for now, or it is all there.
    Loading(bool),
    /// There is no such file.
    NoFile,
}

/// The renderer's players.
// Shared (`Rc`) by the render thread, which gives them their responses, and the
// local roots' load sinks, which make them.
#[derive(Clone)]
pub(super) struct MediaPlayers(Rc<Shared>);

struct Shared {
    threads: MediaThreads,
    /// By the request each has for its file, till its element has no more use
    /// for it. No borrow outlasts one operation of the map: an element may let
    /// go of its player in any operation of the DOM's.
    by_request: RefCell<HashMap<u64, Rc<ElementPlayer>>>,
}

impl Default for MediaPlayers {
    fn default() -> Self {
        Self(Rc::new(Shared {
            threads: MediaThreads::new(MAX_MEDIA_THREADS),
            by_request: RefCell::default(),
        }))
    }
}

/// How a player's request is ended.
pub(super) struct MediaRequest {
    pub(super) id: u64,
    pub(super) to_browser: BrowserSender,
    pub(super) network_agent: Rc<super::network_agent::NetworkAgent>,
    pub(super) request_urls: RequestUrls,
}

impl MediaPlayers {
    /// The player for `load`, whose file `request` is about to ask for. The
    /// request ends as the element drops it.
    pub(super) fn create(
        &self,
        load: &dom::MediaLoad,
        request: MediaRequest,
        scheduler: &Arc<MainThreadScheduler>,
    ) -> Box<dyn dom::MediaPlayer> {
        let id = request.id;
        let player = Rc::new(ElementPlayer {
            element: load.element,
            load: load.player,
            document: load.document,
            url: load.url.clone(),
            threads: self.0.threads.clone(),
            scheduler: Arc::downgrade(scheduler),
            request,
            preload: Cell::new(preload(load.preload)),
            volume: Cell::new(1.0),
            playing: Cell::new(false),
            started: RefCell::new(None),
            head: RefCell::new(None),
            opaque: Cell::new(false),
            ready: Cell::new(None),
            duration: Cell::new(f64::NAN),
            downloading: Cell::new(true),
            told_downloading: Cell::new(true),
        });
        self.0
            .by_request
            .borrow_mut()
            .insert(id, Rc::clone(&player));
        Box::new(Handle {
            player,
            players: self.clone(),
        })
    }

    /// The one whose file request `request_id` is for.
    pub(super) fn of(&self, request_id: u64) -> Option<Rc<ElementPlayer>> {
        self.0.by_request.borrow().get(&request_id).cloned()
    }
}

/// What an element has of its player.
struct Handle {
    player: Rc<ElementPlayer>,
    players: MediaPlayers,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let id = self.player.request.id;
        let player = self.players.0.by_request.borrow_mut().remove(&id);
        drop(player);
        // Now, whoever has it for the moment.
        let started = self.player.started.borrow_mut().take();
        drop(started);
        self.player.cancel();
    }
}

/// An element's player. Before its file's response comes, it only keeps what
/// it is to do.
pub(super) struct ElementPlayer {
    pub(super) element: NodeId,
    /// Which of the element's loads it is of.
    pub(super) load: u64,
    pub(super) document: NodeId,
    pub(super) url: String,
    threads: MediaThreads,
    scheduler: Weak<MainThreadScheduler>,
    request: MediaRequest,
    preload: Cell<Preload>,
    volume: Cell<f32>,
    playing: Cell<bool>,
    /// Once its response has come.
    started: RefCell<Option<Started>>,
    /// Kept for DevTools.
    head: RefCell<Option<Box<ResponseHead>>>,
    /// The file is of another origin, and the page may know nothing of it.
    opaque: Cell<bool>,
    /// How much there is, as the player last said.
    ready: Cell<Option<Ready>>,
    duration: Cell<f64>,
    /// Whether the file is being downloaded, and whether the element was told.
    downloading: Cell<bool>,
    told_downloading: Cell<bool>,
}

struct Started {
    player: Player,
    download: Arc<Download>,
}

impl ElementPlayer {
    /// The response's head has come: whether it is the file's.
    pub(super) fn takes(&self, head: &ResponseHead) -> bool {
        self.opaque.set(head.tainting == ResponseTainting::Opaque);
        (200..300).contains(&head.status)
    }

    /// It isn't: there is no such file, whatever the response has in it.
    pub(super) fn refuse(&self) {
        self.cancel();
        self.teller().tell(MediaEvent::NoFile);
    }

    /// It is, and its body comes in `pipe`.
    pub(super) fn respond(&self, head: Box<ResponseHead>, pipe: Consumer) {
        let teller = self.teller();
        let Some(scheduler) = self.scheduler.upgrade() else {
            return;
        };
        let download = Download::start(pipe, body_len(&head), teller.clone());
        let sinks: Arc<dyn AudioSinkFactory> = match scheduler.audio_output() {
            Some(output) => Arc::new(output.clone()),
            None => Arc::new(NoOutput),
        };
        let player = Player::new(
            Arc::clone(&download) as Arc<dyn DataSource>,
            sinks,
            &self.threads,
            self.preload.get(),
            Box::new(teller),
        );
        player.set_volume(self.volume.get());
        if self.playing.get() {
            player.play();
        }
        *self.started.borrow_mut() = Some(Started { player, download });
        if self.request.network_agent.enabled() {
            *self.head.borrow_mut() = Some(head);
        }
    }

    /// The response's head, once, if DevTools are to be told how it ends.
    pub(super) fn take_head(&self) -> Option<Box<ResponseHead>> {
        self.head.borrow_mut().take()
    }

    /// No more of the response comes: it has, all of it, or it broke off, or
    /// there never was one.
    pub(super) fn respond_end(&self, complete: bool) {
        match &*self.started.borrow() {
            Some(started) => started.download.end(if complete {
                End::Complete
            } else {
                End::Failed(ReadError::Network)
            }),
            None => self.teller().tell(MediaEvent::NoFile),
        }
    }

    fn teller(&self) -> Teller {
        Teller {
            scheduler: self.scheduler.clone(),
            request_id: self.request.id,
        }
    }

    /// No more of its file is wanted.
    fn cancel(&self) {
        // Otherwise it is all there, or its local root is gone, and its requests
        // with it.
        if self.request.request_urls.owner(self.request.id).is_some() {
            super::documents::cancel_request(
                &self.request.to_browser,
                &self.request.network_agent,
                &self.request.request_urls,
                self.request.id,
                false,
            );
        }
    }

    /// `event`, as the element is to be told of it.
    pub(super) fn events(&self, event: MediaEvent) -> Vec<MediaPlayerEvent> {
        let mut events = Vec::new();
        match event {
            MediaEvent::Player(PlayerEvent::Metadata { duration }) => {
                // Of a file that may go on for ever, for all that is known.
                let duration = duration.unwrap_or(f64::INFINITY);
                self.duration.set(duration);
                self.ready.set(Some(Ready::Metadata));
                events.push(MediaPlayerEvent::Metadata { duration });
            }
            MediaEvent::Player(PlayerEvent::Duration(duration)) => {
                self.duration.set(duration);
                events.push(MediaPlayerEvent::Duration(duration));
            }
            MediaEvent::Player(PlayerEvent::Ready(ready)) => {
                self.ready.set(Some(ready));
                events.push(MediaPlayerEvent::Ready(match ready {
                    Ready::Metadata => MediaReadyState::Metadata,
                    Ready::Current => MediaReadyState::CurrentData,
                    Ready::Future => MediaReadyState::FutureData,
                    Ready::Enough => MediaReadyState::EnoughData,
                }));
            }
            // No element sends its player anywhere yet.
            MediaEvent::Player(PlayerEvent::Sought) => {}
            MediaEvent::Player(PlayerEvent::Ended { .. }) => events.push(MediaPlayerEvent::Ended),
            MediaEvent::Player(PlayerEvent::Error(error)) => {
                events.push(MediaPlayerEvent::Failed(self.failure(error)));
                // It stays where it is.
                if let Some(started) = &*self.started.borrow() {
                    started.download.abort();
                }
                self.cancel();
            }
            MediaEvent::NoFile => events.push(MediaPlayerEvent::Failed(MediaFailure {
                network: false,
                message: String::new(),
                opaque: self.opaque.get(),
            })),
            MediaEvent::Loading(downloading) => self.downloading.set(downloading),
        }
        // That no more comes isn't told before what follows from all that has:
        // an element whose file isn't loading may be collected, if nobody has
        // it.
        let told = self.told_downloading.get();
        let downloading = self.downloading.get() || (told && !self.has_what_it_loads_for());
        if downloading != told {
            self.told_downloading.set(downloading);
            events.push(MediaPlayerEvent::Loading(downloading));
        }
        events
    }

    /// Whether there is as much as is to be there before it plays.
    fn has_what_it_loads_for(&self) -> bool {
        self.ready.get() == Some(Ready::Enough)
    }

    /// Chromium's codes, and the start of its messages (its
    /// `PipelineStatus`es).
    fn failure(&self, error: Error) -> MediaFailure {
        let (network, message) = if self.ready.get().is_none() {
            // Not even what it is came to be known.
            match error {
                Error::Read(_) => (false, ""),
                Error::NotSupported | Error::Malformed => (false, "DEMUXER_ERROR_COULD_NOT_OPEN"),
            }
        } else {
            match error {
                Error::Read(_) => (true, "PIPELINE_ERROR_READ"),
                Error::NotSupported | Error::Malformed => (false, "PIPELINE_ERROR_DECODE"),
            }
        };
        MediaFailure {
            network,
            message: message.to_owned(),
            opaque: self.opaque.get(),
        }
    }
}

impl dom::MediaPlayer for Handle {
    fn play(&self) {
        self.player.playing.set(true);
        if let Some(started) = &*self.player.started.borrow() {
            started.player.play();
        }
    }

    fn pause(&self) {
        self.player.playing.set(false);
        if let Some(started) = &*self.player.started.borrow() {
            started.player.pause();
        }
    }

    fn set_volume(&self, volume: f64) {
        let volume = base::numerics::f32_from_f64(volume);
        self.player.volume.set(volume);
        if let Some(started) = &*self.player.started.borrow() {
            started.player.set_volume(volume);
        }
    }

    fn set_preload(&self, wanted: MediaPreload) {
        self.player.preload.set(preload(wanted));
        if let Some(started) = &*self.player.started.borrow() {
            started.player.set_preload(preload(wanted));
        }
    }

    fn position(&self) -> f64 {
        self.player
            .started
            .borrow()
            .as_ref()
            .map_or(0.0, |started| started.player.position(TimeTicks::now()))
    }

    /// The part of the file that has come, taken for the same part of its time
    /// (Chromium's `BufferedDataSourceHostImpl`).
    fn buffered(&self) -> Vec<(f64, f64)> {
        let duration = self.player.duration.get();
        self.player
            .started
            .borrow()
            .as_ref()
            .and_then(|started| started.download.downloaded())
            .filter(|_| duration.is_finite())
            .map(|part| (0.0, part * duration))
            .into_iter()
            .collect()
    }

    fn take_progress(&self) -> bool {
        self.player
            .started
            .borrow()
            .as_ref()
            .is_some_and(|started| started.download.take_progress())
    }
}

fn preload(preload: MediaPreload) -> Preload {
    match preload {
        MediaPreload::Metadata => Preload::Metadata,
        MediaPreload::Auto => Preload::Auto,
    }
}

/// A response as DevTools are told of it. Of its body they are told nothing: it
/// is nowhere kept whole, and can't be shown.
pub(super) fn without_body(
    head: Box<ResponseHead>,
    encoded_body_length: u64,
) -> protocol::network::ResourceResponse {
    protocol::network::ResourceResponse {
        head: *head,
        body: protocol::BigBuffer::default(),
        encoded_body_length,
    }
}

/// How many bytes the body has, if its head says.
fn body_len(head: &ResponseHead) -> Option<u64> {
    let header = |wanted: &str| {
        let (_, value) = head.headers.iter().find(|(name, _)| name == wanted)?;
        Some(value.trim())
    };
    // The length is then of what came over the wire, and not of the file. (It
    // was asked not to be encoded, but who knows.)
    if header("content-encoding").is_some_and(|coding| !coding.eq_ignore_ascii_case("identity")) {
        return None;
    }
    header("content-length")?.parse().ok()
}

/// Tells the main thread what becomes of a player, from any thread.
#[derive(Clone)]
struct Teller {
    // Weak: the players' threads may outlast the main thread by a moment.
    scheduler: Weak<MainThreadScheduler>,
    request_id: u64,
}

impl Teller {
    fn tell(&self, event: MediaEvent) {
        if let Some(scheduler) = self.scheduler.upgrade() {
            scheduler.post_media_event(self.request_id, event, None);
        }
    }
}

impl PlayerClient for Teller {
    fn event(&self, _seeks: u32, event: PlayerEvent) {
        let told = MediaEvent::Player(event);
        let PlayerEvent::Ended { at } = event else {
            self.tell(told);
            return;
        };
        if let Some(scheduler) = self.scheduler.upgrade() {
            let left = at.saturating_since(TimeTicks::now());
            let at = std::time::Instant::now().checked_add(left);
            scheduler.post_media_event(self.request_id, told, at);
        }
    }
}

/// For a renderer that has no way out for sound: nobody hears it.
struct NoOutput;

impl AudioSinkFactory for NoOutput {
    fn create(&self, _: AudioFormat, _: Arc<dyn AudioSource>) -> Option<Arc<dyn AudioSink>> {
        None
    }
}

/// The body of a response, for its player to read as it comes.
// Shared by the thread its bytes arrive on, the player's `Media` thread, which
// waits here for them, and the main thread, which says that it is over.
struct Download {
    state: Mutex<DownloadState>,
    /// There is more to read, or never will be.
    changed: Condvar,
    teller: Teller,
}

struct DownloadState {
    /// None once it was read to its end.
    pipe: Option<Consumer>,
    /// What came out of it and wasn't read yet. In all, `come` bytes came, and
    /// `read` of them were read.
    pieces: VecDeque<Bytes>,
    come: u64,
    read: u64,
    /// How many there are in all, if that is known.
    len: Option<u64>,
    end: Option<End>,
    /// There is enough for now. The rest stays in the pipe, and what doesn't
    /// fit there, with the server.
    full: bool,
    /// Something came since that was last asked.
    progress: bool,
    /// What is read isn't wanted any more.
    interrupted: bool,
}

#[derive(Clone, Copy)]
enum End {
    Complete,
    Failed(ReadError),
}

impl Download {
    fn start(mut pipe: Consumer, len: Option<u64>, teller: Teller) -> Arc<Self> {
        let download = Arc::new(Self {
            state: Mutex::new(DownloadState {
                pipe: None,
                pieces: VecDeque::new(),
                come: 0,
                read: 0,
                len,
                end: None,
                full: false,
                progress: false,
                interrupted: false,
            }),
            changed: Condvar::new(),
            teller,
        });
        // Weak: the pipe is the download's.
        let to_wake = Arc::downgrade(&download);
        // Before the pipe is in: if there is something to read already, it
        // calls at once, and finds nothing. What is there is taken below.
        pipe.watch(move || {
            if let Some(download) = to_wake.upgrade() {
                download.change(|_| {});
            }
        });
        download.change(|state| state.pipe = Some(pipe));
        download
    }

    fn lock(&self) -> MutexGuard<'_, DownloadState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `change` done to it, and what follows.
    fn change(&self, change: impl FnOnce(&mut DownloadState)) {
        self.follow(&mut self.lock(), change);
    }

    fn follow(&self, state: &mut DownloadState, change: impl FnOnce(&mut DownloadState)) {
        let before = state.is_loading();
        change(state);
        state.pull();
        let loading = state.is_loading();
        // Of one that failed, the player tells.
        if loading != before && !matches!(state.end, Some(End::Failed(_))) {
            self.teller.tell(MediaEvent::Loading(loading));
        }
        self.changed.notify_all();
    }

    fn end(&self, end: End) {
        self.change(|state| {
            state.end.get_or_insert(end);
        });
    }

    /// How much of the file came, of 1. None if it isn't known how long it is.
    fn downloaded(&self) -> Option<f64> {
        let state = self.lock();
        let all = match state.end {
            Some(End::Complete) if state.pipe.is_none() => state.come,
            _ => state.len?,
        };
        (all > 0).then(|| state.come as f64 / all as f64)
    }

    fn take_progress(&self) -> bool {
        std::mem::take(&mut self.lock().progress)
    }
}

impl DownloadState {
    /// How much is in `pieces`.
    fn unread(&self) -> usize {
        base::numerics::saturated_cast(self.come.saturating_sub(self.read))
    }

    fn is_loading(&self) -> bool {
        self.end.is_none() && !self.full
    }

    /// Takes what the pipe has, as far as it is wanted.
    fn pull(&mut self) {
        while !self.full {
            let wanted = AHEAD.saturating_sub(self.unread());
            let Some(pipe) = &mut self.pipe else {
                return;
            };
            match pipe.read(wanted) {
                Read::Data(piece) => {
                    self.come = self
                        .come
                        .saturating_add(base::numerics::saturated_cast(piece.len()));
                    self.pieces.push_back(piece);
                    self.full = self.unread() >= AHEAD;
                    self.progress = true;
                }
                // It calls once it has more.
                Read::Empty => return,
                Read::Done => self.pipe = None,
            }
        }
    }

    /// Whether nothing comes any more: how it ended, then.
    fn over(&self) -> Option<Result<usize, ReadError>> {
        if let Some(End::Failed(ReadError::Aborted)) = self.end {
            return Some(Err(ReadError::Aborted));
        }
        // As soon as all of it is there, however long the main thread takes to
        // say so.
        if self.len == Some(self.read) {
            return Some(Ok(0));
        }
        match self.end? {
            _ if self.pipe.is_some() => None,
            End::Complete => Some(Ok(0)),
            End::Failed(error) => Some(Err(error)),
        }
    }
}

impl DataSource for Download {
    fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
        let mut state = self.lock();
        loop {
            if state.interrupted {
                return Err(ReadError::Interrupted);
            }
            debug_assert_eq!(position, state.read, "read in order");
            if let Some(piece) = state.pieces.front_mut() {
                let count = piece.len().min(buffer.len());
                buffer[..count].copy_from_slice(&piece.split_to(count));
                if piece.is_empty() {
                    state.pieces.pop_front();
                }
                state.read = state
                    .read
                    .saturating_add(base::numerics::saturated_cast(count));
                if state.full && state.unread() < AHEAD / 2 {
                    self.follow(&mut state, |state| state.full = false);
                }
                return Ok(count);
            }
            if let Some(over) = state.over() {
                return over;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn available(&self, position: u64) -> u64 {
        let state = self.lock();
        if (state.read..state.come).contains(&position) {
            state.come
        } else {
            position
        }
    }

    fn byte_len(&self) -> Option<u64> {
        self.lock().len
    }

    /// What was read is gone.
    fn can_jump(&self) -> bool {
        false
    }

    fn interrupt(&self, interrupted: bool) {
        self.lock().interrupted = interrupted;
        self.changed.notify_all();
    }

    fn abort(&self) {
        let mut state = self.lock();
        state.end = Some(End::Failed(ReadError::Aborted));
        state.pieces.clear();
        let pipe = state.pipe.take();
        drop(state);
        self.changed.notify_all();
        // Its writer stops as it finds the pipe gone.
        drop(pipe);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ipc::data_pipe::{self, Producer};
    use protocol::LocalFrameToken;
    use protocol::audio::AudioHostRequest;
    use protocol::renderer::{RendererHostMsg, Routed};

    use super::*;
    use crate::audio_output::tests::connected;
    use crate::body_collector::tests::head;
    use crate::task_queue::{MainThreadTask, RendererReceiver, TaskQueues};

    /// A second of what [`wav`] makes has as many frames.
    const RATE: u32 = 8_000;

    /// A file that is `frames` long, and nowhere silent.
    fn wav(frames: u32) -> Vec<u8> {
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + frames * 2).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16_u32.to_le_bytes());
        // PCM, of one channel.
        file.extend([1, 0, 1, 0]);
        file.extend(RATE.to_le_bytes());
        file.extend((RATE * 2).to_le_bytes());
        file.extend([2, 0, 16, 0]);
        file.extend(b"data");
        file.extend((frames * 2).to_le_bytes());
        for _ in 0..frames {
            file.extend(8_000_i16.to_le_bytes());
        }
        file
    }

    /// The main thread, for as much as a player has to do with it.
    struct Main {
        receiver: RendererReceiver,
        to_browser: crossbeam_channel::Receiver<Routed<RendererHostMsg>>,
        request: Box<dyn Fn(u64) -> MediaRequest>,
        players: MediaPlayers,
        request_urls: RequestUrls,
    }

    impl Main {
        fn new() -> Self {
            let (_, _, receiver) = crate::task_queue::channel();
            let (sender, to_browser) = crossbeam_channel::unbounded();
            let sender = BrowserSender::from(sender);
            let log_agent = Rc::new(super::super::log_agent::LogAgent::new(sender.clone()));
            let network_agent = Rc::new(super::super::network_agent::NetworkAgent::new(
                sender.clone(),
                1,
                log_agent,
            ));
            let request_urls = RequestUrls::default();
            let urls = request_urls.clone();
            Self {
                receiver,
                to_browser,
                request: Box::new(move |id| MediaRequest {
                    id,
                    to_browser: sender.clone(),
                    network_agent: network_agent.clone(),
                    request_urls: urls.clone(),
                }),
                players: MediaPlayers::default(),
                request_urls,
            }
        }

        /// A player whose file was asked for by request `id`.
        fn player(&self, id: u64, preload: MediaPreload) -> Box<dyn dom::MediaPlayer> {
            let node = dom::Dom::new().mutate(|cx| cx.node_id(cx.create_document(false)));
            let load = dom::MediaLoad {
                element: node,
                player: 1,
                document: node,
                url: "https://a.example/a.wav".to_owned(),
                cors: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                upgrade_if_insecure: false,
                preload,
            };
            self.request_urls
                .sent_by_sink(id, LocalFrameToken([1; 16]), true);
            self.players
                .create(&load, (self.request)(id), &self.receiver.scheduler)
        }

        /// `bytes` in answer to request `id`, of a file that is `len` long.
        fn respond(&self, id: u64, bytes: Vec<u8>, len: Option<usize>) -> Producer {
            let (mut producer, consumer) = data_pipe::create(4 * AHEAD);
            producer.try_write(bytes.into()).unwrap();
            let len = len.map(|len| len.to_string());
            let headers: Vec<_> = len.iter().map(|len| ("content-length", &**len)).collect();
            let player = self.players.of(id).unwrap();
            let head = head(&headers);
            assert!(player.takes(&head));
            player.respond(head, consumer);
            producer
        }

        /// All of a file that is `frames` long, but its end.
        fn respond_all(&self, id: u64, frames: u32) -> Producer {
            let file = wav(frames);
            let len = file.len();
            self.respond(id, file, Some(len))
        }

        /// The next that is told of a player, and what its element is told.
        fn next(&self) -> (MediaEvent, Vec<MediaPlayerEvent>) {
            let task = self.receiver.scheduler.next(TaskQueues::ALL, None);
            let Some(MainThreadTask::Media { request_id, event }) = task else {
                panic!("a task of another kind");
            };
            let events = self.players.of(request_id).unwrap().events(event);
            (event, events)
        }

        /// What the element is told until `last`, that too.
        fn until(&self, last: &MediaPlayerEvent) -> Vec<MediaPlayerEvent> {
            let mut all = Vec::new();
            while !all.contains(last) {
                all.extend(self.next().1);
            }
            all
        }

        /// The requests that were given up.
        fn cancelled(&self) -> Vec<u64> {
            self.to_browser
                .try_iter()
                .filter_map(|sent| match sent.msg {
                    RendererHostMsg::CancelResource {
                        request_id,
                        worker: None,
                        client_gone: false,
                    } => Some(request_id),
                    _ => None,
                })
                .collect()
        }
    }

    fn ready(ready: MediaReadyState) -> MediaPlayerEvent {
        MediaPlayerEvent::Ready(ready)
    }

    fn failed(network: bool, message: &str) -> MediaPlayerEvent {
        MediaPlayerEvent::Failed(MediaFailure {
            network,
            message: message.to_owned(),
            opaque: false,
        })
    }

    #[test]
    fn an_element_is_told_what_there_is_of_its_file() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        assert_eq!(handle.buffered(), []);
        assert_eq!(handle.position(), 0.0);
        assert!(!handle.take_progress());
        // Two seconds, half of which come.
        let file = wav(2 * RATE);
        let (first, second) = file.split_at(file.len() / 2);
        let mut producer = main.respond(1, first.to_vec(), Some(file.len()));
        assert_eq!(handle.buffered(), [], "of nobody knows how long");
        let mut told = main.until(&ready(MediaReadyState::EnoughData));
        assert_eq!(told[0], MediaPlayerEvent::Metadata { duration: 2.0 });
        assert_eq!(handle.buffered(), [(0.0, 1.0)]);
        assert!(handle.take_progress() && !handle.take_progress());
        producer.try_write(second.to_vec().into()).unwrap();
        main.players.of(1).unwrap().respond_end(true);
        told.extend(main.until(&MediaPlayerEvent::Loading(false)));
        assert_eq!(told.last(), Some(&MediaPlayerEvent::Loading(false)));
        assert_eq!(handle.buffered(), [(0.0, 2.0)]);
        assert!(handle.take_progress());
        assert_eq!(handle.position(), 0.0);
    }

    /// What the player says, in the element's words.
    #[test]
    fn what_a_player_says_is_told_to_its_element() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        let producer = main.respond_all(1, RATE);
        let player = main.players.of(1).unwrap();
        let events = |event| player.events(MediaEvent::Player(event));
        let duration = f64::INFINITY;
        assert_eq!(
            events(PlayerEvent::Metadata { duration: None }),
            [MediaPlayerEvent::Metadata { duration }]
        );
        assert_eq!(handle.buffered(), [], "of nobody knows how long");
        assert_eq!(
            events(PlayerEvent::Duration(4.0)),
            [MediaPlayerEvent::Duration(4.0)]
        );
        assert_eq!(handle.buffered(), [(0.0, 4.0)]);
        for (said, told) in [
            (Ready::Metadata, MediaReadyState::Metadata),
            (Ready::Current, MediaReadyState::CurrentData),
            (Ready::Future, MediaReadyState::FutureData),
            (Ready::Enough, MediaReadyState::EnoughData),
        ] {
            assert_eq!(events(PlayerEvent::Ready(said)), [ready(told)]);
        }
        assert!(!producer.is_closed());
        assert_eq!(
            events(PlayerEvent::Error(Error::Malformed)),
            [failed(false, "PIPELINE_ERROR_DECODE")]
        );
        assert!(producer.is_closed(), "nobody plays the rest");
        assert_eq!(main.cancelled(), [1]);
    }

    /// Once it is known what it is, that the rest of it doesn't come is the
    /// network's doing.
    #[test]
    fn a_file_whose_sound_doesnt_come() {
        for known in [false, true] {
            let main = Main::new();
            let _handle = main.player(1, MediaPreload::Auto);
            let player = main.players.of(1).unwrap();
            let events = |event| player.events(MediaEvent::Player(event));
            if known {
                let duration = Some(1.0);
                assert_eq!(events(PlayerEvent::Metadata { duration }).len(), 1);
            }
            let message = if known { "PIPELINE_ERROR_READ" } else { "" };
            assert_eq!(
                events(PlayerEvent::Error(Error::Read(ReadError::Network))),
                [failed(known, message)]
            );
        }
    }

    #[test]
    fn no_more_loads_is_told_after_what_there_is() {
        let duration = Some(1.0);
        let metadata = MediaEvent::Player(PlayerEvent::Metadata { duration });
        let event = |ready| MediaEvent::Player(PlayerEvent::Ready(ready));
        let nothing_more = MediaPlayerEvent::Loading(false);
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Auto);
        let player = main.players.of(1).unwrap();
        assert_eq!(player.events(MediaEvent::Loading(false)), []);
        assert_eq!(player.events(metadata).len(), 1);
        for before in [Ready::Current, Ready::Future] {
            assert_eq!(player.events(event(before)).len(), 1);
        }
        let told = player.events(event(Ready::Enough));
        assert_eq!(told.len(), 2);
        assert_eq!(told[1], nothing_more);
        assert_eq!(player.events(event(Ready::Enough)).len(), 1);
        // It has run out, and more comes.
        assert_eq!(player.events(event(Ready::Current)).len(), 1);
        assert_eq!(
            player.events(MediaEvent::Loading(true)),
            [MediaPlayerEvent::Loading(true)]
        );
        assert_eq!(player.events(MediaEvent::Loading(true)), []);
        assert_eq!(player.events(MediaEvent::Loading(false)), []);
        assert_eq!(player.events(event(Ready::Enough))[1], nothing_more);
    }

    /// `preload="metadata"`'s element says so too, of its first sound: a page
    /// may wait for `canplay` before it has it play.
    #[test]
    fn with_only_its_first_sound_there_it_can_play() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Metadata);
        let _file = main.respond_all(1, RATE);
        main.until(&ready(MediaReadyState::EnoughData));
        handle.play();
        while handle.position() == 0.0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Nobody hears it, and it takes its time all the same.
    #[test]
    fn what_is_asked_for_before_the_file_comes_is_done_as_it_does() {
        let main = Main::new();
        let paused = main.player(1, MediaPreload::Metadata);
        paused.play();
        paused.pause();
        let playing = main.player(2, MediaPreload::Metadata);
        playing.play();
        playing.set_preload(MediaPreload::Auto);
        let _file = main.respond_all(1, RATE);
        let _file = main.respond_all(2, RATE / 10);
        let mut ended = false;
        while !ended {
            let (event, told) = main.next();
            ended = told == [MediaPlayerEvent::Ended];
            if let MediaEvent::Player(PlayerEvent::Ended { at }) = event {
                assert!(TimeTicks::now() >= at, "not before it has ended");
            }
        }
        assert_eq!(playing.position(), 0.1);
        assert_eq!(paused.position(), 0.0);
        // From here on they do it at once.
        paused.set_preload(MediaPreload::Auto);
        paused.play();
        while paused.position() == 0.0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        paused.pause();
        let at = paused.position();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(paused.position(), at);
    }

    /// Its last sound may be on its way to the loudspeaker yet.
    #[test]
    fn it_has_ended_once_its_end_was_heard() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Auto);
        let soon = Duration::from_millis(20);
        let at = TimeTicks::now().checked_add(soon).unwrap();
        let teller = main.players.of(1).unwrap().teller();
        teller.event(0, PlayerEvent::Ended { at });
        let (event, told) = main.next();
        assert!(TimeTicks::now() >= at);
        assert_eq!(event, MediaEvent::Player(PlayerEvent::Ended { at }));
        assert_eq!(told, [MediaPlayerEvent::Ended]);
    }

    #[test]
    fn it_is_heard_as_loud_as_its_element_says() {
        let main = Main::new();
        let (output, browser) = connected();
        main.receiver.set_audio_output_for_testing(output);
        let handle = main.player(1, MediaPreload::Auto);
        handle.set_volume(0.5);
        handle.play();
        let _file = main.respond_all(1, RATE);
        let AudioHostRequest::Open { stream, format } = browser.next() else {
            panic!("no stream");
        };
        assert_eq!((format.sample_rate, format.channels), (RATE, 1));
        let volume = |volume| AudioHostRequest::SetVolume { stream, volume };
        let mut asked = Vec::new();
        while !asked.contains(&AudioHostRequest::Play { stream }) {
            asked.push(browser.next());
        }
        assert!(asked.contains(&volume(0.5)), "{asked:?}");
        handle.set_volume(0.25);
        assert_eq!(browser.next(), volume(0.25));
        drop(handle);
        assert_eq!(browser.next(), AudioHostRequest::Close { stream });
    }

    #[test]
    fn an_element_that_lets_go_of_its_player_ends_its_request() {
        let main = Main::new();
        // Whether its response has come or not.
        drop(main.player(1, MediaPreload::Auto));
        assert_eq!(main.cancelled(), [1]);
        assert!(main.request_urls.owner(1).is_none());
        assert!(main.players.of(1).is_none());

        let handle = main.player(2, MediaPreload::Auto);
        let producer = main.respond_all(2, RATE);
        let player = main.players.of(2);
        assert!(!producer.is_closed());
        drop(handle);
        assert!(producer.is_closed(), "whoever has it for the moment");
        assert_eq!(main.cancelled(), [2]);
        drop(player);

        // One that is over isn't.
        let handle = main.player(3, MediaPreload::Auto);
        let _producer = main.respond_all(3, RATE);
        main.request_urls.answered(3);
        drop(handle);
        assert_eq!(main.cancelled(), [0; 0]);
    }

    #[test]
    fn a_response_that_is_no_file() {
        for status in [199, 304, 404, 500] {
            let main = Main::new();
            let _handle = main.player(1, MediaPreload::Auto);
            let mut head = head(&[]);
            head.status = status;
            head.tainting = ResponseTainting::Opaque;
            let player = main.players.of(1).unwrap();
            assert!(!player.takes(&head));
            player.refuse();
            assert_eq!(main.cancelled(), [1]);
            let opaque = MediaPlayerEvent::Failed(MediaFailure {
                network: false,
                message: String::new(),
                opaque: true,
            });
            assert_eq!(main.next().1, [opaque]);
        }
        // Nor is there one if there is no response.
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Auto);
        main.players.of(1).unwrap().respond_end(false);
        assert_eq!(main.next().1, [failed(false, "")]);
    }

    #[test]
    fn a_file_that_cant_be_played() {
        for (file, complete, message) in [
            (
                &b"no file of sound, as anybody can see"[..],
                true,
                "DEMUXER_ERROR_COULD_NOT_OPEN",
            ),
            (b"RIFF", false, ""),
        ] {
            let main = Main::new();
            let _handle = main.player(1, MediaPreload::Auto);
            let producer = main.respond(1, file.to_vec(), None);
            drop(producer);
            main.players.of(1).unwrap().respond_end(complete);
            let failed = failed(false, message);
            assert_eq!(main.until(&failed), [failed]);
            assert_eq!(main.cancelled(), [1]);
        }
    }

    #[test]
    fn a_file_that_breaks_off_while_it_plays() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        handle.play();
        let file = wav(2 * RATE);
        let producer = main.respond(1, file[..file.len() / 2].to_vec(), Some(file.len()));
        while handle.position() == 0.0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(producer);
        main.players.of(1).unwrap().respond_end(false);
        main.until(&failed(true, "PIPELINE_ERROR_READ"));
        assert_eq!(main.cancelled(), [1]);
        // It stays where it was.
        let position = handle.position();
        assert!(position > 0.0 && position <= 1.0, "{position}");
        assert_eq!(handle.buffered(), [(0.0, 1.0)]);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(handle.position(), position);
    }

    // --- The download -------------------------------------------------------

    /// A download that starts with `first`, and is `len` long.
    fn download(main: &Main, first: Vec<u8>, len: Option<u64>) -> (Producer, Arc<Download>) {
        let (mut producer, consumer) = data_pipe::create(4 * AHEAD);
        producer.try_write(first.into()).unwrap();
        let teller = Teller {
            scheduler: Arc::downgrade(&main.receiver.scheduler),
            request_id: 1,
        };
        (producer, Download::start(consumer, len, teller))
    }

    /// Whether it loads, as was told since that was last asked.
    fn told(main: &Main) -> Vec<bool> {
        std::iter::from_fn(|| main.receiver.scheduler.try_next(TaskQueues::ALL))
            .map(|task| match task {
                MainThreadTask::Media {
                    request_id: 1,
                    event: MediaEvent::Loading(loading),
                } => loading,
                _ => panic!("a task of another kind"),
            })
            .collect()
    }

    fn read(download: &Download, position: u64, count: usize) -> Result<Vec<u8>, ReadError> {
        let mut buffer = vec![0; count];
        let count = download.read(position, &mut buffer)?;
        buffer.truncate(count);
        Ok(buffer)
    }

    #[test]
    fn a_file_is_read_as_it_comes() {
        let main = Main::new();
        let (mut producer, download) = download(&main, b"abc".to_vec(), None);
        assert_eq!(download.byte_len(), None);
        assert_eq!(download.available(0), 3);
        assert_eq!(read(&download, 0, 2), Ok(b"ab".to_vec()));
        // What was read is gone.
        assert_eq!([0, 2, 3, 9].map(|at| download.available(at)), [0, 3, 3, 9]);
        assert_eq!(read(&download, 2, 2), Ok(b"c".to_vec()));
        let more = std::thread::scope(|scope| {
            let more = scope.spawn(|| read(&download, 3, 2));
            producer.try_write(Bytes::from_static(b"de")).unwrap();
            more.join().unwrap()
        });
        assert_eq!(more, Ok(b"de".to_vec()));
        assert_eq!(download.downloaded(), None);
        // Its end is known by both: there may be more in the pipe.
        producer.try_write(Bytes::from_static(b"f")).unwrap();
        download.end(End::Complete);
        assert_eq!(read(&download, 5, 2), Ok(b"f".to_vec()));
        assert_eq!(download.lock().over(), None);
        let end = std::thread::scope(|scope| {
            let end = scope.spawn(|| read(&download, 6, 2));
            drop(producer);
            end.join().unwrap()
        });
        assert_eq!(end, Ok(Vec::new()));
        assert_eq!(download.downloaded(), Some(1.0));
        assert_eq!(told(&main), [false]);
    }

    /// The main thread may be long in saying so.
    #[test]
    fn a_file_ends_where_its_head_says() {
        let main = Main::new();
        let (_producer, download) = download(&main, b"abc".to_vec(), Some(3));
        assert_eq!(download.byte_len(), Some(3));
        assert_eq!(download.downloaded(), Some(1.0));
        assert_eq!(read(&download, 0, 9), Ok(b"abc".to_vec()));
        assert_eq!(read(&download, 3, 9), Ok(Vec::new()));
        assert_eq!(told(&main), [true; 0]);
    }

    #[test]
    fn a_download_that_breaks_off_is_read_as_far_as_it_came() {
        let main = Main::new();
        let (producer, download) = download(&main, b"abc".to_vec(), Some(6));
        assert_eq!(download.downloaded(), Some(0.5));
        drop(producer);
        download.end(End::Failed(ReadError::Network));
        // How it ended first is how it did.
        download.end(End::Complete);
        assert_eq!(read(&download, 0, 9), Ok(b"abc".to_vec()));
        assert_eq!(read(&download, 3, 9), Err(ReadError::Network));
        // The player says so.
        assert_eq!(told(&main), [true; 0]);
    }

    #[test]
    fn a_download_that_isnt_wanted_any_more() {
        let main = Main::new();
        let (producer, download) = download(&main, b"abc".to_vec(), Some(6));
        assert_eq!(read(&download, 0, 9), Ok(b"abc".to_vec()));
        let waits = std::thread::scope(|scope| {
            let waits = scope.spawn(|| read(&download, 3, 9));
            // It is most likely waiting by then; it is told either way.
            std::thread::sleep(Duration::from_millis(10));
            download.abort();
            waits.join().unwrap()
        });
        assert_eq!(waits, Err(ReadError::Aborted));
        assert!(producer.is_closed());
        assert_eq!(download.downloaded(), Some(0.5), "it came, though");

        let (_producer, download) = self::download(&main, b"abc".to_vec(), Some(3));
        download.abort();
        assert_eq!(read(&download, 0, 9), Err(ReadError::Aborted));

        // Nor is the end of it, which is known.
        let (_producer, download) = self::download(&main, b"abc".to_vec(), Some(3));
        assert_eq!(read(&download, 0, 9), Ok(b"abc".to_vec()));
        download.abort();
        assert_eq!(read(&download, 3, 9), Err(ReadError::Aborted));
    }

    #[test]
    fn a_read_that_is_interrupted_can_be_done_again() {
        let main = Main::new();
        let (_producer, download) = download(&main, b"abc".to_vec(), Some(6));
        assert_eq!(read(&download, 0, 2), Ok(b"ab".to_vec()));
        download.interrupt(true);
        // Though there is some.
        assert_eq!(read(&download, 2, 9), Err(ReadError::Interrupted));
        download.interrupt(false);
        assert_eq!(read(&download, 2, 9), Ok(b"c".to_vec()));
        let waits = std::thread::scope(|scope| {
            let waits = scope.spawn(|| read(&download, 3, 9));
            // It is most likely waiting by then; it is told either way.
            std::thread::sleep(Duration::from_millis(10));
            download.interrupt(true);
            waits.join().unwrap()
        });
        assert_eq!(waits, Err(ReadError::Interrupted));
    }

    #[test]
    fn no_more_is_downloaded_than_is_played_soon() {
        let main = Main::new();
        let all = 3 * AHEAD;
        let len = u64::try_from(all).unwrap();
        let (_producer, download) = download(&main, vec![7; all], Some(len));
        let third = Some(1.0 / 3.0);
        assert_eq!(download.downloaded(), third);
        assert_eq!(told(&main), [false]);
        // As much as half of it is there yet.
        let mut at = 0;
        let mut read_on = |count: usize| {
            let mut left = count;
            while left > 0 {
                let read = read(&download, at, left).unwrap().len();
                at += u64::try_from(read).unwrap();
                left -= read;
            }
        };
        read_on(AHEAD / 2);
        assert_eq!(download.downloaded(), third);
        assert_eq!(told(&main), [true; 0]);
        read_on(1);
        // As much came as was read, both within one read.
        let come = AHEAD + AHEAD / 2 + 1;
        assert_eq!(download.downloaded(), Some(come as f64 / all as f64));
        assert_eq!(told(&main), [true; 0]);
        read_on(AHEAD);
        read_on(AHEAD);
        assert_eq!(download.downloaded(), Some(1.0));
        assert_eq!(
            told(&main).last(),
            Some(&true),
            "till it is said to be over"
        );
        download.end(End::Complete);
        assert_eq!(told(&main), [false]);
    }

    #[test]
    fn how_long_a_body_is() {
        let len = |headers: &[(&str, &str)]| body_len(&head(headers));
        assert_eq!(len(&[]), None);
        assert_eq!(len(&[("content-length", " 12 ")]), Some(12));
        assert_eq!(len(&[("content-length", "-1")]), None);
        assert_eq!(
            len(&[("content-encoding", "Identity"), ("content-length", "12")]),
            Some(12)
        );
        assert_eq!(
            len(&[("content-encoding", "gzip"), ("content-length", "12")]),
            None
        );
    }
}
