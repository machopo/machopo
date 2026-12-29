//! The players of the page's media elements (Blink's `WebMediaPlayerImpl`): each has a
//! [`media::Player`], and an element that is told what becomes of it ([`Playback`]). One
//! plays what its page gives it (`media_source`), any other a file ([`FilePlayer`]), of
//! which it has a [`Download`].
//!
//! The file's bytes don't pass through the main thread: they are taken out of
//! the response's pipe on the thread they arrive on, and read by the player on
//! its own. What becomes of either is told to the main thread in tasks
//! ([`MediaEvent`]), as an element changes there alone; and it sends the
//! requests.
//!
//! Each has a `Range`, the first `bytes=0-`: a server that has parts answers it
//! with a `206`, and need not say in another way that it has them. What the
//! download needs later is asked for of the URL that the first was redirected
//! to, and has to be of the same file.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use base::budget::Budget;
use compositor::{SharedImages, VideoMemory};
use dom::{
    MediaDecoders, MediaFailure, MediaPlayerEvent, MediaPreload, MediaReadyState, NodeId,
    PlaybackQuality, VideoPicture,
};
use ipc::TimeTicks;
use ipc::data_pipe::Consumer;
use media::{
    AudioSink, AudioSinkFactory, AudioSource, DataSource, Decoders, Download, DownloadClient,
    DownloadEvent, Error, FileInfo, MAX_KEPT, MAX_MEDIA_THREADS, MediaThreads, Player,
    PlayerClient, PlayerEvent, Preload, Ranges, Ready, VideoRotation,
};
use protocol::audio::AudioFormat;
use protocol::control_channel::BrowserSender;
use protocol::network::{ResourceRequest, ResponseHead, ResponseTainting};
use protocol::video_decoder::VideoCodec;
use protocol::viz::VideoStreamId;
use protocol::{BoundedUrl, LocalFrameToken};
use site::mixed_content::ResourceKind;

use super::media_source::PagePlayer;
use crate::compositing::ShownVideo;
use crate::loader::RequestUrls;
use crate::resource_timing::LoadEnd;
use crate::task_queue::MainThreadScheduler;
use crate::video_decoder::GpuVideoDecoders;
use crate::video_output::VideoOutput;

/// How long one that was paused keeps the connection its file comes by, though
/// there is enough of that (as Chromium's): it may be played on in a moment. One
/// that never played doesn't: a server has six for a page, and a page may have
/// many files.
const KEEPS_CONNECTION: Duration = Duration::from_secs(15);

/// Which decoders players have (Chromium's `RenderMediaClient`): `own`, those of this
/// process, and those that it has in the GPU process.
pub(super) fn decoders(own: Decoders, in_gpu_process: Option<&GpuVideoDecoders>) -> MediaDecoders {
    let can_decode = |codec| in_gpu_process.is_some_and(|decoders| decoders.can_decode(codec));
    MediaDecoders {
        aac: own.aac,
        h264: own.h264 || can_decode(VideoCodec::H264),
    }
}

/// What becomes of a player or its file, for the main thread to tell the
/// element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MediaEvent {
    /// After it was sent elsewhere so many times.
    Player(u32, PlayerEvent),
    /// Whether more of the file is being downloaded: it isn't if there is
    /// enough for now, or it is all there.
    Loading(bool),
    /// Another part of the file is to be asked for.
    Wanted,
    /// It was paused so long, or there was enough of it, that others may have
    /// its connection: if this was the last time that it was so.
    Rested(u32),
    /// There is no such file.
    NoFile,
    /// It is to play what its page gives it.
    Begins,
    /// Its pictures go to this stream from now on.
    Stream(VideoStreamId),
}

/// When something will be on the screen, by either clock.
#[derive(Clone, Copy)]
struct SeenAt(TimeTicks, Instant);

impl SeenAt {
    fn now() -> Self {
        Self(TimeTicks::now(), Instant::now())
    }

    /// Of a frame that is made now, of those for a display that refreshes `at`
    /// that time and each `interval` from there: at the first of its refreshes
    /// still to come.
    fn refresh(at: TimeTicks, interval: Duration) -> Self {
        let Self(now, instant) = Self::now();
        let late = now.saturating_since(at);
        let ahead = if late.is_zero() {
            at.saturating_since(now)
        } else {
            let since_last = late.as_nanos().checked_rem(interval.as_nanos());
            let since_last = since_last.and_then(|nanos| u64::try_from(nanos).ok());
            interval.saturating_sub(Duration::from_nanos(since_last.unwrap_or_default()))
        };
        Self(
            now.checked_add(ahead).unwrap_or(now),
            instant.checked_add(ahead).unwrap_or(instant),
        )
    }
}

/// The renderer's players.
// Shared (`Rc`) by the render thread, which gives them their responses, and the
// local roots' load sinks, which make them.
#[derive(Clone)]
pub(super) struct MediaPlayers(Rc<Shared>);

struct Shared {
    threads: MediaThreads,
    /// What all files together have for what is kept of them.
    budget: Arc<Budget>,
    /// What all pictures together have on the GPU.
    video_memory: Arc<VideoMemory>,
    // No borrow of these outlasts one operation of the map: an element may let
    // go of its player in any operation of the DOM's.
    /// By their numbers, till their elements have no more use for them.
    players: RefCell<HashMap<u64, ElementPlayer>>,
    /// Those of files, by the last request each has sent for its.
    by_request: RefCell<HashMap<u64, Rc<FilePlayer>>>,
    /// What is drawn now, while a frame is made.
    frame: Cell<Option<SeenAt>>,
}

impl Default for MediaPlayers {
    fn default() -> Self {
        Self(Rc::new(Shared {
            threads: MediaThreads::new(MAX_MEDIA_THREADS),
            budget: Arc::new(Budget::new(MAX_KEPT)),
            video_memory: VideoMemory::new(),
            players: RefCell::default(),
            by_request: RefCell::default(),
            frame: Cell::new(None),
        }))
    }
}

/// What a player asks for its file with.
pub(super) struct MediaRequest {
    /// Without the `Range` that each has ([`all_from`](Self::all_from)).
    pub(super) request: ResourceRequest,
    pub(super) origin: dom_api::FetchOrigin,
    pub(super) to_browser: BrowserSender,
    pub(super) network_agent: Rc<super::network_agent::NetworkAgent>,
    pub(super) request_urls: RequestUrls,
}

impl MediaRequest {
    /// What asks for all of the file from byte `from` on.
    pub(super) fn all_from(&self, from: u64) -> ResourceRequest {
        let mut request = self.request.clone();
        let range = format!("bytes={from}-");
        request.headers.push(("Range".to_owned(), range));
        request
    }
}

impl MediaPlayers {
    /// The player for `load`, an element's of `local_root`, whose file `request` is about
    /// to ask for as `id`: its number, too. Its requests end as the element drops it.
    pub(super) fn create(
        &self,
        load: &dom::MediaLoad,
        (id, local_root): (u64, LocalFrameToken),
        request: MediaRequest,
        scheduler: &Arc<MainThreadScheduler>,
    ) -> Box<dyn dom::MediaPlayer> {
        let player = Rc::new(FilePlayer {
            playback: self.playback(load, (id, local_root), scheduler),
            budget: Arc::clone(&self.0.budget),
            request,
            request_id: Cell::new(id),
            asked: Cell::new(0),
            file: RefCell::new(None),
            download: RefCell::new(None),
            preload: Cell::new(preload(load.preload)),
            played: Cell::new(false),
            rests: Cell::new(0),
            head: RefCell::new(None),
            duration: Cell::new(f64::NAN),
            downloading: Cell::new(true),
            told_downloading: Cell::new(true),
        });
        let mut by_request = self.0.by_request.borrow_mut();
        by_request.insert(id, Rc::clone(&player));
        drop(by_request);
        self.handle(ElementPlayer::File(player))
    }

    /// The same, for a `load` that is of no file: its page gives it. It is begun in a
    /// task ([`MediaEvent::Begins`]), as whoever asks for it has no pictures' memory at
    /// hand; it may be given something before that.
    pub(super) fn create_of_page(
        &self,
        load: &dom::MediaLoad,
        (id, local_root): (u64, LocalFrameToken),
        scheduler: &Arc<MainThreadScheduler>,
    ) -> Box<dyn dom::MediaPlayer> {
        let playback = self.playback(load, (id, local_root), scheduler);
        playback.teller().tell(MediaEvent::Begins);
        let player = Rc::new(PagePlayer::new(playback));
        self.handle(ElementPlayer::Page(player))
    }

    fn handle(&self, player: ElementPlayer) -> Box<dyn dom::MediaPlayer> {
        let mut players = self.0.players.borrow_mut();
        players.insert(player.playback().id, player.clone());
        drop(players);
        Box::new(Handle {
            player,
            players: self.clone(),
        })
    }

    fn playback(
        &self,
        load: &dom::MediaLoad,
        (id, local_root): (u64, LocalFrameToken),
        scheduler: &Arc<MainThreadScheduler>,
    ) -> Playback {
        Playback {
            id,
            element: load.element,
            load: load.player,
            document: load.document,
            local_root,
            threads: self.0.threads.clone(),
            is_video: load.is_video,
            stream: Cell::new(None),
            rotation: Cell::new(None),
            video_memory: Arc::clone(&self.0.video_memory),
            scheduler: Arc::downgrade(scheduler),
            volume: Cell::new(1.0),
            speed: Cell::new((1.0, true)),
            looping: Cell::new(false),
            playing: Cell::new(false),
            seeks: Cell::new(0),
            rounds: Cell::new(0),
            started: RefCell::new(None),
            picture: RefCell::new(None),
            opaque: Cell::new(false),
            ready: Cell::new(None),
        }
    }

    pub(super) fn player(&self, id: u64) -> Option<ElementPlayer> {
        self.0.players.borrow().get(&id).cloned()
    }

    /// What shows the pictures of the videos of `local_root`'s frames, by element.
    pub(super) fn videos(&self, local_root: LocalFrameToken) -> HashMap<NodeId, ShownVideo> {
        let players = self.0.players.borrow();
        let playbacks = players.values().map(ElementPlayer::playback);
        let its = playbacks.filter(|player| player.local_root == local_root);
        its.filter_map(|player| {
            let shown = ShownVideo {
                stream: player.stream.get()?,
                rotation: player.rotation.get()?,
            };
            Some((player.element, shown))
        })
        .collect()
    }

    /// A frame is made from now on, which will be on the screen `seen_at` that time,
    /// or by as many `interval`s later as this thread is late: until
    /// [`frame_made`](Self::frame_made) script has the pictures that are seen then,
    /// each time the same.
    ///
    /// Not an interval from now, which is a little sooner or later each time: of a
    /// video with as many pictures as there are frames, some would come twice, and
    /// as many never.
    pub(super) fn make_frame(&self, seen_at: TimeTicks, interval: Duration) {
        let seen = SeenAt::refresh(seen_at, interval);
        self.0.frame.set(Some(seen));
    }

    pub(super) fn frame_made(&self) {
        self.0.frame.set(None);
        for player in self.0.players.borrow().values() {
            // Its decoder may have only so many.
            player.playback().picture.take();
        }
    }

    /// The one whose file request `request_id` is for.
    pub(super) fn of(&self, request_id: u64) -> Option<Rc<FilePlayer>> {
        self.0.by_request.borrow().get(&request_id).cloned()
    }

    /// Ends `player`'s request, as another part of its file is wanted, and makes
    /// that one, `request_id`; none if it isn't wanted any more.
    pub(super) fn ask_again(
        &self,
        player: &Rc<FilePlayer>,
        request_id: u64,
    ) -> Option<ResourceRequest> {
        player.cancel();
        let request = player.next_request()?;
        let before = player.request_id.replace(request_id);
        let mut by_request = self.0.by_request.borrow_mut();
        by_request.remove(&before);
        by_request.insert(request_id, Rc::clone(player));
        Some(request)
    }
}

/// What an element has of its player.
struct Handle {
    player: ElementPlayer,
    players: MediaPlayers,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let shared = &self.players.0;
        let playback = self.player.playback();
        shared.players.borrow_mut().remove(&playback.id);
        // Now, whoever has it for the moment.
        let started = playback.started.borrow_mut().take();
        drop(started);
        if let ElementPlayer::File(file) = &self.player {
            let request_id = file.request_id.get();
            shared.by_request.borrow_mut().remove(&request_id);
            let download = file.download.borrow_mut().take();
            drop(download);
            file.cancel();
        }
    }
}

/// An element's player.
#[derive(Clone)]
pub(super) enum ElementPlayer {
    File(Rc<FilePlayer>),
    Page(Rc<PagePlayer>),
}

impl ElementPlayer {
    pub(super) fn playback(&self) -> &Playback {
        match self {
            Self::File(file) => &file.playback,
            Self::Page(page) => &page.playback,
        }
    }

    /// `event`, as the element is to be told of it.
    pub(super) fn events(&self, event: MediaEvent) -> Vec<MediaPlayerEvent> {
        match self {
            Self::File(file) => file.events(event),
            Self::Page(page) => page.events(event).into_iter().collect(),
        }
    }
}

/// What all players have, whatever they play. Before there is something to play, one only
/// keeps what it is to do.
pub(super) struct Playback {
    /// Its number.
    id: u64,
    pub(super) element: NodeId,
    /// Which of the element's loads it is of.
    pub(super) load: u64,
    pub(super) document: NodeId,
    pub(super) local_root: LocalFrameToken,
    pub(super) threads: MediaThreads,
    /// Its pictures are to be seen.
    is_video: bool,
    /// Where they go, and how they are turned, once known.
    stream: Cell<Option<VideoStreamId>>,
    rotation: Cell<Option<VideoRotation>>,
    video_memory: Arc<VideoMemory>,
    scheduler: Weak<MainThreadScheduler>,
    volume: Cell<f32>,
    /// How many times its speed, and whether its pitch is kept.
    speed: Cell<(f64, bool)>,
    looping: Cell<bool>,
    playing: Cell<bool>,
    /// How often it was sent elsewhere.
    seeks: Cell<u32>,
    /// How often it has started again since then, as it was told.
    rounds: Cell<u32>,
    /// Once there is something to play.
    pub(super) started: RefCell<Option<Player>>,
    /// What script had in the frame that is made.
    picture: RefCell<Option<VideoPicture>>,
    /// It is of another origin, and the page may know nothing of it.
    opaque: Cell<bool>,
    /// How much there is, as the player last said.
    ready: Cell<Option<Ready>>,
}

impl Playback {
    fn teller(&self) -> Teller {
        Teller {
            scheduler: self.scheduler.clone(),
            player: self.id,
        }
    }

    /// There is something to play: `new` makes what plays it, with its ways out for sound
    /// and pictures. Those are made by `images`, those of the page's compositor.
    pub(super) fn start(
        &self,
        images: Option<Arc<SharedImages>>,
        new: impl FnOnce(
            Arc<dyn AudioSinkFactory>,
            Option<media::VideoOutput>,
            Box<dyn PlayerClient>,
        ) -> Player,
    ) {
        let Some(scheduler) = self.scheduler.upgrade() else {
            return;
        };
        let sinks: Arc<dyn AudioSinkFactory> = match scheduler.audio_output() {
            Some(output) => Arc::new(output.clone()),
            None => Arc::new(NoOutput),
        };
        let to_main = self.teller();
        let video = self.is_video.then(|| media::VideoOutput {
            sinks: Arc::new(VideoOutput {
                images,
                memory: Arc::clone(&self.video_memory),
                on_open: Box::new(move |stream| to_main.tell(MediaEvent::Stream(stream))),
            }),
            decoders: scheduler
                .video_decoders()
                .map_or_else(Vec::new, GpuVideoDecoders::factories),
            own: Arc::new(media::OwnVideoDecoders),
        });
        let player = new(sinks, video, Box::new(self.teller()));
        player.set_volume(self.volume.get());
        let (rate, preserves_pitch) = self.speed.get();
        player.set_playback_rate(rate, preserves_pitch);
        player.set_loop(self.looping.get());
        if self.playing.get() {
            player.play();
        }
        *self.started.borrow_mut() = Some(player);
    }

    /// `event`, which its player said after it was sent elsewhere `seeks` times, as the
    /// element is to be told of it, if it is.
    pub(super) fn told(&self, seeks: u32, event: PlayerEvent) -> Option<MediaPlayerEvent> {
        Some(match event {
            // Of where it was before.
            PlayerEvent::Ready(_) | PlayerEvent::StartsAgain { .. } | PlayerEvent::Ended { .. }
                if seeks != self.seeks.get() =>
            {
                return None;
            }
            PlayerEvent::Metadata {
                duration,
                video,
                has_sound,
            } => {
                self.ready.set(Some(Ready::Metadata));
                self.rotation.set(video.map(|video| video.rotation));
                MediaPlayerEvent::Metadata {
                    // Of a file that may go on for ever, for all that is known.
                    duration: duration.unwrap_or(f64::INFINITY),
                    video: video.map(|video| video.size),
                    has_sound,
                }
            }
            PlayerEvent::Resized(size) => MediaPlayerEvent::Resized(size),
            PlayerEvent::Duration(duration) => MediaPlayerEvent::Duration(duration),
            PlayerEvent::Ready(ready) => {
                self.ready.set(Some(ready));
                MediaPlayerEvent::Ready(match ready {
                    Ready::Metadata => MediaReadyState::Metadata,
                    Ready::Current => MediaReadyState::CurrentData,
                    Ready::Future => MediaReadyState::FutureData,
                    Ready::Enough => MediaReadyState::EnoughData,
                })
            }
            // If it wasn't paused before that, or ran out.
            PlayerEvent::StartsAgain { .. } => {
                let started = self.started.borrow();
                let now = TimeTicks::now();
                let rounds = started.as_ref().map_or(0, |player| player.rounds(now));
                if self.rounds.replace(rounds) == rounds {
                    return None;
                }
                MediaPlayerEvent::StartedAgain
            }
            PlayerEvent::Ended { .. } => MediaPlayerEvent::Ended,
            PlayerEvent::Error(error) => MediaPlayerEvent::Failed(self.failure(error)),
        })
    }

    /// Its pictures go to `stream` from now on: its page shows it from its next frame on.
    pub(super) fn shown_by(&self, stream: VideoStreamId) {
        self.stream.set(Some(stream));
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

/// The player of a file. There is something to play once its response has come.
pub(super) struct FilePlayer {
    pub(super) playback: Playback,
    budget: Arc<Budget>,
    pub(super) request: MediaRequest,
    /// The last one sent, and from where on it asked for the file.
    request_id: Cell<u64>,
    asked: Cell<u64>,
    /// Which file it is, once its first response has come, and what is there of it.
    file: RefCell<Option<File>>,
    download: RefCell<Option<Arc<Download>>>,
    preload: Cell<Preload>,
    /// It plays, or has before.
    played: Cell<bool>,
    /// How often there was enough of the file while it didn't play.
    rests: Cell<u32>,
    /// Kept for DevTools.
    head: RefCell<Option<Box<ResponseHead>>>,
    duration: Cell<f64>,
    /// Whether the file is being downloaded, and whether the element was told.
    downloading: Cell<bool>,
    told_downloading: Cell<bool>,
}

impl FilePlayer {
    /// What its file is asked for by, if it hasn't changed since.
    pub(super) fn url(&self) -> String {
        let file = self.file.borrow();
        let url = file.as_ref().map(|file| &file.url);
        url.unwrap_or(&self.request.request.url).as_str().to_owned()
    }

    /// What its file is, for the page's console.
    pub(super) fn resource_kind(&self) -> ResourceKind {
        if self.playback.is_video {
            ResourceKind::Video
        } else {
            ResourceKind::Audio
        }
    }

    /// Whether its last request may be redirected to `url`. The first may be led
    /// anywhere; later ones ask for a part of what that one found, and the parts
    /// of a file are to come from one origin.
    pub(super) fn may_be_redirected_to(&self, url: &str) -> bool {
        let file = self.file.borrow();
        let Some(Ok(from)) = file.as_ref().map(|file| url::Url::parse(file.url.as_str())) else {
            return true;
        };
        url::Url::parse(url).is_ok_and(|to| to.origin() == from.origin())
    }

    /// The head of its last request's response has come, and its body comes in
    /// `pipe`. If it isn't its file's, it is given back. Its pictures are made by
    /// `images`, those of the page's compositor.
    pub(super) fn respond(
        &self,
        head: Box<ResponseHead>,
        pipe: Consumer,
        images: Option<Arc<SharedImages>>,
    ) -> Result<(), Box<ResponseHead>> {
        // As one that comes from there directly may not be, once it was.
        let opaque = head.tainting == ResponseTainting::Opaque;
        let was_opaque = self.playback.opaque.get();
        self.playback.opaque.set(was_opaque || opaque);
        let Some(part) = Part::of(&head, self.asked.get()) else {
            return Err(head);
        };
        let download = self.download.borrow().clone();
        if let Some(download) = download {
            let same_len = match (part.len, download.byte_len()) {
                (Some(len), Some(known)) => len == known,
                _ => true,
            };
            let file = self.file.borrow();
            if !same_len || !file.as_ref().is_some_and(|file| file.is_of(&head)) {
                return Err(head);
            }
            download.respond(pipe, part.at, part.ranges);
        } else if let Some(file) = File::of(&head) {
            self.start(file, &part, pipe, images);
        } else {
            return Err(head);
        }
        *self.head.borrow_mut() = Some(head);
        Ok(())
    }

    fn start(&self, file: File, part: &Part, pipe: Consumer, images: Option<Arc<SharedImages>>) {
        let url = file.url.as_str();
        let info = FileInfo {
            len: part.len,
            local: !["http:", "https:"].iter().any(|of| url.starts_with(of)),
        };
        *self.file.borrow_mut() = Some(file);
        let teller = self.playback.teller();
        let download = Download::new(info, &self.budget, Box::new(teller));
        download.respond(pipe, part.at, part.ranges);
        *self.download.borrow_mut() = Some(Arc::clone(&download));
        self.playback.start(images, |sinks, video, client| {
            let threads = &self.playback.threads;
            Player::new(download, sinks, video, threads, self.preload.get(), client)
        });
    }

    /// What it wants is not to be had.
    pub(super) fn is_not_answered(&self) {
        // From where on is said to nobody.
        self.next_request();
        self.respond_end(false);
    }

    /// The response isn't its file's: there is none, if it was the first,
    /// whatever the response has in it.
    pub(super) fn refuse(&self) {
        self.cancel();
        self.respond_end(false);
    }

    /// The head of its last request's response, once: for whoever is told how
    /// that ends.
    pub(super) fn take_head(&self) -> Option<Box<ResponseHead>> {
        self.head.borrow_mut().take()
    }

    /// No more of the response comes: it has, all of it, or it broke off, or
    /// there never was one.
    pub(super) fn respond_end(&self, complete: bool) {
        match &*self.download.borrow() {
            Some(download) => download.end(complete),
            None => self.playback.teller().tell(MediaEvent::NoFile),
        }
    }

    /// What asks for the part of its file that is wanted now, if one is.
    fn next_request(&self) -> Option<ResourceRequest> {
        let (download, file) = (self.download.borrow(), self.file.borrow());
        let url = file.as_ref()?.url.clone();
        let from = download.as_ref()?.next_request()?;
        self.asked.set(from);
        let mut request = self.request.all_from(from);
        request.url = url;
        Some(request)
    }

    /// It doesn't play, or there is enough of its file for now: if both are so,
    /// its connection is for others, soon.
    ///
    /// Not before it is known what enough is, though: that depends on how much of
    /// the file a second has, which its player says before there is as much as it
    /// loads for (as Chromium's `OnBufferingHaveEnough`).
    fn rest(&self) {
        let playback = &self.playback;
        if playback.playing.get() || !playback.has_what_it_loads_for() {
            return;
        }
        let rests = self.rests.get().wrapping_add(1);
        self.rests.set(rests);
        if !self.played.get() {
            self.let_go();
        } else if let Some(scheduler) = playback.scheduler.upgrade() {
            let at = Instant::now().checked_add(KEEPS_CONNECTION);
            scheduler.post_media_event(playback.id, MediaEvent::Rested(rests), at);
        }
    }

    fn let_go(&self) {
        let download = self.download.borrow();
        if download.as_ref().is_some_and(|download| download.let_go()) {
            self.cancel();
        }
    }

    /// No more of what its last request brings is wanted.
    fn cancel(&self) {
        // Otherwise it is all there, or its local root is gone, and its requests
        // with it.
        let id = self.request_id.get();
        if self.request.request_urls.owner(id).is_some() {
            let head = self.take_head();
            let end = LoadEnd::stopped(head.as_deref());
            self.request.request_urls.timings.ended(id, &end);
            super::documents::cancel_request(
                &self.request.to_browser,
                &self.request.network_agent,
                &self.request.request_urls,
                id,
                false,
            );
        }
    }

    /// `event`, as the element is to be told of it.
    fn events(&self, event: MediaEvent) -> Vec<MediaPlayerEvent> {
        let mut events = Vec::new();
        match event {
            MediaEvent::Player(seeks, event) => {
                let told = self.playback.told(seeks, event);
                match told {
                    Some(
                        MediaPlayerEvent::Metadata { duration, .. }
                        | MediaPlayerEvent::Duration(duration),
                    ) => self.duration.set(duration),
                    Some(MediaPlayerEvent::Ready(_)) => self.rest(),
                    Some(MediaPlayerEvent::Failed(_)) => {
                        // It stays where it is.
                        if let Some(download) = &*self.download.borrow() {
                            download.abort();
                        }
                        self.cancel();
                    }
                    _ => {}
                }
                events.extend(told);
            }
            MediaEvent::NoFile => events.push(MediaPlayerEvent::Failed(MediaFailure {
                network: false,
                message: String::new(),
                opaque: self.playback.opaque.get(),
            })),
            MediaEvent::Loading(downloading) => {
                self.downloading.set(downloading);
                if !downloading {
                    if let Some(player) = &*self.playback.started.borrow() {
                        player.loaded();
                    }
                    self.rest();
                }
            }
            MediaEvent::Rested(rests) => {
                if !self.playback.playing.get() && rests == self.rests.get() {
                    self.let_go();
                }
            }
            // Whoever sends requests sees to it.
            MediaEvent::Wanted => {}
            MediaEvent::Stream(stream) => self.playback.shown_by(stream),
            // It begins as its response comes.
            MediaEvent::Begins => {}
        }
        // That no more comes isn't told before what follows from all that has:
        // an element whose file isn't loading may be collected, if nobody has
        // it.
        let told = self.told_downloading.get();
        let is_to_have_more = told && !self.playback.has_what_it_loads_for();
        let downloading = self.downloading.get() || is_to_have_more;
        if downloading != told {
            self.told_downloading.set(downloading);
            events.push(MediaPlayerEvent::Loading(downloading));
        }
        events
    }

    /// Up to its end, or, if nobody knows where that is, to where it has come.
    fn seekable(&self) -> Option<(f64, f64)> {
        let duration = self.duration.get();
        if duration.is_nan() {
            // The element hasn't been told of it yet.
            return None;
        }
        let started = self.playback.started.borrow();
        let (from, to) = started.as_ref()?.reach()?;
        Some((from, if duration.is_finite() { duration } else { to }))
    }

    /// The parts of the file that are there, each taken for the same part of its
    /// time (Chromium's `BufferedDataSourceHostImpl`). Of one whose length isn't
    /// known, what it can go back to.
    fn buffered(&self) -> Vec<(f64, f64)> {
        let duration = self.duration.get();
        let (started, download) = (self.playback.started.borrow(), self.download.borrow());
        let (Some(player), Some(download)) = (&*started, &*download) else {
            return Vec::new();
        };
        let Some(len) = download.byte_len() else {
            return player.reach().into_iter().collect();
        };
        if !duration.is_finite() {
            return Vec::new();
        }
        let time = |byte: u64| byte as f64 / len as f64 * duration;
        let parts = download.parts().into_iter();
        parts
            .map(|part| (time(part.start), time(part.end)))
            .collect()
    }
}

impl dom::MediaPlayer for Handle {
    fn play(&self) {
        let playback = self.player.playback();
        playback.playing.set(true);
        if let Some(player) = &*playback.started.borrow() {
            player.play();
        }
        if let ElementPlayer::File(file) = &self.player {
            file.played.set(true);
        }
    }

    fn pause(&self) {
        let playback = self.player.playback();
        playback.playing.set(false);
        if let Some(player) = &*playback.started.borrow() {
            player.pause();
        }
        if let ElementPlayer::File(file) = &self.player {
            file.rest();
        }
    }

    fn set_volume(&self, volume: f64) {
        let volume = base::numerics::f32_from_f64(volume);
        let playback = self.player.playback();
        playback.volume.set(volume);
        if let Some(player) = &*playback.started.borrow() {
            player.set_volume(volume);
        }
    }

    fn set_playback_rate(&self, rate: f64, preserves_pitch: bool) {
        let playback = self.player.playback();
        playback.speed.set((rate, preserves_pitch));
        if let Some(player) = &*playback.started.borrow() {
            player.set_playback_rate(rate, preserves_pitch);
        }
    }

    /// What a page gives is there whatever is wanted of it.
    fn set_preload(&self, wanted: MediaPreload) {
        if let ElementPlayer::File(file) = &self.player {
            file.preload.set(preload(wanted));
            if let Some(player) = &*file.playback.started.borrow() {
                player.set_preload(preload(wanted));
            }
        }
    }

    fn set_loop(&self, looping: bool) {
        let playback = self.player.playback();
        playback.looping.set(looping);
        if let Some(player) = &*playback.started.borrow() {
            player.set_loop(looping);
        }
    }

    fn seek(&self, to: f64) {
        let playback = self.player.playback();
        if let Some(player) = &*playback.started.borrow() {
            playback.seeks.set(player.seek(to));
            playback.rounds.set(0);
            playback.ready.set(Some(Ready::Metadata));
        }
    }

    fn position(&self) -> f64 {
        let started = self.player.playback().started.borrow();
        let player = started.as_ref();
        player.map_or(0.0, |player| player.position(TimeTicks::now()))
    }

    fn seekable(&self) -> Option<(f64, f64)> {
        match &self.player {
            ElementPlayer::File(file) => file.seekable(),
            ElementPlayer::Page(page) => page.seekable(),
        }
    }

    fn buffered(&self) -> Vec<(f64, f64)> {
        match &self.player {
            ElementPlayer::File(file) => file.buffered(),
            ElementPlayer::Page(page) => page.buffered(),
        }
    }

    /// Of what its page gives it, the element knows without asking.
    fn take_progress(&self) -> bool {
        let ElementPlayer::File(file) = &self.player else {
            return false;
        };
        let download = file.download.borrow();
        let download = download.as_ref();
        download.is_some_and(|download| download.take_progress())
    }

    fn source(&self) -> Option<Box<dyn dom::MediaPlayerSource>> {
        match &self.player {
            ElementPlayer::File(_) => None,
            ElementPlayer::Page(page) => Some(PagePlayer::source(page)),
        }
    }

    fn quality(&self) -> PlaybackQuality {
        let started = self.player.playback().started.borrow();
        let quality = started.as_ref().map(|player| player.quality());
        let media::PlaybackQuality { total, dropped } = quality.unwrap_or_default();
        PlaybackQuality { total, dropped }
    }

    fn picture(&self) -> Option<VideoPicture> {
        let playback = self.player.playback();
        let mut kept = playback.picture.borrow_mut();
        if let Some(picture) = &*kept {
            return Some(picture.clone());
        }
        let frame = self.players.0.frame.get();
        let SeenAt(now, instant) = SeenAt::now();
        let SeenAt(at, seen_at) = frame.unwrap_or(SeenAt(now, instant));
        let started = playback.started.borrow();
        let seen = started.as_ref()?.picture(at)?;
        let picture = VideoPicture {
            image: seen.frame.image(),
            size: seen.frame.shown_size(),
            origin_clean: !playback.opaque.get(),
            number: seen.frame.number,
            time: seen.time.as_secs_f64(),
            seen_from: seen.due.and_then(|due| {
                if due > now {
                    return Some(seen_at);
                }
                instant.checked_sub(now.saturating_since(due))
            }),
            decoding: seen.frame.decoding,
        };
        if frame.is_some() {
            *kept = Some(picture.clone());
        }
        Some(picture)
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

fn header<'a>(head: &'a ResponseHead, wanted: &str) -> Option<&'a str> {
    let (_, value) = head.headers.iter().find(|(name, _)| name == wanted)?;
    Some(value.trim())
}

/// Which file a player's is.
struct File {
    /// Where the first request was led to: a later one goes there.
    url: BoundedUrl,
    etag: Option<String>,
    last_modified: Option<String>,
}

impl File {
    /// None if it can't be asked for again.
    fn of(head: &ResponseHead) -> Option<Self> {
        let value = |name| header(head, name).map(str::to_owned);
        Some(Self {
            url: BoundedUrl::try_new(&head.url).ok()?,
            etag: value("etag"),
            last_modified: value("last-modified"),
        })
    }

    /// Whether what `head` is of is this one still, for all it says.
    fn is_of(&self, head: &ResponseHead) -> bool {
        let same = |name, known: &Option<String>| {
            let (known, now) = (known.as_deref()?, header(head, name)?);
            Some(known == now)
        };
        same("etag", &self.etag)
            .or_else(|| same("last-modified", &self.last_modified))
            .unwrap_or(true)
    }
}

/// What a response has of a file.
#[derive(Debug, PartialEq)]
struct Part {
    /// Where it starts.
    at: u64,
    /// How long the file is, if the head says.
    len: Option<u64>,
    ranges: Ranges,
}

impl Part {
    /// As `head` says, which answers a request for all from `asked` on. None if
    /// it isn't of the file, or not what was asked for.
    fn of(head: &ResponseHead, asked: u64) -> Option<Self> {
        // It was asked not to be encoded, but who knows. What it says of its
        // length is of what came over the wire then.
        let coding = header(head, "content-encoding").unwrap_or("identity");
        let plain = coding.eq_ignore_ascii_case("identity");
        if head.status == 206 {
            let (at, len) = content_range(header(head, "content-range")?)?;
            return (plain && at <= asked).then_some(Self {
                at,
                len,
                ranges: Ranges::Yes,
            });
        }
        let len = header(head, "content-length").filter(|_| plain);
        let ranges = match header(head, "accept-ranges") {
            // It didn't.
            _ if asked > 0 => Ranges::No,
            Some("bytes") => Ranges::Yes,
            Some("none") => Ranges::No,
            // One that has them may answer a range that is all with a `200`.
            _ => Ranges::Unknown,
        };
        (200..300).contains(&head.status).then_some(Self {
            at: 0,
            len: len.and_then(|len| len.parse().ok()),
            ranges,
        })
    }
}

/// Where the part starts that a `Content-Range` is of, and how long the whole
/// is, if it says.
fn content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (unit, range) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (part, len) = range.split_once('/')?;
    let (first, _) = part.split_once('-')?;
    let len = match len.trim() {
        "*" => None,
        len => Some(len.parse().ok()?),
    };
    Some((first.trim().parse().ok()?, len))
}

/// Tells the main thread what becomes of a player, from any thread.
#[derive(Clone)]
struct Teller {
    // Weak: the players' threads may outlast the main thread by a moment.
    scheduler: Weak<MainThreadScheduler>,
    player: u64,
}

impl Teller {
    fn tell(&self, event: MediaEvent) {
        if let Some(scheduler) = self.scheduler.upgrade() {
            scheduler.post_media_event(self.player, event, None);
        }
    }
}

impl PlayerClient for Teller {
    fn event(&self, seeks: u32, event: PlayerEvent) {
        let told = MediaEvent::Player(seeks, event);
        let (PlayerEvent::StartsAgain { at } | PlayerEvent::Ended { at }) = event else {
            self.tell(told);
            return;
        };
        if let Some(scheduler) = self.scheduler.upgrade() {
            let left = at.saturating_since(TimeTicks::now());
            let at = Instant::now().checked_add(left);
            scheduler.post_media_event(self.player, told, at);
        }
    }
}

impl DownloadClient for Teller {
    fn event(&self, event: DownloadEvent) {
        self.tell(match event {
            DownloadEvent::Loading(loading) => MediaEvent::Loading(loading),
            DownloadEvent::Wanted => MediaEvent::Wanted,
        });
    }
}

/// For a renderer that has no way out for sound: nobody hears it.
struct NoOutput;

impl AudioSinkFactory for NoOutput {
    fn create(&self, _: AudioFormat, _: Arc<dyn AudioSource>) -> Option<Arc<dyn AudioSink>> {
        None
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::Duration;

    use gfx::Size;
    use ipc::data_pipe::{self, Producer};
    use media::ReadError;
    use protocol::audio::AudioHostRequest;
    use protocol::network::RequestDestination;
    use protocol::renderer::{RendererHostMsg, Routed};
    use protocol::viz::CompositorFrameSinkMsg;

    use super::*;
    use crate::audio_output::tests::connected;
    use crate::body_collector::tests::head;
    use crate::task_queue::{MainThreadTask, RendererReceiver, TaskQueues};
    use crate::video_output::tests::{Images, file};

    const URL: &str = "https://a.example/a.wav";

    /// How much of a file is downloaded before it is read.
    const AHEAD: usize = 2 * 1024 * 1024;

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

    fn load(preload: MediaPreload, is_video: bool, of_source: bool) -> dom::MediaLoad {
        let node = dom::Dom::new().mutate(|cx| cx.node_id(cx.create_document(false)));
        dom::MediaLoad {
            element: node,
            player: 1,
            document: node,
            url: URL.to_owned(),
            cors: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            upgrade_if_insecure: false,
            preload,
            is_video,
            of_source,
        }
    }

    /// The main thread, for as much as a player has to do with it.
    pub(in crate::render_thread) struct Main {
        receiver: RendererReceiver,
        to_browser: crossbeam_channel::Receiver<Routed<RendererHostMsg>>,
        request: Box<dyn Fn() -> MediaRequest>,
        pub(in crate::render_thread) players: MediaPlayers,
        request_urls: RequestUrls,
        /// Those of the page's compositor.
        pub(in crate::render_thread) images: Option<Arc<SharedImages>>,
    }

    impl Main {
        pub(in crate::render_thread) fn new() -> Self {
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
                request: Box::new(move || MediaRequest {
                    request: ResourceRequest::try_new(URL, RequestDestination::Audio).unwrap(),
                    origin: dom_api::FetchOrigin::default(),
                    to_browser: sender.clone(),
                    network_agent: network_agent.clone(),
                    request_urls: urls.clone(),
                }),
                players: MediaPlayers::default(),
                request_urls,
                images: None,
            }
        }

        /// A player whose file was asked for by request `id`.
        fn player(&self, id: u64, preload: MediaPreload) -> Box<dyn dom::MediaPlayer> {
            self.player_of(id, preload, false)
        }

        /// The same, whose pictures are seen or not.
        fn player_of(
            &self,
            id: u64,
            preload: MediaPreload,
            is_video: bool,
        ) -> Box<dyn dom::MediaPlayer> {
            let load = load(preload, is_video, false);
            let local_root = LocalFrameToken([1; 16]);
            self.request_urls.sent_by_sink(id, local_root, true, None);
            let (request, scheduler) = ((self.request)(), &self.receiver.scheduler);
            self.players
                .create(&load, (id, local_root), request, scheduler)
        }

        /// The player of number `id` of what a page gives.
        pub(in crate::render_thread) fn page_player(
            &self,
            id: u64,
            is_video: bool,
        ) -> (Box<dyn dom::MediaPlayer>, Rc<PagePlayer>) {
            let load = load(MediaPreload::Metadata, is_video, true);
            let of = (id, LocalFrameToken([1; 16]));
            let handle = self
                .players
                .create_of_page(&load, of, &self.receiver.scheduler);
            match self.players.player(id) {
                Some(ElementPlayer::Page(page)) => (handle, page),
                _ => panic!("no page's"),
            }
        }

        /// The player of number `id`, which is a file's.
        fn file(&self, id: u64) -> Rc<FilePlayer> {
            match self.players.player(id) {
                Some(ElementPlayer::File(file)) => file,
                _ => panic!("no file's"),
            }
        }

        /// `bytes` in answer to request `id`, of a file that is `len` long.
        fn respond(&self, id: u64, bytes: Vec<u8>, len: Option<usize>) -> Producer {
            let len = len.map(|len| len.to_string());
            let headers: Vec<_> = len.iter().map(|len| ("content-length", &**len)).collect();
            self.respond_with(id, head(&headers), bytes).unwrap()
        }

        /// The same, with `head`: none if that isn't of the file, whose request
        /// is over then.
        fn respond_with(
            &self,
            id: u64,
            head: Box<ResponseHead>,
            bytes: Vec<u8>,
        ) -> Option<Producer> {
            let (mut producer, consumer) = data_pipe::create(4 * AHEAD);
            producer.try_write(bytes.into()).unwrap();
            let player = self.players.of(id).unwrap();
            if player.respond(head, consumer, self.images.clone()).is_err() {
                player.refuse();
                return None;
            }
            Some(producer)
        }

        /// The request with which player 1's download goes on, which is sent as
        /// `id`: its URL, and its headers.
        fn asks_again(&self, id: u64) -> (String, Vec<(String, String)>) {
            while self.next().0 != MediaEvent::Wanted {}
            let request = self.players.ask_again(&self.file(1), id).unwrap();
            self.request_urls
                .sent_by_sink(id, LocalFrameToken([1; 16]), true, None);
            (request.url.as_str().to_owned(), request.headers)
        }

        /// All of a file that is `frames` long, but its end.
        fn respond_all(&self, id: u64, frames: u32) -> Producer {
            let file = wav(frames);
            let len = file.len();
            self.respond(id, file, Some(len))
        }

        /// The next that is told of a player, and what its element is told.
        pub(in crate::render_thread) fn next(&self) -> (MediaEvent, Vec<MediaPlayerEvent>) {
            let task = self.receiver.scheduler.next(TaskQueues::ALL, None);
            let Some(MainThreadTask::Media { player, event }) = task else {
                panic!("a task of another kind");
            };
            let events = self.players.player(player).unwrap().events(event);
            (event, events)
        }

        /// What the element is told until `last`, that too.
        pub(in crate::render_thread) fn until(
            &self,
            last: &MediaPlayerEvent,
        ) -> Vec<MediaPlayerEvent> {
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
        assert_eq!(told[0], metadata_told(2.0));
        assert_eq!(handle.buffered(), [(0.0, 1.0)]);
        assert!(handle.take_progress() && !handle.take_progress());
        producer.try_write(second.to_vec().into()).unwrap();
        drop(producer);
        main.players.of(1).unwrap().respond_end(true);
        told.extend(main.until(&MediaPlayerEvent::Loading(false)));
        assert_eq!(told.last(), Some(&MediaPlayerEvent::Loading(false)));
        assert_eq!(handle.buffered(), [(0.0, 2.0)]);
        assert!(handle.take_progress());
        assert_eq!(handle.position(), 0.0);
    }

    /// Of a file that has only sound, or of which only that matters.
    fn metadata_told(duration: f64) -> MediaPlayerEvent {
        MediaPlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true,
        }
    }

    fn metadata(duration: Option<f64>) -> PlayerEvent {
        PlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: true,
        }
    }

    /// They are seen for one kind of element, and if there is a screen; its sound is
    /// played all the same.
    #[test]
    fn the_pictures_of_a_video_go_to_its_page() {
        for (is_video, has_screen) in [(true, true), (true, false), (false, true)] {
            let what = format!("{is_video}, {has_screen}");
            let viz = Images::new();
            let mut main = Main::new();
            main.images = has_screen.then(|| Arc::clone(&viz.images));
            let handle = main.player_of(1, MediaPreload::Auto, is_video);
            let bytes = file();
            let len = bytes.len();
            drop(main.respond(1, bytes, Some(len)));
            main.players.of(1).unwrap().respond_end(true);
            let (mut streams, mut told) = (Vec::new(), Vec::new());
            while !told.contains(&ready(MediaReadyState::EnoughData)) {
                let (event, events) = main.next();
                if let MediaEvent::Stream(stream) = event {
                    streams.push(stream);
                }
                told.extend(events);
            }
            let is_size = |event: &MediaPlayerEvent| match event {
                MediaPlayerEvent::Metadata {
                    duration, video, ..
                } => {
                    assert!((2.0..2.1).contains(duration), "{what}: {duration}");
                    Some(*video)
                }
                _ => None,
            };
            let size = is_video.then_some(Size::new(177, 145));
            assert_eq!(told.iter().find_map(is_size), Some(size), "{what}");
            // It is for whoever else draws it too.
            let picture = handle.picture().map(|picture| picture.size);
            assert_eq!(picture, size.filter(|_| has_screen), "{what}");
            let local_root = main.players.of(1).unwrap().playback.local_root;
            let shown = main.players.videos(local_root);
            assert!(main.players.videos(LocalFrameToken([9; 16])).is_empty());
            if !(is_video && has_screen) {
                assert!(streams.is_empty() && viz.sent.is_empty(), "{what}");
                assert!(shown.is_empty(), "{what}");
                continue;
            }
            let [stream] = streams[..] else {
                panic!("{what}: {streams:?}");
            };
            let rotation = VideoRotation::None;
            let its = ShownVideo { stream, rotation };
            assert_eq!(
                shown,
                HashMap::from([(main.players.of(1).unwrap().playback.element, its)])
            );
            // The first, before it plays.
            let shown = viz.hear(|msg| match msg {
                CompositorFrameSinkMsg::SetVideoFrames { stream, frames } => {
                    Some((*stream, frames.len()))
                }
                _ => None,
            });
            assert_eq!(shown, (stream, 1));
            handle.play();
            drop(handle);
            assert!(main.players.videos(local_root).is_empty());
            let closed = viz.hear(|msg| match msg {
                CompositorFrameSinkMsg::RemoveVideo { stream } => Some(*stream),
                _ => None,
            });
            assert_eq!(closed, stream);
        }
    }

    /// A canvas that draws a picture of an opaque file may not be read.
    #[test]
    fn whether_a_page_may_read_a_picture() {
        for (tainting, origin_clean) in [
            (ResponseTainting::Basic, true),
            (ResponseTainting::Cors, true),
            (ResponseTainting::Opaque, false),
        ] {
            let viz = Images::new();
            let mut main = Main::new();
            main.images = Some(Arc::clone(&viz.images));
            let handle = main.player_of(1, MediaPreload::Auto, true);
            assert_eq!(handle.picture(), None, "nothing came yet");
            let bytes = file();
            let mut head = head(&[("content-length", &bytes.len().to_string())]);
            head.tainting = tainting;
            drop(main.respond_with(1, head, bytes));
            main.players.of(1).unwrap().respond_end(true);
            main.until(&ready(MediaReadyState::EnoughData));
            let picture = handle.picture().expect("the first");
            assert_eq!(picture.origin_clean, origin_clean, "{tainting:?}");
        }
    }

    /// While a frame is made, all who ask have the picture that is seen with it.
    #[test]
    fn a_frame_has_one_picture() {
        let viz = Images::new();
        let mut main = Main::new();
        main.images = Some(Arc::clone(&viz.images));
        let handle = main.player_of(1, MediaPreload::Auto, true);
        assert_eq!(handle.quality(), PlaybackQuality::default());
        let bytes = file();
        let len = bytes.len();
        drop(main.respond(1, bytes, Some(len)));
        main.players.of(1).unwrap().respond_end(true);
        main.until(&ready(MediaReadyState::EnoughData));
        let [total, dropped] = [1, 0];
        assert_eq!(handle.quality(), PlaybackQuality { total, dropped });
        let asks = || handle.picture().expect("one");
        let first = asks();
        assert_eq!((first.number, first.time, first.seen_from), (1, 0.0, None));

        handle.set_loop(true);
        handle.play();
        let give_up = Instant::now() + Duration::from_secs(60);
        let until = |is_it: &dyn Fn(&VideoPicture) -> bool| {
            loop {
                let picture = asks();
                if is_it(&picture) {
                    break picture;
                }
                assert!(Instant::now() < give_up, "{picture:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let now = until(&|picture| picture.number >= 4);
        assert!(now.time > 0.0 && now.decoding > Duration::ZERO);
        // It is seen from the same moment on, whenever that is asked.
        until(&|first| {
            std::thread::sleep(Duration::from_millis(10));
            let again = asks();
            let [first_from, from] = [first, &again].map(|one| one.seen_from.expect("known"));
            let apart = from.max(first_from) - from.min(first_from);
            from < Instant::now()
                && again.number == first.number
                && apart < Duration::from_millis(5)
        });

        // Three pictures long.
        let interval = Duration::from_millis(125);
        let (before, after, picture) = loop {
            let now = asks();
            let before = Instant::now();
            let seen_at = TimeTicks::now().checked_add(interval).unwrap();
            main.players.make_frame(seen_at, interval / 5);
            let after = Instant::now();
            let picture = asks();
            // Unless this thread had to wait, or the decoder.
            let is_late = Instant::now() >= before + interval / 4;
            if !is_late && picture.number >= now.number + 2 {
                break (before, after, picture);
            }
            main.players.frame_made();
            assert!(Instant::now() < give_up, "{picture:?}");
        };
        let seen_from = picture.seen_from.expect("it is known");
        // Of two clocks, whose readings are each rounded.
        let before = before - Duration::from_millis(1);
        assert!((before + interval..=after + interval).contains(&seen_from));
        // Until others are long there.
        std::thread::sleep(2 * interval);
        assert_eq!(asks(), picture);
        main.players.frame_made();
        // From then on it is the one of now, each time.
        let next = until(&|one| one.number > picture.number);
        until(&|one| one.number > next.number);
    }

    /// The moment is the display's, whenever this thread gets to the frame.
    #[test]
    fn a_frame_is_seen_when_the_display_refreshes() {
        const INTERVAL: Duration = Duration::from_secs(100);
        let seen = |at| {
            let SeenAt(ticks, instant) = SeenAt::refresh(at, INTERVAL);
            let ahead = ticks.saturating_since(TimeTicks::now());
            let by_instant = instant.saturating_duration_since(Instant::now());
            assert!(ahead.abs_diff(by_instant) < INTERVAL / 10);
            ticks
        };
        let now = TimeTicks::now();
        let next = now.checked_add(INTERVAL / 2).unwrap();
        assert_eq!(seen(next), next);
        // This thread comes to it late: by less than an interval, and by more.
        for passed in [1, 3] {
            let at = next.checked_sub(INTERVAL * passed);
            // A machine that hasn't been on for as long has no such time.
            if let Some(at) = at {
                assert_eq!(seen(at), next);
            }
        }
        // Without an interval there is no other refresh to go by.
        let SeenAt(at, _) = SeenAt::refresh(now, Duration::ZERO);
        assert!((now..=TimeTicks::now()).contains(&at));
    }

    #[test]
    fn all_videos_have_one_share_of_the_gpu() {
        let main = Main::new();
        let _handles = [1, 2].map(|id| main.player_of(id, MediaPreload::Auto, true));
        for id in [1, 2] {
            let player = main.players.of(id).unwrap();
            let memory = &main.players.0.video_memory;
            assert!(Arc::ptr_eq(&player.playback.video_memory, memory));
        }
    }

    /// What the player says, in the element's words.
    #[test]
    fn what_a_player_says_is_told_to_its_element() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        let producer = main.respond_all(1, RATE);
        let player = main.players.of(1).unwrap();
        let events = |event| player.events(MediaEvent::Player(0, event));
        let duration = f64::INFINITY;
        assert_eq!(events(metadata(None)), [metadata_told(duration)]);
        assert_eq!(handle.buffered(), [], "of nobody knows how long");
        let silent = PlayerEvent::Metadata {
            duration: None,
            video: None,
            has_sound: false,
        };
        let told = MediaPlayerEvent::Metadata {
            duration,
            video: None,
            has_sound: false,
        };
        assert_eq!(events(silent), [told]);
        assert_eq!(
            events(PlayerEvent::Duration(4.0)),
            [MediaPlayerEvent::Duration(4.0)]
        );
        assert_eq!(handle.buffered(), [(0.0, 4.0)]);
        let size = Size::new(200, 100);
        assert_eq!(
            events(PlayerEvent::Resized(size)),
            [MediaPlayerEvent::Resized(size)]
        );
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
            let events = |event| player.events(MediaEvent::Player(0, event));
            if known {
                let duration = Some(1.0);
                assert_eq!(events(metadata(duration)).len(), 1);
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
        let metadata = MediaEvent::Player(0, metadata(duration));
        let event = |ready| MediaEvent::Player(0, PlayerEvent::Ready(ready));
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
            if let MediaEvent::Player(_, PlayerEvent::Ended { at }) = event {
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
        let teller = main.players.of(1).unwrap().playback.teller();
        // The other hasn't happened then.
        for (ends, expected) in [(false, vec![]), (true, vec![MediaPlayerEvent::Ended])] {
            let at = TimeTicks::now().checked_add(soon).unwrap();
            let event = if ends {
                PlayerEvent::Ended { at }
            } else {
                PlayerEvent::StartsAgain { at }
            };
            PlayerClient::event(&teller, 0, event);
            let told = main.next();
            assert!(TimeTicks::now() >= at, "{event:?}");
            assert_eq!(told, (MediaEvent::Player(0, event), expected));
        }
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
        assert!(main.players.player(1).is_none());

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
            assert!(main.respond_with(1, head, wav(1)).is_none());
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
        let half = file.len() / 2;
        let producer = main.respond(1, file[..half].to_vec(), Some(file.len()));
        main.request_urls.answered(1);
        drop(producer);
        main.players.of(1).unwrap().respond_end(false);
        // The rest may come by another request; it doesn't.
        assert_eq!(main.asks_again(2), (HEAD_URL.to_owned(), range(half)));
        assert!(main.players.of(1).is_none());
        main.players.of(2).unwrap().respond_end(false);
        main.until(&failed(true, "PIPELINE_ERROR_READ"));
        assert_eq!(main.cancelled(), [2]);
        // It stays where it was.
        let position = handle.position();
        assert!(position > 0.0 && position <= 1.0, "{position}");
        assert_eq!(handle.buffered(), [(0.0, 1.0)]);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(handle.position(), position);
    }

    /// What there was of it before is of no interest by then.
    #[test]
    fn it_is_told_of_where_it_was_sent_last() {
        for preload in [MediaPreload::Metadata, MediaPreload::Auto] {
            it_is_sent(preload);
        }
    }

    fn it_is_sent(preload: MediaPreload) {
        let main = Main::new();
        let handle = main.player(1, preload);
        assert_eq!(handle.seekable(), None);
        // There is nothing yet that could be sent anywhere.
        handle.seek(1.0);
        let _file = main.respond_all(1, 4 * RATE);
        let player = main.players.of(1).unwrap();
        let reach = || player.playback.started.borrow().as_ref()?.reach();
        while reach().is_none() {
            std::thread::yield_now();
        }
        assert_eq!(handle.seekable(), None, "the element doesn't know yet");
        main.until(&ready(MediaReadyState::EnoughData));
        assert_eq!(handle.position(), 0.0);
        assert_eq!(handle.seekable(), Some((0.0, 4.0)));
        let events = |seeks, event| player.events(MediaEvent::Player(seeks, event));
        let at = TimeTicks::now();
        player.events(MediaEvent::Loading(true));
        handle.seek(3.0);
        assert_eq!(handle.position(), 3.0);
        assert_eq!(events(0, PlayerEvent::Ready(Ready::Enough)), []);
        assert_eq!(events(0, PlayerEvent::Ended { at }), []);
        // Nor that no more comes, before there is something.
        assert_eq!(player.events(MediaEvent::Loading(false)), []);
        // But how long it is.
        assert_eq!(
            events(0, PlayerEvent::Duration(5.0)),
            [MediaPlayerEvent::Duration(5.0)]
        );
        assert_eq!(handle.seekable(), Some((0.0, 5.0)));
        assert_eq!(
            events(1, PlayerEvent::Ended { at }),
            [MediaPlayerEvent::Ended]
        );
        main.until(&ready(MediaReadyState::EnoughData));
        handle.play();
        main.until(&MediaPlayerEvent::Ended);
        assert_eq!(handle.position(), 4.0);
    }

    #[test]
    fn it_plays_as_fast_as_its_element_says() {
        for early in [true, false] {
            let main = Main::new();
            let handle = main.player(1, MediaPreload::Auto);
            if early {
                handle.set_playback_rate(0.25, false);
            }
            let _file = main.respond_all(1, RATE / 4);
            main.until(&ready(MediaReadyState::EnoughData));
            if !early {
                handle.set_playback_rate(0.25, true);
            }
            let begun = Instant::now();
            handle.play();
            main.until(&MediaPlayerEvent::Ended);
            assert!(begun.elapsed() >= Duration::from_secs(1));
            assert_eq!(handle.position(), 0.25);
        }
    }

    /// Told once each time, whatever its player tells before that.
    #[test]
    fn it_starts_again_at_its_end() {
        for early in [true, false] {
            let main = Main::new();
            let handle = main.player(1, MediaPreload::Auto);
            if early {
                handle.set_loop(true);
            }
            let _file = main.respond_all(1, RATE / 4);
            main.until(&ready(MediaReadyState::EnoughData));
            if !early {
                handle.set_loop(true);
            }
            let player = main.players.of(1).unwrap();
            let at = TimeTicks::now();
            let starts = |seeks| {
                let event = PlayerEvent::StartsAgain { at };
                player.events(MediaEvent::Player(seeks, event))
            };
            assert_eq!(starts(0), []);
            let begun = Instant::now();
            handle.play();
            for round in 1..=3 {
                main.until(&MediaPlayerEvent::StartedAgain);
                assert!(begun.elapsed() >= Duration::from_millis(250) * round);
                assert!(handle.position() < 0.25);
                assert_eq!(starts(0), []);
            }
            // Of where it was before; and it hasn't since.
            handle.seek(0.0);
            player.playback.rounds.set(7);
            assert_eq!(starts(0), []);
            assert_eq!(player.playback.rounds.get(), 7);
            handle.seek(0.0);
            assert_eq!(starts(2), []);
            handle.set_loop(false);
            main.until(&MediaPlayerEvent::Ended);
            assert_eq!(handle.position(), 0.25);
        }
    }

    /// Nobody plays it, and all of it has come: it can be sent anywhere then.
    #[test]
    fn how_long_it_is_shows_as_its_file_has_ended() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        let file = include_bytes!("../../../media/tests/data/no-xing.mp3").repeat(4);
        let producer = main.respond(1, file, None);
        let told = main.until(&ready(MediaReadyState::EnoughData));
        let duration = f64::INFINITY;
        assert_eq!(told[0], metadata_told(duration));
        drop(producer);
        main.players.of(1).unwrap().respond_end(true);
        let duration = loop {
            let told = main.next().1;
            if let Some(MediaPlayerEvent::Duration(duration)) = told.first() {
                break *duration;
            }
        };
        assert!((1.8..2.0).contains(&duration), "{duration}");
        assert_eq!(handle.seekable(), Some((0.0, duration)));
    }

    /// As a station: it may go on for ever.
    #[test]
    fn a_file_of_which_nobody_knows_how_long_it_is() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Auto);
        let file = include_bytes!("../../../media/tests/data/no-xing.mp3").repeat(4);
        let mut producer = main.respond(1, file.clone(), None);
        let duration = f64::INFINITY;
        let told = main.until(&ready(MediaReadyState::EnoughData));
        assert_eq!(told[0], metadata_told(duration));
        // It isn't decoded much further than it is to play.
        let (from, to) = handle.seekable().unwrap();
        assert!(from == 0.0 && (0.5..1.5).contains(&to), "{to}");
        assert_eq!(handle.buffered().len(), 1);
        assert_eq!(handle.buffered()[0].0, 0.0);
        handle.seek(to);
        main.until(&ready(MediaReadyState::EnoughData));
        assert!(handle.seekable().unwrap().1 > to);

        // What it has let go of is gone.
        let more = file.repeat((4 << 20) / file.len());
        let mut to = to;
        for _ in 0..7 {
            producer.try_write(more.clone().into()).unwrap();
            // It is 64 kbit/s.
            to += (more.len() / 8_000) as f64;
            handle.seek(to);
            main.until(&ready(MediaReadyState::EnoughData));
        }
        // It knows its way only where it hasn't jumped.
        for _ in 0..8 {
            to += 0.4;
            handle.seek(to);
            main.until(&ready(MediaReadyState::EnoughData));
        }
        let (from, reached) = handle.seekable().unwrap();
        assert!((to - 3.0..to).contains(&from) && reached > to, "{from}");
        assert_eq!(handle.buffered(), [(from, reached)]);

        // Until it has ended.
        drop(producer);
        main.players.of(1).unwrap().respond_end(true);
        handle.seek(to + 3.5);
        handle.play();
        let told = main.until(&MediaPlayerEvent::Ended);
        let [.., MediaPlayerEvent::Duration(duration), _] = told[..] else {
            panic!("{told:?}");
        };
        assert!(duration > to);
        assert_eq!(handle.seekable().unwrap().1, duration);
        assert_eq!(handle.buffered()[0].1, duration);
    }

    // --- Its requests -------------------------------------------------------

    /// What [`head`] is of: where a request was led to.
    const HEAD_URL: &str = "https://a.example/big.js";

    /// The header of a request for all from `from` on.
    fn range(from: usize) -> Vec<(String, String)> {
        vec![("Range".to_owned(), format!("bytes={from}-"))]
    }

    fn part_head(status: u16, headers: &[(&str, &str)]) -> Box<ResponseHead> {
        let mut head = head(headers);
        head.status = status;
        head
    }

    /// A player whose file, of three times as much as is downloaded ahead, has
    /// come as far, from a server that sends parts of it. The rest is in the
    /// pipe.
    fn with_enough(main: &Main) -> (Box<dyn dom::MediaPlayer>, Producer) {
        let handle = main.player(1, MediaPreload::Metadata);
        (handle, long_file(main))
    }

    fn long_file(main: &Main) -> Producer {
        let file = wav(u32::try_from(3 * AHEAD / 2).unwrap());
        let len = file.len().to_string();
        let headers = [("content-length", &*len), ("accept-ranges", "bytes")];
        main.respond_with(1, head(&headers), file).unwrap()
    }

    /// Of one that never played, they end as soon as there is enough.
    #[test]
    fn a_file_that_nobody_plays_yet_keeps_no_connection() {
        let main = Main::new();
        let (handle, producer) = with_enough(&main);
        main.until(&MediaPlayerEvent::Loading(false));
        assert!(producer.is_closed());
        assert_eq!(main.cancelled(), [1]);
        assert!(main.request_urls.owner(1).is_none());
        // What is there is played.
        handle.play();
        while handle.position() == 0.0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// What came first may be there before its player knows how much of it a
    /// second has.
    #[test]
    fn a_connection_is_kept_till_it_is_known_what_enough_is() {
        let main = Main::new();
        let (_handle, producer) = with_enough(&main);
        let duration = f64::from(u32::try_from(3 * AHEAD / 2).unwrap()) / f64::from(RATE);
        main.until(&metadata_told(duration));
        let player = main.file(1);
        let has_come = || {
            let download = player.download.borrow();
            let parts = download.as_ref().unwrap().parts();
            parts.iter().any(|part| part.end >= AHEAD as u64)
        };
        while !has_come() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(player.events(MediaEvent::Loading(false)), []);
        assert!(!producer.is_closed());
        assert!(main.cancelled().is_empty());
        main.until(&ready(MediaReadyState::EnoughData));
        assert!(producer.is_closed());
        assert_eq!(main.cancelled(), [1]);
    }

    /// Nor does what is enough to play it end it.
    #[test]
    fn a_connection_is_kept_till_as_much_has_come_as_is_downloaded_ahead() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Metadata);
        let mut file = wav(u32::try_from(3 * AHEAD / 2).unwrap());
        let len = file.len().to_string();
        let rest = file.split_off(AHEAD / 2);
        let headers = [("content-length", &*len), ("accept-ranges", "bytes")];
        let mut producer = main.respond_with(1, head(&headers), file).unwrap();
        main.until(&ready(MediaReadyState::EnoughData));
        assert!(!producer.is_closed());
        producer.try_write(rest.into()).unwrap();
        main.until(&MediaPlayerEvent::Loading(false));
        assert!(producer.is_closed());
        assert_eq!(main.cancelled(), [1]);
    }

    /// One that plays keeps it, and one that is paused, for a while.
    #[test]
    fn a_file_that_was_played_keeps_its_connection_for_a_while() {
        let main = Main::new();
        let handle = main.player(1, MediaPreload::Metadata);
        handle.play();
        let producer = long_file(&main);
        main.until(&MediaPlayerEvent::Loading(false));
        let player = main.file(1);
        let rested = |rests| assert_eq!(player.events(MediaEvent::Rested(rests)), []);
        rested(0);
        handle.pause();
        handle.play();
        handle.pause();
        rested(1);
        handle.play();
        rested(2);
        assert!(!producer.is_closed(), "it plays, or was paused again since");
        handle.pause();
        rested(3);
        assert!(producer.is_closed());
        assert_eq!(main.cancelled(), [1]);
        // It said when.
        let told = std::iter::from_fn(|| main.receiver.scheduler.try_next(TaskQueues::ALL));
        let is_rested = |task| {
            let event = MediaEvent::Rested(1);
            matches!(task, MainThreadTask::Media { event: told, .. } if told == event)
        };
        assert!(!told.into_iter().any(is_rested), "not in 15 s");
    }

    /// Each is told to end if something else is needed, and the next goes where
    /// the first was led to.
    #[test]
    fn another_part_of_a_file_is_asked_for() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Metadata);
        // Its sound is behind something long that is of no use.
        let mut file = wav(10);
        let other = 3 * AHEAD;
        let data = file.split_off(36);
        file.extend(b"junk");
        file.extend(u32::try_from(other).unwrap().to_le_bytes());
        let head_len = file.len();
        let len = head_len + other + data.len();
        file[4..8].copy_from_slice(&u32::try_from(len - 8).unwrap().to_le_bytes());
        let len = len.to_string();
        let first = main.respond_with(1, head(&[("content-length", &len)]), file);
        let (url, headers) = main.asks_again(2);
        assert_eq!(url, HEAD_URL);
        // From a bit before it.
        let from = headers[0].1["bytes=".len()..].trim_end_matches('-');
        let from: usize = from.parse().unwrap();
        assert_eq!(headers, range(from));
        assert!((other - 128 * 1024..=other).contains(&from), "{from}");
        assert!(first.unwrap().is_closed());
        assert_eq!(main.cancelled(), [1]);
        assert!(main.players.of(1).is_none());

        let mut rest = vec![0; head_len + other - from];
        rest.extend(data);
        let is_from = format!("bytes {from}-{}/{len}", len.parse::<usize>().unwrap() - 1);
        let head = part_head(206, &[("content-range", &is_from)]);
        let _second = main.respond_with(2, head, rest).unwrap();
        let duration = 10.0 / f64::from(RATE);
        main.until(&metadata_told(duration));
        // Nobody asks if it isn't wanted by the time.
        let player = main.file(1);
        assert!(main.players.ask_again(&player, 3).is_none());
    }

    /// Whether a later response is of the same file: what the first said, what
    /// it says, and whether it is taken.
    #[test]
    fn a_file_that_changed_meanwhile() {
        let long = (3 * AHEAD + 44).to_string();
        let long = &*long;
        type Headers<'a> = &'a [(&'a str, &'a str)];
        let cases: &[(Headers, u16, Headers, bool)] = &[
            (&[], 200, &[], true),
            (&[], 200, &[("content-length", long)], true),
            (&[], 200, &[("content-length", "9")], false),
            (&[], 404, &[], false),
            (&[], 416, &[], false),
            (&[("etag", "a")], 200, &[("etag", "a")], true),
            (&[("etag", "a")], 200, &[("etag", "b")], false),
            (&[("etag", "a")], 200, &[], true),
            (&[], 200, &[("etag", "b")], true),
            (
                &[("last-modified", "1")],
                200,
                &[("last-modified", "1")],
                true,
            ),
            (
                &[("last-modified", "1")],
                200,
                &[("last-modified", "2")],
                false,
            ),
            // The better of the two.
            (
                &[("etag", "a"), ("last-modified", "1")],
                200,
                &[("etag", "a"), ("last-modified", "2")],
                true,
            ),
        ];
        for (first, status, second, taken) in cases {
            let main = Main::new();
            let _handle = main.player(1, MediaPreload::Metadata);
            let mut headers = first.to_vec();
            headers.push(("content-length", long));
            let file = wav(u32::try_from(3 * AHEAD / 2).unwrap());
            let producer = main.respond_with(1, head(&headers), file[..99].to_vec());
            drop(producer);
            main.players.of(1).unwrap().respond_end(false);
            assert_eq!(main.asks_again(2).1, range(99));
            main.cancelled();
            let there = file[99..107].to_vec();
            let answer = main.respond_with(2, part_head(*status, second), file);
            assert_eq!(answer.is_some(), *taken, "{first:?} {status} {second:?}");
            if *taken {
                // It is all of the file, not what is from there on.
                let player = main.players.of(2).unwrap();
                let download = player.download.borrow().clone().unwrap();
                let mut read = [0; 8];
                assert_eq!(download.read(99, &mut read), Ok(8));
                assert_eq!(read, *there);
            }
            if !*taken {
                assert_eq!(main.cancelled(), [2]);
            }
            let ends = if *taken {
                ready(MediaReadyState::EnoughData)
            } else {
                failed(true, "PIPELINE_ERROR_READ")
            };
            main.until(&ends);
        }
    }

    #[test]
    fn a_server_that_has_no_parts_is_asked_for_all_again() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Metadata);
        let file = wav(u32::try_from(3 * AHEAD / 2).unwrap());
        let len = file.len().to_string();
        let headers = [("content-length", &*len), ("accept-ranges", "none")];
        let producer = main.respond_with(1, head(&headers), file[..99].to_vec());
        drop(producer);
        main.players.of(1).unwrap().respond_end(false);
        assert_eq!(main.asks_again(2), (HEAD_URL.to_owned(), range(0)));
        let _file = main.respond_with(2, head(&headers), file).unwrap();
        main.until(&ready(MediaReadyState::EnoughData));
    }

    #[test]
    fn a_later_request_stays_where_the_file_is() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Metadata);
        let player = main.players.of(1).unwrap();
        assert_eq!(player.url(), URL);
        assert!(player.may_be_redirected_to("http://b.example/"));
        let _file = main.respond_all(1, RATE);
        assert_eq!(player.url(), HEAD_URL);
        assert!(player.may_be_redirected_to("https://a.example/b"));
        for other in ["http://a.example/a", "https://b.example/", "none"] {
            assert!(!player.may_be_redirected_to(other), "{other}");
        }
    }

    /// Once it was of another origin, the page knows nothing of it, wherever
    /// else its parts say that they come from.
    #[test]
    fn a_file_that_was_opaque_once_is_so() {
        let main = Main::new();
        let _handle = main.player(1, MediaPreload::Metadata);
        let len = (3 * AHEAD).to_string();
        let mut opaque = head(&[("content-length", &len)]);
        opaque.tainting = ResponseTainting::Opaque;
        drop(main.respond_with(1, opaque, wav(9)[..50].to_vec()));
        main.players.of(1).unwrap().respond_end(false);
        main.asks_again(2);
        assert!(main.respond_with(2, part_head(404, &[]), vec![]).is_none());
        let player = main.file(1);
        assert!(player.playback.failure(Error::Malformed).opaque);
    }

    #[test]
    fn what_a_response_has_of_a_file() {
        let part = |status, asked, headers: &[(&str, &str)]| {
            Part::of(&part_head(status, headers), asked).map(|part| (part.at, part.len))
        };
        assert_eq!(part(200, 0, &[]), Some((0, None)));
        assert_eq!(
            part(200, 7, &[("content-length", " 12 ")]),
            Some((0, Some(12)))
        );
        assert_eq!(part(200, 0, &[("content-length", "-1")]), Some((0, None)));
        for (coding, len) in [("Identity", Some(12)), ("gzip", None)] {
            let headers = [("content-encoding", coding), ("content-length", "12")];
            assert_eq!(part(200, 0, &headers), Some((0, len)));
        }
        for (says, asked, found) in [
            ("bytes 5-11/12", 5, Some((5, Some(12)))),
            ("Bytes 5-11/ 12", 6, Some((5, Some(12)))),
            ("bytes 5-11/*", 5, Some((5, None))),
            ("bytes 0-11/12", 0, Some((0, Some(12)))),
            ("bytes 5-11/12", 4, None),
            ("bytes */12", 5, None),
            ("bytes 5-11", 5, None),
            ("bytes 5-11/a", 5, None),
            ("bytes a-11/12", 5, None),
            ("5-11/12", 5, None),
            ("lines 5-11/12", 5, None),
        ] {
            let headers = [("content-range", says), ("content-length", "7")];
            assert_eq!(part(206, asked, &headers), found, "{says}");
        }
        assert_eq!(part(206, 5, &[]), None);
        let encoded = [
            ("content-range", "bytes 5-11/12"),
            ("content-encoding", "br"),
        ];
        assert_eq!(part(206, 5, &encoded), None);
        for status in [100, 199, 300, 404, 416, 500] {
            assert_eq!(part(status, 0, &[]), None, "{status}");
        }
        assert!(part(299, 0, &[]).is_some());
    }

    /// H.264 is decoded here, or in the GPU process, and AAC only here.
    #[test]
    fn players_have_the_decoders_of_both_processes() {
        use protocol::frame_sink_channel::VizChannel;
        // Its channel is coming.
        let viz = VizChannel::<ipc::platform::Channel>::new();
        let in_gpu_process = GpuVideoDecoders::new(viz);
        let is_macos = cfg!(target_os = "macos");
        for aac in [false, true] {
            let of = |h264, others| decoders(Decoders { aac, h264 }, others);
            let has = |h264| MediaDecoders { aac, h264 };
            assert_eq!(of(true, None), has(true));
            assert_eq!(of(false, None), has(false));
            assert_eq!(of(true, Some(&in_gpu_process)), has(true));
            assert_eq!(of(false, Some(&in_gpu_process)), has(is_macos));
        }
    }

    #[test]
    fn whether_a_server_sends_parts() {
        let ranges = |status, asked, headers: &[(&str, &str)]| {
            Part::of(&part_head(status, headers), asked).unwrap().ranges
        };
        assert_eq!(ranges(200, 0, &[]), Ranges::Unknown);
        assert_eq!(ranges(200, 0, &[("accept-ranges", "bytes")]), Ranges::Yes);
        assert_eq!(ranges(200, 0, &[("accept-ranges", "none")]), Ranges::No);
        // It says so, and yet it did not.
        assert_eq!(ranges(200, 5, &[("accept-ranges", "bytes")]), Ranges::No);
        let part = [("content-range", "bytes 0-1/2")];
        assert_eq!(ranges(206, 0, &part), Ranges::Yes);
    }
}
