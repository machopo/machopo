//! HTML's media elements (https://html.spec.whatwg.org/#media-elements):
//! what an `<audio>` or a `<video>` is doing (Blink's `HTMLMediaElement`), from choosing
//! what to load to its end.
//!
//! The element has a player ([`MediaPlayer`], Blink's `WebMediaPlayer`),
//! which its host makes for the load the element asks for
//! (`Dom::take_media_loads`, `Cx::media_player_made`) and which tells what
//! happens ([`Cx::media_player_event`]). Dropping it stops it, so an element
//! that is collected plays no more.
//!
//! What script sees changes at once, and what it is told waits in tasks,
//! one for each event and each `play()`'s promise ([`MediaTask`]), as in
//! Blink: HTML's "queue a media element task". What HTML does once "a stable
//! state" is reached is a microtask's (`Microtasks::MEDIA`,
//! `Cx::run_media_update`).

use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use elise::{
    External, Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member, Persistent, WeakMember,
};
use gfx::Size;
use site::mixed_content::ResourceKind;

use crate::media_controls::Shown;
use crate::media_source::MediaPlayerSource;
use crate::window::NativeAction;
use crate::{
    AnimationFrame, Cx, Dom, EventTargetImpl, ExecutionContext, ImageState,
    IntersectionObserverPurpose, Microtasks, NameId, Node, NodeId, NodeRef, ScriptCors, Window,
    names, sites,
};

/// How often `timeupdate` fires while it plays, in milliseconds.
const TIME_UPDATE_INTERVAL: f64 = 250.0;
/// How often it is looked at whether more came, for `progress`.
const PROGRESS_INTERVAL: f64 = 350.0;
/// How long nothing comes before `stalled`.
const STALLED_AFTER: f64 = 3000.0;
/// How long nothing moves over a `<video>` that plays before its controls hide,
/// in milliseconds as these all are.
const IDLE_TIME: f64 = 2500.0;
/// A click on its pictures within that of another is its second one.
const SECOND_CLICK_WITHIN: f64 = 300.0;

/// `networkState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaNetworkState {
    #[default]
    Empty = 0,
    Idle = 1,
    Loading = 2,
    NoSource = 3,
}

/// `readyState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum MediaReadyState {
    #[default]
    Nothing = 0,
    Metadata = 1,
    CurrentData = 2,
    FutureData = 3,
    EnoughData = 4,
}

/// How much of a file is read before it is to play. (With `preload="none"`
/// there is no player yet.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaPreload {
    Metadata,
    Auto,
}

/// What plays an element's file, its host's. Nothing of it calls the DOM
/// back: what happens is told in tasks of their own.
pub trait MediaPlayer {
    fn play(&self);
    fn pause(&self);
    /// Between 0 and 1.
    fn set_volume(&self, volume: f64);
    /// At `rate` times its speed, above 0: with its pitch kept, or going with
    /// it.
    fn set_playback_rate(&self, rate: f64, preserves_pitch: bool);
    fn set_preload(&self, preload: MediaPreload);
    /// Whether it goes on from its start at its end, without a gap, for as long
    /// as it can: it says so each time ([`MediaPlayerEvent::StartedAgain`]).
    fn set_loop(&self, looping: bool);
    /// Goes on from `to`, in seconds, which is `seekable`. None of the file is
    /// there to play till a `MediaPlayerEvent::Ready` says so.
    fn seek(&self, to: f64);
    /// Where it is, in seconds.
    fn position(&self) -> f64;
    /// Where it can be sent, in seconds: from and to; none if it can't, as while nothing is
    /// known of what it plays.
    fn seekable(&self) -> Option<(f64, f64)>;
    /// Which parts are there, in seconds, in order.
    fn buffered(&self) -> Vec<(f64, f64)>;
    /// Whether any of the file came since this was last asked.
    fn take_progress(&self) -> bool;
    /// The picture that is seen now, for whoever draws it elsewhere; while a frame is
    /// made, the one that is seen as that is, the same for all who ask. None if there
    /// is none, or if it isn't known yet which that is.
    fn picture(&self) -> Option<VideoPicture>;
    /// How many pictures there were to be seen until now.
    fn quality(&self) -> PlaybackQuality;
    /// What it reads that the page gives, if it was made for that
    /// ([`MediaLoad::of_source`]): asked for once.
    fn source(&self) -> Option<Box<dyn MediaPlayerSource>> {
        None
    }
}

/// How many pictures of a `<video>` there were to be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlaybackQuality {
    pub total: u32,
    /// Those of them that nobody has seen.
    pub dropped: u32,
}

/// A picture of a `<video>`, as script has it.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoPicture {
    /// Upright.
    pub image: gfx::ImageData,
    /// How large it is shown (`videoWidth` and `videoHeight`), whatever its pixels are.
    pub size: Size,
    /// The page may read it: a canvas that draws it stays origin-clean.
    pub origin_clean: bool,
    /// How many of its player's there were until it, it too.
    pub number: u32,
    /// When it is seen in its file, in seconds.
    pub time: f64,
    /// When it is first seen on the screen, or was; if that is known.
    pub seen_from: Option<Instant>,
    /// How long it took to decode.
    pub decoding: Duration,
}

/// What happens to a player, of the load it was made for.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaPlayerEvent {
    /// More of the file is on its way, or no more is for now.
    Loading(bool),
    /// The first: how long it is, in seconds (infinity if it isn't known), how
    /// large its pictures are seen, in CSS pixels, if it has some and they are, and
    /// whether it has sound.
    Metadata {
        duration: f64,
        video: Option<Size>,
        has_sound: bool,
    },
    /// What is seen from now on is of another size.
    Resized(Size),
    /// It is this long, as has turned out.
    Duration(f64),
    /// How much is there to play, or it has run out (`CurrentData`).
    Ready(MediaReadyState),
    /// It has gone on from its start by itself.
    StartedAgain,
    /// All of it was heard.
    Ended,
    /// Nothing comes after it.
    Failed(MediaFailure),
}

/// Why nothing can be played (any more).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFailure {
    /// The file didn't come (or stopped coming); else it can't be played.
    pub network: bool,
    /// For `MediaError`'s `message`; empty if there is nothing to add.
    pub message: String,
    /// The file is of another origin, which didn't say that this one may
    /// know anything of it: not even why it failed.
    pub opaque: bool,
}

/// A file an element is to play, for its host to make a player for
/// (`Dom::take_media_loads`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaLoad {
    pub element: NodeId,
    /// Which of the element's loads it is.
    pub player: u64,
    /// The element's node document as it asked.
    pub document: NodeId,
    pub url: String,
    pub cors: Option<ScriptCors>,
    pub referrer_policy: crate::ReferrerPolicy,
    /// Whether the redirects are upgraded too (`ResourceRequest`'s).
    pub upgrade_if_insecure: bool,
    pub preload: MediaPreload,
    /// Its pictures are seen, too, if it has some.
    pub is_video: bool,
    /// It is no file: the page gives it, to the player's [`source`](MediaPlayer::source).
    pub of_source: bool,
}

/// What choosing among `<source>`s asks of whoever knows.
pub struct MediaSupport<'a, 'gc> {
    /// Whether the media query list matches in the element's document.
    pub matches: &'a dyn Fn(NodeRef<'gc>, &str) -> bool,
    /// Whether a file of the type may be played (`canPlayType()` isn't "").
    pub plays: &'a dyn Fn(&str) -> bool,
}

/// Which decoders there are of what isn't decoded everywhere (`media::Decoders`, which
/// the DOM knows nothing of).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaDecoders {
    pub aac: bool,
    pub h264: bool,
}

/// Says which there are now: that may change as other processes come and go.
pub type MediaDecodersNow = Box<dyn Fn() -> MediaDecoders>;

/// Why a `play()`'s promise is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayError {
    /// The user hasn't acted on the page.
    NotAllowed,
    /// The element loads something else.
    Load,
    /// `pause()`.
    Pause,
    /// It ended before it began to play again.
    End,
    /// The element was taken out of its document.
    Removed,
    /// Nobody hears it, and its page was hidden.
    Hidden,
    /// None of what it could load can be played.
    NoSource,
    /// That was known as `play()` was called.
    NotSupported,
}

/// `play()`s' promises to settle: resolved, or rejected for `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledPlays {
    pub promises: Vec<u64>,
    pub error: Option<PlayError>,
}

/// What an element's task turned out to be (`Cx::take_media_task`).
#[derive(Debug)]
pub enum DueMediaTask<'gc> {
    /// The event fires at the node: the element, or a `<source>` of its.
    Fire(NodeRef<'gc>, NameId),
    Settle(SettledPlays),
}

/// A media element's task, in its state till it runs.
#[derive(Debug)]
enum MediaTask {
    Fire(NameId),
    Settle(SettledPlays),
    /// `error` at the first of `failed_sources`.
    SourceFailed,
    /// The document's load event waits for the element no more: after what
    /// was queued before.
    StopDelaying(NodeId),
    /// The step of a load with `preload="none"` after `suspend`.
    Deferred,
    /// Its `MediaSource` says that it can't go on.
    Failed(MediaFailure),
}

/// Where what is being loaded comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    None,
    Attribute,
    Element,
    /// No `<source>` is left to try: one that comes is.
    Waiting,
}

/// A load put off till it is asked for (`preload="none"`; Blink's
/// `DeferredLoadState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deferred {
    No,
    /// Its task is to come: then it waits.
    Putting,
    /// Its task is to come, and it was asked for since.
    Asked,
    Waiting,
}

/// The steps of the element's microtask that are due.
const SELECT: u8 = 1 << 0;
const NEXT_SOURCE: u8 = 1 << 1;
const LOAD: u8 = 1 << 2;
const REMOVED: u8 = 1 << 3;
const POSITION: u8 = 1 << 4;

struct MediaState {
    network: MediaNetworkState,
    ready: MediaReadyState,
    source: Source,
    current_src: String,
    /// The request of what is being loaded: its URL, and whether its
    /// redirects are upgraded.
    request: (String, bool),
    deferred: Deferred,
    /// `preload="none"` counts no more: `load()` or `play()` was called.
    ignore_preload_none: bool,

    /// HTML's "can autoplay flag".
    can_autoplay: bool,
    paused: bool,
    /// It is only because its page is hidden, and goes on once that is shown
    /// (Chromium's `visibility_pause_reason_`).
    is_paused_hidden: bool,
    /// The player was told to play.
    playing: bool,
    /// It came to its end.
    at_end: bool,
    /// HTML's `seeking`: it was sent to `sought`, and nothing is there yet.
    seeking: bool,
    /// Where it was last sent, or the start (Blink's `last_seek_time_`).
    sought: f64,
    /// NaN if it isn't known.
    duration: f64,
    /// How large its pictures are, if there are any to be seen.
    video: Option<Size>,
    /// HTML's "show poster flag": nothing was played, or sought, since its load
    /// began.
    show_poster: bool,
    /// A picture of its file has been there to be seen (Blink's
    /// `HasAvailableVideoFrame`).
    has_picture: bool,
    /// Of a file whose metadata is there.
    has_sound: bool,
    /// HTML's "official playback position", the same till script is done:
    /// stale after.
    position: f64,
    position_stale: bool,
    /// HTML's "default playback start position".
    start: f64,
    /// What was played before it was last sent elsewhere or stopped, in order.
    played: Vec<TimeRange>,
    /// 0 if it stands still, though it plays.
    playback_rate: f64,
    default_playback_rate: f64,
    preserves_pitch: bool,
    volume: f64,
    /// Whether script muted it: none if the `muted` attribute tells.
    muted: Option<bool>,
    /// The width and height of its content box, which its controls have to fit
    /// in: as style has them by itself till it was laid out.
    size: (f64, f64),

    /// The pointer is over it, or its controls.
    is_pointed_at: bool,
    /// Its controls over its pictures aren't to be seen, if it plays.
    hides_controls: bool,
    /// The user clicked on its pictures, which paused it.
    is_paused_by_click: bool,

    fired_loaded_data: bool,
    stalled: bool,
    /// When some of the file last came, or its load began.
    progress_at: f64,
    /// The position as `timeupdate` last fired: NaN before the first.
    updated_at: f64,
    /// Which of the timers counts: 0 for none.
    progress_timer: u64,
    update_timer: u64,
    /// Its controls hide after it, unless they were `used_at` a time since.
    idle_timer: u64,
    used_at: f64,
    /// A second click may come till then.
    click_timer: u64,
    timers: u64,

    /// The promises of the `play()`s that wait.
    plays: Vec<u64>,
    tasks: VecDeque<(u64, MediaTask)>,
    last_task: u64,
    steps: u8,
    /// The number of the picture of which its `requestVideoFrameCallback()`s were told
    /// last: 0 for none of its player's.
    told_picture: u32,
    /// There may be another one by now, though it doesn't play.
    may_have_changed: bool,
    /// The number of its last load, and its player once made.
    load: u64,
    player: Option<Box<dyn MediaPlayer>>,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            network: MediaNetworkState::Empty,
            ready: MediaReadyState::Nothing,
            source: Source::None,
            current_src: String::new(),
            request: (String::new(), false),
            deferred: Deferred::No,
            ignore_preload_none: false,
            can_autoplay: true,
            paused: true,
            is_paused_hidden: false,
            playing: false,
            at_end: false,
            seeking: false,
            sought: 0.0,
            duration: f64::NAN,
            video: None,
            show_poster: true,
            has_picture: false,
            has_sound: false,
            position: 0.0,
            position_stale: true,
            start: 0.0,
            played: Vec::new(),
            playback_rate: 1.0,
            default_playback_rate: 1.0,
            preserves_pitch: true,
            volume: 1.0,
            muted: None,
            size: (300.0, 150.0),
            is_pointed_at: false,
            hides_controls: false,
            is_paused_by_click: false,
            fired_loaded_data: false,
            stalled: false,
            progress_at: 0.0,
            updated_at: f64::NAN,
            progress_timer: 0,
            update_timer: 0,
            idle_timer: 0,
            used_at: 0.0,
            click_timer: 0,
            timers: 0,
            plays: Vec::new(),
            tasks: VecDeque::new(),
            last_task: 0,
            steps: 0,
            told_picture: 0,
            may_have_changed: false,
            load: 0,
            player: None,
        }
    }
}

/// A media element's own, from its first use.
#[derive(GcObject)]
pub struct MediaData {
    /// Taken while an algorithm of the element's runs, and put back. Dropped
    /// on the heap's thread, as a player is.
    state: LocalExternal<Cell<Option<Box<MediaState>>>>,
    error: Member<MediaError>,
    /// The `<source>` being loaded.
    current_source: Member<Node>,
    /// The child HTML's pointer is after: none if it is before the first.
    before_pointer: Member<Node>,
    /// The `<source>`s whose `error` is queued, in order.
    failed_sources: Member<HeapVector<Node>>,
    /// The document whose load event it delays.
    delaying: Member<Node>,
    /// The `MediaSource` it plays, or is about to.
    media_source: Member<EventTargetImpl>,
    /// The one that `src` stood for as it was to be loaded, till script is done: it is
    /// loaded though its URL was revoked meanwhile (as in Gecko, whose `src` keeps it).
    selected_source: Member<EventTargetImpl>,
    /// `textTracks`, from its first use (`text_track`).
    pub(crate) text_tracks: Member<EventTargetImpl>,
    /// Its place in its execution context's list.
    listed: Member<MediaRef>,
    /// The callbacks of `requestVideoFrameCallback()` that wait, and the last one's
    /// handle.
    frame_requests: Member<HeapVector<AnimationFrame>>,
    last_frame_request: Cell<u32>,
}

/// A media element in its execution context's list, which its end looks
/// through. It keeps the element only while something is to come of it
/// (Blink's `HTMLMediaElement::HasPendingActivity`): sound goes on, and
/// events fire, though script let go of it.
#[derive(GcObject)]
pub struct MediaRef {
    element: WeakMember<Node>,
    kept: Member<Node>,
}

/// `MediaError`.
#[derive(GcObject)]
pub struct MediaError {
    code: Cell<u16>,
    message: External<String>,
    wrapper: JsEdge,
}

impl MediaError {
    pub const NETWORK: u16 = 2;
    pub const DECODE: u16 = 3;
    pub const SRC_NOT_SUPPORTED: u16 = 4;
}

/// A start and an end, in seconds.
type TimeRange = (f64, f64);

/// `TimeRanges`, as they were when asked for.
#[derive(GcObject)]
pub struct TimeRanges {
    ranges: External<Box<[TimeRange]>>,
    wrapper: JsEdge,
}

/// `VideoPlaybackQuality`, as it was when asked for.
#[derive(GcObject)]
pub struct VideoPlaybackQuality {
    created: Cell<f64>,
    quality: External<PlaybackQuality>,
    wrapper: JsEdge,
}

/// The elements whose microtask is due, and the loads asked for.
#[derive(Default)]
pub(crate) struct MediaChanges {
    updates: Cell<Option<Persistent<HeapVector<Node>>>>,
    loads: Cell<Vec<MediaLoad>>,
    /// Promises settled in an operation, not in a task.
    settled: Cell<Vec<SettledPlays>>,
    /// The promises not settled yet, each with the document its realm goes
    /// with: here, not with the elements, as an element that is collected
    /// leaves its promises behind.
    waiting: Cell<Vec<(NodeId, u64)>>,
    /// Media plays though the user hasn't acted on its page (Chromium's
    /// `--autoplay-policy=no-user-gesture-required`).
    autoplay_without_gesture: Cell<bool>,
    /// None if the host doesn't say.
    decoders: Option<MediaDecodersNow>,
}

impl Dom {
    /// Whether media plays though the user hasn't acted on its page.
    pub fn set_autoplay_without_gesture(&mut self, allowed: bool) {
        self.changes.media.autoplay_without_gesture.set(allowed);
    }

    /// Players have the decoders that `now` says, and no others (Chromium's
    /// `media::SetMediaClient`).
    pub fn set_media_decoders(&mut self, now: MediaDecodersNow) {
        self.changes.media.decoders = Some(now);
    }

    /// What the elements are to play, for their host to make players for
    /// (`Cx::media_player_made`).
    pub fn take_media_loads(&mut self) -> Vec<MediaLoad> {
        self.changes.media.loads.take()
    }
}

/// An algorithm of `element`'s, which has its state meanwhile.
struct Media<'a, 'h, 'gc> {
    cx: &'a Cx<'h, 'gc>,
    element: NodeRef<'gc>,
    data: Gc<'gc, MediaData>,
    state: Box<MediaState>,
    /// Its controls may show something else now.
    shows: bool,
}

impl<'gc> Cx<'_, 'gc> {
    /// Which decoders players have, if the host said ([`Dom::set_media_decoders`]).
    pub fn media_decoders(&self) -> Option<MediaDecoders> {
        self.changes.media.decoders.as_ref().map(|now| now())
    }

    /// Whether `element` is a media element.
    pub fn is_media(&self, element: NodeRef<'gc>) -> bool {
        self.is_audio(element) || self.is_video(element)
    }

    pub(crate) fn is_audio(&self, element: NodeRef<'gc>) -> bool {
        self.is_html_named(element, names::local::AUDIO)
    }

    pub fn is_video(&self, element: NodeRef<'gc>) -> bool {
        self.is_html_named(element, names::local::VIDEO)
    }

    /// The picture of `element`, a `<video>`, that is drawn by whoever has it for an
    /// image (HTML's "check the usability of the image argument"): none before there
    /// is one, or while it is sent elsewhere, though that may still show the last.
    pub fn video_picture(&self, element: NodeRef<'gc>) -> Option<VideoPicture> {
        self.read_media(element, |state| {
            let is_there = state.ready >= MediaReadyState::CurrentData;
            state.player.as_ref().filter(|_| is_there)?.picture()
        })
    }

    /// `requestVideoFrameCallback()`: a new callback of `element`'s, a `<video>`, which is
    /// the engine's to set.
    pub fn add_video_frame_request(&self, element: NodeRef<'gc>) -> Gc<'gc, AnimationFrame> {
        self.with_media(element, |media| {
            // It may be told of the picture that there is by now.
            media.state.may_have_changed = true;
            let data = media.data.into_ref();
            self.add_frame(&data.frame_requests, &data.last_frame_request)
        })
    }

    /// `element`'s callback `handle` taken out, if it has it.
    pub fn take_video_frame_request(
        &self,
        element: NodeRef<'gc>,
        handle: u32,
    ) -> Option<Gc<'gc, AnimationFrame>> {
        let data = self.media_data(element)?.into_ref();
        self.with_media(element, |_| self.take_frame(&data.frame_requests, handle))
    }

    /// Whether a frame may have another picture for a `requestVideoFrameCallback()` of
    /// `context`'s videos.
    pub fn awaits_video_frames(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        !self.videos_that_await(context).is_empty()
    }

    /// Those videos.
    pub fn videos_that_await(&self, context: Gc<'gc, ExecutionContext>) -> Vec<NodeRef<'gc>> {
        let Some(list) = context.media.get(self.gc) else {
            return Vec::new();
        };
        let entries = (0..list.len()).filter_map(|index| list.get(self.gc, index));
        entries
            .filter_map(|entry| entry.element.get(self.gc))
            .filter(|element| {
                let data = self.media_data(*element);
                data.is_some_and(|data| {
                    self.read_media(*element, |state| self.awaits_picture(data, state))
                })
            })
            .collect()
    }

    /// Whether the `requestVideoFrameCallback()`s of a video may have another picture in
    /// the next frame that is made. While it plays, each frame asks for it, as
    /// `requestAnimationFrame()` does: one that is told of a picture once that is there
    /// is late for the frame that shows it (Blink has that, and asks in each frame when
    /// a video has nearly as many pictures as the screen).
    fn awaits_picture(&self, data: Gc<'gc, MediaData>, state: &MediaState) -> bool {
        let requests = data.into_ref().frame_requests.get(self.gc);
        state.may_have_picture() && requests.is_some_and(|requests| !requests.is_empty())
    }

    /// The picture of `element`'s, a `<video>`, that its callbacks weren't told of, and
    /// their handles in the order in which they are called: from now on they were.
    pub fn next_video_frame(&self, element: NodeRef<'gc>) -> Option<(VideoPicture, Vec<u32>)> {
        let picture = self.video_picture(element);
        self.with_media(element, |media| {
            media.state.may_have_changed = false;
            let told = &mut media.state.told_picture;
            let picture = picture.filter(|picture| picture.number != *told)?;
            *told = picture.number;
            let data = media.data.into_ref();
            Some((picture, self.frame_handles(&data.frame_requests)))
        })
    }

    /// The poster of `element`, a `<video>`, while that is what it shows (Blink's
    /// `LayoutVideo::GetDisplayMode`), even if it is still to come: none
    /// without one, or if it can't be had, as HTML has it (Blink shows
    /// nothing then).
    pub fn video_poster(&self, element: NodeRef<'gc>) -> Option<ImageState> {
        let shows = self.read_media(element, MediaState::shows_poster);
        shows
            .then(|| self.image_state(element))
            .flatten()
            .filter(|poster| !matches!(poster, ImageState::Failed))
    }

    /// How large the pictures of `element`, a `<video>`, are (HTML's natural width
    /// and height of the video, in CSS pixels): none before that is known, or if it
    /// has none.
    pub fn video_size(&self, element: NodeRef<'gc>) -> Option<Size> {
        self.read_media(element, |state| state.video)
    }

    fn want_microtask(&self, microtask: u16) {
        let wanted = &self.changes.microtasks;
        wanted.set(wanted.get() | microtask);
    }

    pub(crate) fn media_data(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, MediaData>> {
        self.existing_element_data(element)?.media.get(self.gc)
    }

    pub(crate) fn media_data_or_new(&self, element: NodeRef<'gc>) -> Gc<'gc, MediaData> {
        let data = self.element_data(element);
        if let Some(media) = data.media.get(self.gc) {
            return media;
        }
        let media = self.gc.alloc_in(
            &sites::OTHER,
            MediaDataInit {
                state: LocalExternal::new(Cell::new(Some(Box::default()))),
                error: None,
                current_source: None,
                before_pointer: None,
                failed_sources: None,
                delaying: None,
                media_source: None,
                selected_source: None,
                text_tracks: None,
                listed: None,
                frame_requests: None,
                last_frame_request: Cell::new(0),
            },
        );
        data.media.set(self.gc, Some(media));
        media
    }

    fn with_media<R>(
        &self,
        element: NodeRef<'gc>,
        algorithm: impl FnOnce(&mut Media<'_, '_, 'gc>) -> R,
    ) -> R {
        let data = self.media_data_or_new(element);
        let cell = data.into_ref().state.get();
        let mut media = Media {
            cx: self,
            element,
            data,
            state: cell
                .take()
                .expect("one algorithm of an element's at a time"),
            shows: false,
        };
        let result = algorithm(&mut media);
        media.keep();
        let shows = media.shows;
        cell.set(Some(media.state));
        if shows {
            self.sync_media_controls(element);
        }
        result
    }

    /// Something of `element`'s, or of one never used.
    fn read_media<R>(&self, element: NodeRef<'gc>, read: impl FnOnce(&MediaState) -> R) -> R {
        match self.media_data(element) {
            Some(data) => {
                let cell = data.into_ref().state.get();
                let state = cell
                    .take()
                    .expect("one algorithm of an element's at a time");
                let result = read(&state);
                cell.set(Some(state));
                result
            }
            None => read(&MediaState::default()),
        }
    }

    fn has_loop(&self, element: NodeRef<'gc>) -> bool {
        self.attribute_value_by_id(element, names::local::LOOP)
            .is_some()
    }

    // --- What script asks ---------------------------------------------------

    pub fn media_network_state(&self, element: NodeRef<'gc>) -> MediaNetworkState {
        self.read_media(element, |state| state.network)
    }

    pub fn media_ready_state(&self, element: NodeRef<'gc>) -> MediaReadyState {
        self.read_media(element, |state| state.ready)
    }

    pub fn media_error(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, MediaError>> {
        self.media_data(element)?.error.get(self.gc)
    }

    /// `currentSrc`.
    pub fn media_current_src(&self, element: NodeRef<'gc>) -> String {
        self.read_media(element, |state| state.current_src.clone())
    }

    pub fn media_paused(&self, element: NodeRef<'gc>) -> bool {
        self.read_media(element, |state| state.paused)
    }

    pub fn media_ended(&self, element: NodeRef<'gc>) -> bool {
        self.read_media(element, |state| {
            state.ended() && !(state.duration > 0.0 && self.has_loop(element))
        })
    }

    /// NaN if it isn't known.
    pub fn media_duration(&self, element: NodeRef<'gc>) -> f64 {
        self.read_media(element, |state| state.duration)
    }

    /// `currentTime`.
    pub fn media_current_time(&self, element: NodeRef<'gc>) -> f64 {
        if self.media_data(element).is_none() {
            return 0.0;
        }
        self.with_media(element, |media| media.current_time())
    }

    /// `currentTime` set.
    pub fn set_media_current_time(&self, element: NodeRef<'gc>, time: f64) {
        self.with_media(element, |media| {
            if media.state.ready == MediaReadyState::Nothing {
                media.state.start = time;
            } else {
                media.seek(time);
            }
        });
    }

    /// `fastSeek()`: nowhere before it is known what the file has. It goes
    /// there as `currentTime` does, as that is as fast.
    pub fn fast_seek_media(&self, element: NodeRef<'gc>, time: f64) {
        self.with_media(element, |media| media.seek(time));
    }

    pub fn media_seeking(&self, element: NodeRef<'gc>) -> bool {
        self.read_media(element, |state| state.seeking)
    }

    /// Which parts can be gone to, in seconds.
    pub fn media_seekable(&self, element: NodeRef<'gc>) -> Vec<(f64, f64)> {
        self.read_media(element, |state| state.seekable().into_iter().collect())
    }

    /// Which parts are there, in seconds.
    pub fn media_buffered(&self, element: NodeRef<'gc>) -> Vec<(f64, f64)> {
        self.read_media(element, |state| {
            state
                .player
                .as_ref()
                .map_or_else(Vec::new, |player| player.buffered())
        })
    }

    /// Which parts were played, in seconds.
    pub fn media_played(&self, element: NodeRef<'gc>) -> Vec<(f64, f64)> {
        if self.media_data(element).is_none() {
            return Vec::new();
        }
        self.with_media(element, |media| {
            if media.state.playing {
                media.note_played();
            }
            media.state.played.clone()
        })
    }

    pub fn media_playback_rate(&self, element: NodeRef<'gc>) -> f64 {
        self.read_media(element, |state| state.playback_rate)
    }

    /// `playbackRate` set, to one that a player can do, or 0.
    pub fn set_media_playback_rate(&self, element: NodeRef<'gc>, rate: f64) {
        self.with_media(element, |media| media.set_playback_rate(rate));
    }

    pub fn media_default_playback_rate(&self, element: NodeRef<'gc>) -> f64 {
        self.read_media(element, |state| state.default_playback_rate)
    }

    /// `defaultPlaybackRate` set, which is its next file's `playbackRate`.
    pub fn set_media_default_playback_rate(&self, element: NodeRef<'gc>, rate: f64) {
        self.with_media(element, |media| {
            if media.state.default_playback_rate != rate {
                media.state.default_playback_rate = rate;
                media.fire(names::event::RATECHANGE);
            }
        });
    }

    pub fn media_preserves_pitch(&self, element: NodeRef<'gc>) -> bool {
        self.read_media(element, |state| state.preserves_pitch)
    }

    pub fn set_media_preserves_pitch(&self, element: NodeRef<'gc>, preserves_pitch: bool) {
        self.with_media(element, |media| {
            if media.state.preserves_pitch != preserves_pitch {
                media.state.preserves_pitch = preserves_pitch;
                media.speed_changed();
            }
        });
    }

    pub fn media_volume(&self, element: NodeRef<'gc>) -> f64 {
        self.read_media(element, |state| state.volume)
    }

    /// `volume` set, to one between 0 and 1.
    pub fn set_media_volume(&self, element: NodeRef<'gc>, volume: f64) {
        self.with_media(element, |media| {
            if media.state.volume != volume {
                let was = media.effective_volume();
                media.state.volume = volume;
                media.volume_changed(was);
            }
        });
    }

    pub fn media_muted(&self, element: NodeRef<'gc>) -> bool {
        self.read_media(element, |state| state.muted)
            .unwrap_or_else(|| self.has_muted_attribute(element))
    }

    pub fn set_media_muted(&self, element: NodeRef<'gc>, muted: bool) {
        self.with_media(element, |media| {
            let (was_muted, was) = (media.muted(), media.effective_volume());
            media.state.muted = Some(muted);
            if was_muted != muted {
                media.volume_changed(was);
            }
        });
    }

    fn has_muted_attribute(&self, element: NodeRef<'gc>) -> bool {
        self.attribute_value_by_id(element, names::local::MUTED)
            .is_some()
    }

    /// `load()`.
    pub fn load_media(&self, element: NodeRef<'gc>) {
        self.with_media(element, |media| {
            media.state.ignore_preload_none = true;
            media.load();
        });
    }

    /// `play()`, whose promise is `promise`: rejected at once if it fails.
    pub fn play_media(&self, element: NodeRef<'gc>, promise: u64) -> Result<(), PlayError> {
        self.with_media(element, |media| {
            // One that plays is only told so.
            let may_play = media.cx.may_play(media.document()) || media.may_play_muted();
            if media.state.paused && !may_play {
                return Err(PlayError::NotAllowed);
            }
            let unsupported = media
                .data
                .error
                .get(media.cx.gc)
                .is_some_and(|error| error.code.get() == MediaError::SRC_NOT_SUPPORTED);
            if unsupported {
                return Err(PlayError::NotSupported);
            }
            media.cx.play_waits(media.document(), promise);
            media.state.plays.push(promise);
            media.play();
            Ok(())
        })
    }

    /// The user has it play from its controls, or pause if it plays.
    pub fn toggle_media(&self, element: NodeRef<'gc>) {
        if self.media_paused(element) {
            self.with_media(element, |media| media.play());
        } else {
            self.pause_media(element);
        }
    }

    /// `pause()`.
    pub fn pause_media(&self, element: NodeRef<'gc>) {
        self.with_media(element, |media| {
            if media.state.network == MediaNetworkState::Empty {
                media.select();
            }
            media.stop_watching();
            media.pause(PlayError::Pause);
        });
    }

    /// `element`, which plays by its `autoplay` as long as it is seen, is seen now,
    /// or isn't any more (Blink's `AutoplayPolicy::UpdateAutoplayMutedWhenVisible`).
    pub fn media_seen(&self, element: NodeRef<'gc>, seen: bool) {
        let observer =
            self.intersection_observer_of(element, IntersectionObserverPurpose::Autoplay);
        if observer.is_none() {
            // It was told something else since.
            return;
        }
        self.with_media(element, |media| {
            if seen {
                if media.eligible_for_autoplay() && !media.state.ended() {
                    media.autoplay();
                }
            } else if media.state.can_autoplay && media.has_autoplay() {
                media.pause(PlayError::Pause);
                // It goes on from there once it is seen again.
                media.state.can_autoplay = true;
            }
        });
    }

    /// What its controls show.
    pub(crate) fn media_shown(&self, element: NodeRef<'gc>) -> Shown {
        let muted = self.media_muted(element);
        self.read_media(element, |state| Shown {
            network: state.network,
            ready: state.ready,
            paused: state.paused,
            ended: state.ended(),
            time: if state.start == 0.0 {
                state.moved_on().unwrap_or(state.position)
            } else {
                state.start
            },
            duration: state.duration,
            buffered: state
                .player
                .as_ref()
                .map_or_else(Vec::new, |player| player.buffered()),
            has_sound: state.has_sound && state.ready != MediaReadyState::Nothing,
            has_pictures: state.video.is_some(),
            volume: if muted { 0.0 } else { state.volume },
            playback_rate: state.playback_rate,
            width: state.size.0,
            height: state.size.1,
            hides: state.hides_controls,
        })
    }

    /// The pointer came over the `<video>` `element` or its controls, or moved
    /// there: they are to be seen, for a while.
    pub fn media_pointed_at(&self, element: NodeRef<'gc>) {
        self.with_media(element, |media| {
            media.state.is_pointed_at = true;
            media.set_hides_controls(false);
            media.controls_used();
        });
    }

    /// The pointer isn't over `element` any more: its controls hide at once.
    pub fn media_pointer_left(&self, element: NodeRef<'gc>) {
        self.with_media(element, |media| {
            media.state.is_pointed_at = false;
            media.hide_controls(true);
        });
    }

    /// The user does something with `element`'s controls by other means.
    pub fn media_controls_used(&self, element: NodeRef<'gc>) {
        if self.is_video(element) {
            self.with_media(element, |media| media.controls_used());
        }
    }

    /// `element` fills the screen from now on, or doesn't any more: a `<video>`
    /// without `controls` has them only while it does.
    pub(crate) fn media_fullscreen_changed(&self, element: NodeRef<'gc>) {
        if !self.is_video(element) {
            return;
        }
        if self.has_media_controls(element) {
            self.shadow_tree_type_changed(element);
        } else {
            self.sync_media_controls(element);
        }
        self.media_controls_used(element);
    }

    /// `element`, or one of its controls, has the focus now.
    pub(crate) fn media_focused(&self, element: NodeRef<'gc>) {
        if self.is_video(element) {
            self.with_media(element, |media| {
                media.set_hides_controls(false);
                media.controls_used();
            });
        }
    }

    /// The user clicked on `element`'s pictures: it pauses at once, or plays if no
    /// second click comes. After that it is as it was (Blink's
    /// `MediaControlsImpl::HandleClickEvent`). Whether this was the second.
    pub fn media_pictures_clicked(&self, element: NodeRef<'gc>) -> bool {
        self.with_media(element, |media| {
            let is_second = std::mem::take(&mut media.state.click_timer) != 0;
            if is_second {
                if std::mem::take(&mut media.state.is_paused_by_click) {
                    media.play();
                }
                return true;
            }
            if !media.state.paused {
                media.stop_watching();
                media.pause(PlayError::Pause);
                media.state.is_paused_by_click = true;
            }
            media.state.click_timer =
                media.start_timer(NativeAction::MediaClick, SECOND_CLICK_WITHIN, None);
            false
        })
    }

    /// `element`'s content box is `width` by `height` now: its controls show
    /// what there is room for.
    pub fn set_media_controls_size(&self, element: NodeRef<'gc>, width: f64, height: f64) {
        self.with_media(element, |media| {
            media.state.size = (width, height);
            media.shows = true;
        });
    }

    // --- What happens to the element ----------------------------------------

    /// An attribute of `element`'s changed: a media element's that means
    /// something to it.
    pub(crate) fn media_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
        present: bool,
    ) {
        if !self.is_media(element) {
            return;
        }
        match local {
            names::local::CONTROLS if present => self.shadow_tree_type_changed(element),
            names::local::CONTROLS => self.sync_media_controls(element),
            names::local::CONTROLSLIST => self.sync_media_controls(element),
            names::local::POSTER if self.is_video(element) => {
                self.poster_changed(element);
                self.sync_media_controls(element);
            }
            // Taking it away does nothing.
            names::local::SRC if present => self.with_media(element, |media| {
                media.state.ignore_preload_none = false;
                media.load();
            }),
            names::local::PRELOAD | names::local::AUTOPLAY
                if self.media_data(element).is_some() =>
            {
                self.with_media(element, |media| media.preload_changed());
            }
            names::local::LOOP if self.media_data(element).is_some() => {
                self.with_media(element, |media| {
                    if let Some(player) = &media.state.player {
                        player.set_loop(present);
                    }
                });
            }
            names::local::MUTED if self.media_data(element).is_some() => {
                self.with_media(element, |media| {
                    media.check_unmute();
                    media.tell_volume();
                    media.shows = true;
                });
            }
            _ => {}
        }
    }

    /// `node` came into (`inserted`) or left `parent`'s children, before
    /// `next`: a media element's `<source>`s and `<track>`s.
    pub(crate) fn media_children_changed(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        next: Option<NodeRef<'gc>>,
        inserted: bool,
    ) {
        if !self.is_media(parent) {
            return;
        }
        if self.is_track_element(node) {
            self.track_element_moved(parent, node, inserted);
        }
        if inserted {
            if self.is_html_named(node, names::local::SOURCE) {
                self.with_media(parent, |media| media.source_added());
            }
        } else if let Some(data) = self.media_data(parent) {
            // The pointer stays where it is.
            let before = data.before_pointer.get(self.gc);
            if before.is_some_and(|before| Gc::ptr_eq(before, node)) {
                let previous = next.map_or_else(
                    || self.last_child(parent),
                    |next| self.previous_sibling(next),
                );
                data.before_pointer.set(self.gc, previous);
            }
        }
    }

    /// `element` is being taken out of its document: it pauses, unless it is
    /// back in one once script is done.
    pub(crate) fn media_removed(&self, element: NodeRef<'gc>) {
        if self.is_media(element) && self.media_data(element).is_some() {
            self.with_media(element, |media| media.step(REMOVED));
        }
    }

    /// `element` has another node document. HTML has nothing happen; its
    /// player is the old document's, though, so it loads what it had again
    /// and goes on, as in Blink (`HTMLMediaElement::AttachToNewFrame`).
    pub(crate) fn media_adopted(&self, element: NodeRef<'gc>) {
        if self.is_track_element(element) {
            self.track_adopted(element);
        }
        if !self.is_media(element) {
            return;
        }
        self.track_list_adopted(element);
        if self.media_data(element).is_some() {
            self.with_media(element, |media| media.adopted());
        }
    }

    /// The media elements of `context`, but for those that never did anything.
    fn context_media(&self, context: Gc<'gc, ExecutionContext>) -> Vec<NodeRef<'gc>> {
        let Some(list) = context.media.get(self.gc) else {
            return Vec::new();
        };
        (0..list.len())
            .filter_map(|index| list.get(self.gc, index)?.element.get(self.gc))
            .collect()
    }

    /// `context` is over: its media elements let go of all they have.
    pub(crate) fn abort_context_media(&self, context: Gc<'gc, ExecutionContext>) {
        let elements = self.context_media(context);
        context.media.set(self.gc, None);
        context.media_source_urls.set(self.gc, None);
        for element in elements {
            self.with_media(element, |media| media.context_destroyed());
        }
    }

    /// `window`'s page was hidden: its videos that nobody hears are paused, until it
    /// is shown again (Chromium's
    /// `WebMediaPlayerImpl::UpdateBackgroundVideoOptimizationState`).
    pub fn pause_hidden_videos(&self, window: Gc<'gc, Window>) {
        for element in self.context_media(self.window_context(window)) {
            self.with_media(element, |media| media.pause_hidden());
        }
    }

    /// `window`'s page is shown: those go on.
    pub fn resume_hidden_videos(&self, window: Gc<'gc, Window>) {
        for element in self.context_media(self.window_context(window)) {
            self.with_media(element, |media| media.resume_hidden());
        }
    }

    // --- Its microtask, tasks and timers --------------------------------------

    /// The elements whose microtask is due (`run_media_update`).
    pub fn take_media_updates(&self) -> Vec<NodeRef<'gc>> {
        let Some(list) = self.changes.media.updates.take() else {
            return Vec::new();
        };
        let updates = list.get(self.gc);
        let taken = (0..updates.len())
            .filter_map(|index| updates.get(self.gc, index))
            .collect();
        updates.clear(self.gc);
        self.changes.media.updates.set(Some(list));
        taken
    }

    /// What HTML has `element` do once script is done.
    pub fn run_media_update(&self, element: NodeRef<'gc>, support: &MediaSupport<'_, 'gc>) {
        self.with_media(element, |media| {
            let steps = std::mem::take(&mut media.state.steps);
            if steps & POSITION != 0 {
                media.state.position_stale = true;
            }
            if steps & SELECT != 0 {
                media.select_resource(support);
            }
            if steps & NEXT_SOURCE != 0 {
                media.load_next_source(support);
            }
            if steps & LOAD != 0 {
                media.ask_for_player();
            }
            if steps & REMOVED != 0 && !media.cx.is_connected(element) {
                media.pause(PlayError::Removed);
            }
        });
    }

    /// The promises settled in an operation (Blink's `load()`): before it
    /// returns.
    pub fn take_settled_plays(&self) -> Vec<SettledPlays> {
        let settled = self.changes.media.settled.take();
        for plays in &settled {
            self.plays_settled(plays);
        }
        settled
    }

    /// Whether what `document` has may play though the user hasn't just acted
    /// on it (Blink's `AutoplayPolicy::IsDocumentAllowedToPlay`): they have in
    /// its frame, or, if it may use `autoplay`, in one around it.
    fn may_autoplay(&self, document: NodeRef<'gc>) -> bool {
        if self.changes.media.autoplay_without_gesture.get() {
            return true;
        }
        // Only what a page shows is asked.
        let Some(mut frame) = self.frame_of_document(document) else {
            return true;
        };
        let delegated =
            self.document_allows_feature(document, site::PermissionsPolicyFeature::Autoplay);
        loop {
            if self.frame_user_activated(frame) {
                return true;
            }
            match self.frame_parent(frame) {
                Some(parent) if delegated => frame = parent,
                _ => return false,
            }
        }
    }

    /// Whether `play()` may play what `document` has (Blink's
    /// `AutoplayPolicy::RequestPlay`): also in a window that the user has just
    /// had opened, by acting on its opener.
    fn may_play(&self, document: NodeRef<'gc>) -> bool {
        let just_opened = || {
            let opener = self.frame_opener(self.frame_of_document(document)?)?;
            let window = self.window_of(self.frame_document(opener)?)?;
            Some(self.has_transient_activation(window))
        };
        self.may_autoplay(document) || just_opened().unwrap_or(false)
    }

    /// `play()`'s promise `promise`, of an element of `document`, is yet to
    /// be settled.
    fn play_waits(&self, document: NodeRef<'gc>, promise: u64) {
        // One script made (`createHTMLDocument()`) has no window: its
        // maker's, whose origin it has.
        let document = match self.window_of(document) {
            Some(_) => document,
            None => self.origin_document(document),
        };
        let waiting = &self.changes.media.waiting;
        let mut all = waiting.take();
        all.push((self.node_id(document), promise));
        waiting.set(all);
    }

    fn plays_settled(&self, plays: &SettledPlays) {
        let waiting = &self.changes.media.waiting;
        let mut all = waiting.take();
        all.retain(|(_, promise)| !plays.promises.contains(promise));
        waiting.set(all);
    }

    /// The `play()`s' promises of `document`'s realm that wait, taken: it
    /// goes, and they with it, never settled.
    pub fn take_waiting_plays(&self, document: NodeRef<'gc>) -> Vec<u64> {
        let document = self.node_id(document);
        let waiting = &self.changes.media.waiting;
        let (gone, stay): (Vec<_>, Vec<_>) = waiting
            .take()
            .into_iter()
            .partition(|(of, _)| *of == document);
        waiting.set(stay);
        gone.into_iter().map(|(_, promise)| promise).collect()
    }

    /// `element`'s task numbered `task` is due: what is to be done; none if
    /// it was called off, or done here.
    pub fn take_media_task(&self, element: NodeRef<'gc>, task: u64) -> Option<DueMediaTask<'gc>> {
        self.with_media(element, |media| media.take_task(task))
    }

    /// `element`'s timer `timer` is due, at `now`.
    pub fn media_timer_due(
        &self,
        element: NodeRef<'gc>,
        action: NativeAction,
        timer: u64,
        now: f64,
    ) {
        self.with_media(element, |media| match action {
            NativeAction::MediaProgress if timer == media.state.progress_timer => {
                media.progress_due(now);
            }
            NativeAction::MediaTimeUpdate if timer == media.state.update_timer => {
                media.time_update_due(now);
            }
            NativeAction::MediaIdle if timer == media.state.idle_timer => media.idle_due(now),
            NativeAction::MediaClick if timer == media.state.click_timer => {
                media.state.click_timer = 0;
                if !std::mem::take(&mut media.state.is_paused_by_click) {
                    media.play();
                }
            }
            _ => {}
        });
    }

    // --- What its host tells --------------------------------------------------

    /// The host made `player` for `load` (or could not).
    pub fn media_player_made(&self, load: &MediaLoad, player: Option<Box<dyn MediaPlayer>>) {
        let Some(element) = self.node_by_id(load.element) else {
            return;
        };
        self.with_media(element, |media| {
            if media.state.load != load.player {
                return;
            }
            match player {
                Some(player) => {
                    player.set_volume(media.effective_volume());
                    if self.has_loop(element) {
                        player.set_loop(true);
                    }
                    let source = player.source();
                    media.state.player = Some(player);
                    media.open_source(source);
                    if (media.state.playback_rate, media.state.preserves_pitch) != (1.0, true) {
                        media.speed_changed();
                    }
                }
                None => media.failed(&MediaFailure {
                    network: false,
                    message: String::new(),
                    opaque: false,
                }),
            }
        });
    }

    /// `event` happened to the player `element` got for its load `player`.
    /// Nothing for one it has let go of.
    pub fn media_player_event(&self, element: NodeRef<'gc>, player: u64, event: &MediaPlayerEvent) {
        if self.media_data(element).is_none() {
            return;
        }
        self.with_media(element, |media| {
            if media.state.load != player || media.state.player.is_none() {
                return;
            }
            match event {
                MediaPlayerEvent::Loading(loading) => media.set_loading(*loading),
                MediaPlayerEvent::Metadata {
                    duration,
                    video,
                    has_sound,
                } => {
                    media.state.duration = *duration;
                    media.state.has_sound = *has_sound;
                    media.set_video(*video);
                    media.set_ready(MediaReadyState::Metadata);
                    let window = media.window();
                    if window.is_some_and(|window| self.page_hidden(window)) {
                        media.pause_hidden();
                    }
                }
                MediaPlayerEvent::Resized(size) => {
                    media.set_video(Some(*size));
                    media.fire(names::event::RESIZE);
                }
                MediaPlayerEvent::Duration(duration) => media.set_duration(*duration),
                MediaPlayerEvent::Ready(ready) => media.set_ready(*ready),
                MediaPlayerEvent::StartedAgain => media.started_again(),
                MediaPlayerEvent::Ended => media.reached_end(),
                MediaPlayerEvent::Failed(failure) => media.failed(failure),
            }
        });
    }

    /// The `MediaSource` that `element` plays is `duration` seconds long now. If it
    /// `turned_out` to be, by what was appended, `element` hears it with what there is
    /// to play, if it hasn't heard that yet.
    pub(crate) fn media_source_duration_changed(
        &self,
        element: NodeRef<'gc>,
        duration: f64,
        turned_out: bool,
    ) {
        self.with_media(element, |media| {
            if !turned_out || media.state.ready != MediaReadyState::Nothing {
                media.source_duration_changed(duration);
            }
        });
    }

    /// Something was appended to the `MediaSource` that `element` plays.
    pub(crate) fn media_source_came(&self, element: NodeRef<'gc>) {
        self.with_media(element, |media| {
            if media.state.progress_timer == 0 {
                media.start_progress_timer();
            }
        });
    }

    /// The `MediaSource` that `element` plays can't go on: it hears it in a task of its
    /// own, as if it were its player that says so.
    pub(crate) fn media_source_failed(&self, element: NodeRef<'gc>, failure: MediaFailure) {
        self.with_media(element, |media| {
            media.queue(MediaTask::Failed(failure));
        });
    }

    // --- `MediaError`, `TimeRanges` ---------------------------------------------

    pub fn media_error_code(&self, error: Gc<'gc, MediaError>) -> u16 {
        error.code.get()
    }

    pub fn media_error_message(&self, error: Gc<'gc, MediaError>) -> &'gc str {
        error.into_ref().message.get()
    }

    pub(crate) fn media_error_wrapper_edge(&self, error: Gc<'gc, MediaError>) -> &'gc JsEdge {
        &error.into_ref().wrapper
    }

    pub fn new_time_ranges(&self, ranges: Vec<(f64, f64)>) -> Gc<'gc, TimeRanges> {
        self.gc.alloc_in(
            &sites::OTHER,
            TimeRangesInit {
                ranges: External::new(ranges.into_boxed_slice()),
                wrapper: (),
            },
        )
    }

    pub fn time_ranges(&self, ranges: Gc<'gc, TimeRanges>) -> &'gc [(f64, f64)] {
        ranges.into_ref().ranges.get()
    }

    pub(crate) fn time_ranges_wrapper_edge(&self, ranges: Gc<'gc, TimeRanges>) -> &'gc JsEdge {
        &ranges.into_ref().wrapper
    }

    /// `getVideoPlaybackQuality()` of `element`, a `<video>`, `created` milliseconds after
    /// its window's time origin.
    pub fn new_playback_quality(
        &self,
        element: NodeRef<'gc>,
        created: f64,
    ) -> Gc<'gc, VideoPlaybackQuality> {
        let quality = self.read_media(element, |state| Some(state.player.as_ref()?.quality()));
        self.gc.alloc_in(
            &sites::OTHER,
            VideoPlaybackQualityInit {
                created: Cell::new(created),
                quality: External::new(quality.unwrap_or_default()),
                wrapper: (),
            },
        )
    }

    /// When it was created, and what it is.
    pub fn playback_quality(
        &self,
        quality: Gc<'gc, VideoPlaybackQuality>,
    ) -> (f64, PlaybackQuality) {
        let quality = quality.into_ref();
        (quality.created.get(), *quality.quality.get())
    }

    pub(crate) fn playback_quality_wrapper_edge(
        &self,
        quality: Gc<'gc, VideoPlaybackQuality>,
    ) -> &'gc JsEdge {
        &quality.into_ref().wrapper
    }
}

impl MediaState {
    /// Whether its picture may be another one than script was told of last.
    fn may_have_picture(&self) -> bool {
        let goes_on = self.playing && self.ready > MediaReadyState::CurrentData;
        let has_one = self.ready >= MediaReadyState::CurrentData && self.video.is_some();
        has_one && (goes_on || self.may_have_changed)
    }

    /// Whether a poster would be shown, not the file's pictures.
    fn shows_poster(&self) -> bool {
        self.show_poster || !self.has_picture
    }

    /// HTML's "ended playback", though it is to start again.
    fn ended(&self) -> bool {
        self.at_end && self.ready >= MediaReadyState::Metadata && self.duration.is_finite()
    }

    /// Where the player is (HTML's "current playback position").
    fn player_position(&self) -> f64 {
        if self.ready == MediaReadyState::Nothing {
            0.0
        } else if self.ended() {
            self.duration
        } else {
            self.player
                .as_ref()
                .map_or(self.position, |player| player.position())
        }
    }

    /// Where it has gone on to, if `position` doesn't say any more.
    fn moved_on(&self) -> Option<f64> {
        (self.position_stale && !self.paused && self.ready > MediaReadyState::CurrentData)
            .then(|| self.player_position())
    }

    fn seekable(&self) -> Option<TimeRange> {
        self.player.as_ref()?.seekable()
    }
}

/// Adds `from` to `to` to `ranges`, which stay in order and apart.
fn add_range(ranges: &mut Vec<TimeRange>, (mut from, mut to): TimeRange) {
    ranges.retain(|range| {
        let apart = range.1 < from || to < range.0;
        if !apart {
            (from, to) = (from.min(range.0), to.max(range.1));
        }
        apart
    });
    let after = ranges.partition_point(|range| range.0 < from);
    ranges.insert(after, (from, to));
}

impl<'gc> Media<'_, '_, 'gc> {
    fn document(&self) -> NodeRef<'gc> {
        self.cx.document_of(self.element)
    }

    /// The window of its document, while it is shown: one no window shows
    /// (`createHTMLDocument()`'s, a template's contents') loads nothing, and
    /// tells no one.
    fn window(&self) -> Option<Gc<'gc, Window>> {
        let document = self.document();
        self.cx
            .window_of(document)
            .filter(|_| !self.cx.is_discarded(document))
    }

    /// What has a document's list keep the element: something of it is on
    /// its way, or it plays, or would if enough of the file were there.
    fn pending_activity(&self) -> bool {
        // Nothing comes to a `MediaSource` by itself, though it is loading all the time.
        let is_file = self.data.media_source.get(self.cx.gc).is_none();
        self.data.delaying.get(self.cx.gc).is_some()
            || (self.state.network == MediaNetworkState::Loading && is_file)
            || self.state.seeking
            || (self.state.player.is_some() && self.would_play())
            || self.cx.awaits_picture(self.data, &self.state)
    }

    /// Its place in its document's list, as it is now.
    fn keep(&self) {
        let gc = self.cx.gc;
        let kept = self.pending_activity();
        let entry = match self.data.listed.get(gc) {
            Some(entry) => entry,
            None if !kept => return,
            None => {
                let Some(window) = self.window() else {
                    return;
                };
                let context = self.cx.window_context(window);
                let list = match context.media.get(gc) {
                    Some(list) => list,
                    None => {
                        let list = HeapVector::new(gc, 1);
                        context.media.set(gc, Some(list));
                        list
                    }
                };
                crate::intersection::prune(self.cx, list, |entry: Gc<'gc, MediaRef>| {
                    entry.element.get(gc).is_some()
                });
                let entry = gc.alloc_in(
                    &sites::OTHER,
                    MediaRefInit {
                        element: Some(self.element),
                        kept: None,
                    },
                );
                list.push(gc, entry);
                self.data.listed.set(gc, Some(entry));
                entry
            }
        };
        entry.kept.set(gc, kept.then_some(self.element));
    }

    /// Out of its document's list.
    fn unlist(&self) {
        let gc = self.cx.gc;
        if let Some(entry) = self.data.listed.get(gc) {
            entry.element.set(gc, None);
            entry.kept.set(gc, None);
            self.data.listed.set(gc, None);
        }
    }

    // --- Tasks ------------------------------------------------------------------

    fn queue(&mut self, task: MediaTask) {
        let Some(window) = self.window() else {
            return;
        };
        self.state.last_task = self
            .state
            .last_task
            .checked_add(1)
            .expect("fewer than 2^64 tasks");
        let number = self.state.last_task;
        self.state.tasks.push_back((number, task));
        self.cx.push_element_task(
            window,
            self.element,
            names::NONE,
            crate::window::MEDIA,
            number,
        );
    }

    /// `event` is to fire: whatever controls show has one when it changes
    /// (Blink's listen to them).
    fn fire(&mut self, event: NameId) {
        self.shows = true;
        self.controls_hear(event);
        self.queue(MediaTask::Fire(event));
    }

    /// `error` is to fire at `source`, which can't be used.
    fn source_failed(&mut self, source: NodeRef<'gc>) {
        if self.window().is_none() {
            return;
        }
        let gc = self.cx.gc;
        let failed = match self.data.failed_sources.get(gc) {
            Some(failed) => failed,
            None => {
                let failed = HeapVector::new(gc, 1);
                self.data.failed_sources.set(gc, Some(failed));
                failed
            }
        };
        failed.push(gc, source);
        self.queue(MediaTask::SourceFailed);
    }

    /// The promises of the `play()`s so far are to be settled.
    fn settle_plays(&mut self, error: Option<PlayError>) {
        let promises = std::mem::take(&mut self.state.plays);
        if !promises.is_empty() {
            self.queue(MediaTask::Settle(SettledPlays { promises, error }));
        }
    }

    fn settle_now(&self, plays: SettledPlays) {
        let settled = &self.cx.changes.media.settled;
        let mut all = settled.take();
        all.push(plays);
        settled.set(all);
        self.cx.want_microtask(Microtasks::PLAYS);
    }

    fn take_task(&mut self, number: u64) -> Option<DueMediaTask<'gc>> {
        let index = self
            .state
            .tasks
            .iter()
            .position(|(queued, _)| *queued == number)?;
        let (_, task) = self.state.tasks.remove(index)?;
        match task {
            MediaTask::Fire(event) => Some(DueMediaTask::Fire(self.element, event)),
            MediaTask::Settle(plays) => {
                self.cx.plays_settled(&plays);
                Some(DueMediaTask::Settle(plays))
            }
            MediaTask::SourceFailed => {
                let failed = self.data.failed_sources.get(self.cx.gc)?;
                let source = failed.get(self.cx.gc, 0)?;
                failed.remove(self.cx.gc, 0);
                Some(DueMediaTask::Fire(source, names::event::ERROR))
            }
            MediaTask::StopDelaying(document) => {
                self.stop_delaying(document);
                None
            }
            MediaTask::Deferred => {
                self.set_delaying(false);
                if self.state.deferred == Deferred::Asked {
                    self.start_deferred_load();
                } else {
                    self.state.deferred = Deferred::Waiting;
                }
                None
            }
            MediaTask::Failed(failure) => {
                self.failed(&failure);
                None
            }
        }
    }

    /// The load algorithm's: the events queued never fire, the promises to
    /// settle are settled now.
    fn call_off_tasks(&mut self) {
        for (_, task) in std::mem::take(&mut self.state.tasks) {
            match task {
                MediaTask::Settle(plays) => self.settle_now(plays),
                MediaTask::StopDelaying(document) => self.stop_delaying(document),
                MediaTask::Fire(_)
                | MediaTask::SourceFailed
                | MediaTask::Deferred
                | MediaTask::Failed(..) => {}
            }
        }
        self.data.failed_sources.set(self.cx.gc, None);
    }

    /// `step` is due in the element's microtask.
    fn step(&mut self, step: u8) {
        if self.state.steps == 0 {
            let updates = &self.cx.changes.media.updates;
            let list = updates
                .take()
                .unwrap_or_else(|| Persistent::new(self.cx.gc, HeapVector::new(self.cx.gc, 1)));
            list.get(self.cx.gc).push(self.cx.gc, self.element);
            updates.set(Some(list));
            self.cx.want_microtask(Microtasks::MEDIA);
        }
        self.state.steps |= step;
    }

    // --- The document's load event ------------------------------------------------

    /// HTML's "delaying-the-load-event flag".
    fn set_delaying(&mut self, delays: bool) {
        let gc = self.cx.gc;
        let current = self.data.delaying.get(gc);
        if delays == current.is_some() {
            return;
        }
        match current {
            None => {
                let document = self.document();
                self.cx.change_load_delay(document, true);
                self.data.delaying.set(gc, Some(document));
            }
            Some(document) => {
                self.data.delaying.set(gc, None);
                let document = self.cx.node_id(document);
                // The window's `load` comes after what this element queued.
                if self.state.tasks.is_empty() || self.window().is_none() {
                    self.stop_delaying(document);
                } else {
                    self.queue(MediaTask::StopDelaying(document));
                }
            }
        }
    }

    fn stop_delaying(&self, document: NodeId) {
        if let Some(document) = self.cx.node_by_id(document) {
            self.cx.change_load_delay(document, false);
        }
    }

    // --- Loading --------------------------------------------------------------------

    /// HTML's "media element load algorithm".
    fn load(&mut self) {
        let position = self.current_time();
        self.stop_timers();
        self.stop_watching();
        self.state.deferred = Deferred::No;
        self.state.steps &= !(SELECT | NEXT_SOURCE | LOAD);
        self.state.stalled = false;
        self.state.fired_loaded_data = false;
        self.state.source = Source::None;
        self.data.current_source.set(self.cx.gc, None);
        self.call_off_tasks();
        if matches!(
            self.state.network,
            MediaNetworkState::Loading | MediaNetworkState::Idle
        ) {
            self.fire(names::event::ABORT);
        }
        self.drop_player();
        if self.state.network != MediaNetworkState::Empty {
            self.fire(names::event::EMPTIED);
            self.state.network = MediaNetworkState::Empty;
            self.state.ready = MediaReadyState::Nothing;
            if !self.state.paused {
                self.state.paused = true;
                let promises = std::mem::take(&mut self.state.plays);
                if !promises.is_empty() {
                    self.settle_now(SettledPlays {
                        promises,
                        error: Some(PlayError::Load),
                    });
                }
            }
            self.set_position(0.0);
            if position != 0.0 {
                self.time_update(false);
            }
        }
        self.set_playback_rate(self.state.default_playback_rate);
        self.data.error.set(self.cx.gc, None);
        self.state.can_autoplay = true;
        self.select();
    }

    /// HTML's "resource selection algorithm", as far as it goes at once.
    fn select(&mut self) {
        self.state.network = MediaNetworkState::NoSource;
        self.set_show_poster(true);
        self.state.played.clear();
        self.state.sought = 0.0;
        self.state.duration = f64::NAN;
        self.set_delaying(true);
        let src = self
            .cx
            .attribute_value_by_id(self.element, names::local::SRC);
        let source = src.and_then(|src| self.source_at(&src.borrow().to_str()));
        self.data.selected_source.set(self.cx.gc, source);
        self.step(SELECT);
        self.cx.element_asked_for_load(self.element, false);
    }

    /// The rest of it, once script is done.
    fn select_resource(&mut self, support: &MediaSupport<'_, 'gc>) {
        let selected = self.data.selected_source.get(self.cx.gc);
        self.data.selected_source.set(self.cx.gc, None);
        let attribute = self
            .cx
            .attribute_value_by_id(self.element, names::local::SRC);
        // In no document that is shown, it is as if there were nothing to
        // load, till it comes into one (`adopted`): what a page clones from
        // a template's contents is loaded where it is put.
        let nothing = attribute.is_none() && self.source_after(None).is_none();
        if nothing || self.window().is_none() {
            self.state.network = MediaNetworkState::Empty;
            self.set_delaying(false);
            return;
        }
        self.state.network = MediaNetworkState::Loading;
        self.fire(names::event::LOADSTART);
        let Some(src) = attribute else {
            self.data.before_pointer.set(self.cx.gc, None);
            self.load_next_source(support);
            return;
        };
        self.state.source = Source::Attribute;
        let src = src.to_owned();
        let failure = match &*src.to_str() {
            "" => Some("Empty src attribute"),
            src => self.load_url(src, selected, None, support).err(),
        };
        if let Some(message) = failure {
            self.failed(&MediaFailure {
                network: false,
                message: format!("MEDIA_ELEMENT_ERROR: {message}"),
                opaque: false,
            });
        }
    }

    /// The first `<source>` child after `child` (from the first child
    /// without one).
    fn source_after(&self, child: Option<NodeRef<'gc>>) -> Option<NodeRef<'gc>> {
        let mut at = match child {
            Some(child) => self.cx.next_sibling(child),
            None => self.cx.first_child(self.element),
        };
        while let Some(node) = at {
            if self.cx.is_html_named(node, names::local::SOURCE) {
                return Some(node);
            }
            at = self.cx.next_sibling(node);
        }
        None
    }

    /// The next `<source>` that can be used is loaded; those before it that
    /// can't are told so. None left: one is waited for.
    fn load_next_source(&mut self, support: &MediaSupport<'_, 'gc>) {
        let gc = self.cx.gc;
        self.drop_player();
        while let Some(source) = self.source_after(self.data.before_pointer.get(gc)) {
            self.data.before_pointer.set(gc, Some(source));
            let attribute = |local| {
                self.cx
                    .attribute_value_by_id(source, local)
                    .map(|value| value.to_owned())
            };
            let (src, media, of_type) = (
                attribute(names::local::SRC),
                attribute(names::local::MEDIA),
                attribute(names::local::TYPE),
            );
            let matches =
                media.is_none_or(|media| (support.matches)(self.element, &media.to_str()));
            let src = src.filter(|src| matches && !src.to_str().is_empty());
            if let Some(src) = src {
                self.state.source = Source::Element;
                self.data.current_source.set(gc, Some(source));
                let of_type = of_type.as_ref().map(|of_type| of_type.to_str());
                if self
                    .load_url(&src.to_str(), None, of_type.as_deref(), support)
                    .is_ok()
                {
                    return;
                }
            }
            self.source_failed(source);
        }
        self.data.current_source.set(gc, None);
        self.stop_timers();
        self.state.source = Source::Waiting;
        self.state.network = MediaNetworkState::NoSource;
        self.set_show_poster(true);
        self.shows = true;
        self.set_delaying(false);
    }

    /// HTML's "resource fetch algorithm", up to the request, for the file at
    /// `url`, or the `MediaSource` it stood for (`selected`) or stands for, which its
    /// `<source>` says is of `of_type`; else why not.
    fn load_url(
        &mut self,
        url: &str,
        selected: Option<Gc<'gc, EventTargetImpl>>,
        of_type: Option<&str>,
        support: &MediaSupport<'_, 'gc>,
    ) -> Result<(), &'static str> {
        const REFUSED: &str = "Media load rejected by URL safety check";
        let cx = self.cx;
        let source = selected.or_else(|| self.source_at(url));
        let mut url = cx.resolve_url(self.document(), url).ok_or(REFUSED)?;
        // What it says of itself, if nothing else does.
        let data_type = (url.scheme() == "data").then(|| {
            let of_type = url.path().split([',', ';']).next().unwrap_or_default();
            if of_type.is_empty() {
                "text/plain".to_owned()
            } else {
                of_type.to_owned()
            }
        });
        let of_type = of_type
            .filter(|of_type| !of_type.is_empty())
            .or(data_type.as_deref());
        let plays = of_type.is_none_or(|of_type| (support.plays)(of_type));
        let blob = url.scheme() == "blob";
        let current_src = String::from(url.clone());
        // A media request has no user name and password, as in Blink and
        // Gecko (not even with `crossorigin=use-credentials`). One that
        // can't have them has none.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        let at = crate::CspContext::document(self.document());
        let kind = if cx.is_video(self.element) {
            ResourceKind::Video
        } else {
            ResourceKind::Audio
        };
        let prepared = cx.prepare_request_url(at, kind, url.as_str());
        if !cx.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Media,
            &site::csp::FetchMetadata::default(),
            &prepared.url,
            prepared.pre_upgrade_url.as_deref(),
        ) || !cx.mixed_content_allows_request(at, kind, &prepared.url)
        {
            return Err(REFUSED);
        }
        // HTML's order: a `<source>` of another type is passed over before.
        if plays || self.state.source == Source::Attribute {
            self.state.current_src = current_src;
        }
        if !plays {
            return Err("Unable to load URL due to content type");
        }
        if let Some(source) = source {
            if !cx.attach_media_source(source, self.element) {
                return Err("Unable to attach MediaSource");
            }
            self.data.media_source.set(cx.gc, Some(source));
        }
        self.state.request = (prepared.url, prepared.upgrade_if_insecure);
        if !blob && self.preload().is_none() {
            self.loading_to_idle();
            self.state.deferred = Deferred::Putting;
            self.queue(MediaTask::Deferred);
        } else {
            // Of a `MediaSource` something comes only as it is appended.
            if source.is_none() {
                self.start_progress_timer();
            }
            self.ask_for_player();
        }
        Ok(())
    }

    /// The `MediaSource` that `url` stands for in its document.
    fn source_at(&self, url: &str) -> Option<Gc<'gc, EventTargetImpl>> {
        let context = self.cx.window_context(self.window()?);
        // Nearly no page has one.
        context.media_source_urls.get(self.cx.gc)?;
        let url = self.cx.resolve_url(self.document(), url)?;
        self.cx.media_source_of_url(context, url.as_str())
    }

    /// Its `MediaSource` can be given what its player reads, if it plays one.
    fn open_source(&mut self, host: Option<Box<dyn MediaPlayerSource>>) {
        let source = self.data.media_source.get(self.cx.gc);
        if let (Some(source), Some(host)) = (source, host) {
            // Its page may wait for its own `load` before it gives anything.
            self.set_delaying(false);
            self.cx.open_media_source(source, host);
        }
    }

    /// It has nothing to do with its `MediaSource` any more.
    fn let_go_of_source(&mut self) {
        let gc = self.cx.gc;
        if let Some(source) = self.data.media_source.get(gc) {
            self.data.media_source.set(gc, None);
            self.cx.close_media_source(source);
        }
    }

    /// See [`Cx::media_source_duration_changed`].
    fn source_duration_changed(&mut self, duration: f64) {
        if self.state.duration == duration {
            return;
        }
        let is_past = self.current_time() > duration;
        // There is more after what was the end.
        if self.state.duration < duration {
            self.state.at_end = false;
        }
        self.state.duration = duration;
        self.fire(names::event::DURATIONCHANGE);
        if is_past && self.state.ready != MediaReadyState::Nothing {
            self.seek(duration);
        }
    }

    /// The load put off begins.
    fn start_deferred_load(&mut self) {
        self.state.deferred = Deferred::No;
        self.set_delaying(true);
        self.state.network = MediaNetworkState::Loading;
        self.start_progress_timer();
        self.step(LOAD);
        self.cx.element_asked_for_load(self.element, false);
    }

    /// The host is to make a player for the file.
    fn ask_for_player(&mut self) {
        self.state.load = self
            .state
            .load
            .checked_add(1)
            .expect("fewer than 2^64 loads");
        let cx = self.cx;
        let document = self.document();
        let (url, upgrade_if_insecure) = self.state.request.clone();
        let load = MediaLoad {
            element: cx.node_id(self.element),
            player: self.state.load,
            document: cx.node_id(document),
            url,
            cors: cx
                .attribute_value_by_id(self.element, names::local::CROSSORIGIN)
                .map(|value| ScriptCors::from_attribute(&value.borrow().to_str())),
            referrer_policy: cx.document_referrer_policy(document).effective(),
            upgrade_if_insecure,
            preload: self.preload().unwrap_or(MediaPreload::Metadata),
            is_video: cx.is_video(self.element),
            of_source: self.data.media_source.get(cx.gc).is_some(),
        };
        let loads = &cx.changes.media.loads;
        let mut all = loads.take();
        all.push(load);
        loads.set(all);
    }

    /// Its pictures are of `size`, and it is laid out as they are.
    fn set_video(&mut self, size: Option<Size>) {
        if std::mem::replace(&mut self.state.video, size) != size {
            self.cx.set_needs_reattach(self.element);
        }
    }

    fn set_show_poster(&mut self, show: bool) {
        self.change_poster_state(|state| state.show_poster = show);
    }

    fn set_has_picture(&mut self, has: bool) {
        self.change_poster_state(|state| state.has_picture = has);
    }

    /// Its poster comes, or goes, by what `change` does: it is laid out anew then.
    fn change_poster_state(&mut self, change: impl FnOnce(&mut MediaState)) {
        let shown = self.state.shows_poster();
        change(&mut self.state);
        if self.state.shows_poster() != shown && self.cx.image_state(self.element).is_some() {
            self.cx.set_needs_reattach(self.element);
        }
    }

    /// The player, or the one asked for, is wanted no more.
    fn drop_player(&mut self) {
        self.state.player = None;
        self.let_go_of_source();
        self.state.told_picture = 0;
        self.set_video(None);
        self.set_has_picture(false);
        self.state.playing = false;
        self.state.is_paused_hidden = false;
        self.state.at_end = false;
        self.state.seeking = false;
        // What a player asked for before is made for is no load of its.
        self.state.load = self
            .state
            .load
            .checked_add(1)
            .expect("fewer than 2^64 loads");
    }

    /// How much is to be loaded before it plays: none for nothing.
    fn preload(&self) -> Option<MediaPreload> {
        if self.has_autoplay() {
            return Some(MediaPreload::Auto);
        }
        let preload = self
            .cx
            .attribute_value_by_id(self.element, names::local::PRELOAD);
        let is = |keyword: &str| {
            preload
                .as_ref()
                .is_some_and(|value| value.borrow().to_str().eq_ignore_ascii_case(keyword))
        };
        if is("none") && !self.state.ignore_preload_none {
            None
        } else if is("auto") || is("") {
            Some(MediaPreload::Auto)
        } else {
            Some(MediaPreload::Metadata)
        }
    }

    fn preload_changed(&mut self) {
        let Some(preload) = self.preload() else {
            return;
        };
        if let Some(player) = &self.state.player {
            player.set_preload(preload);
        }
        match self.state.deferred {
            Deferred::Waiting => self.start_deferred_load(),
            Deferred::Putting => self.state.deferred = Deferred::Asked,
            Deferred::No | Deferred::Asked => {}
        }
    }

    /// A `<source>` came among its children.
    fn source_added(&mut self) {
        if self
            .cx
            .attribute_value_by_id(self.element, names::local::SRC)
            .is_some()
        {
            return;
        }
        if self.state.network == MediaNetworkState::Empty {
            self.select();
        } else if self.state.source == Source::Waiting
            && self
                .source_after(self.data.before_pointer.get(self.cx.gc))
                .is_some()
        {
            self.state.source = Source::Element;
            self.set_delaying(true);
            self.state.network = MediaNetworkState::Loading;
            self.step(NEXT_SOURCE);
            self.cx.element_asked_for_load(self.element, false);
        }
    }

    /// More of the file is on its way (`loading`), or no more is for now.
    fn set_loading(&mut self, loading: bool) {
        match (self.state.network, loading) {
            (MediaNetworkState::Idle, true) => {
                self.start_progress_timer();
                self.state.network = MediaNetworkState::Loading;
            }
            (MediaNetworkState::Loading, false) => self.loading_to_idle(),
            _ => {}
        }
    }

    fn loading_to_idle(&mut self) {
        self.state.progress_timer = 0;
        if self
            .state
            .player
            .as_ref()
            .is_some_and(|player| player.take_progress())
        {
            self.fire(names::event::PROGRESS);
        }
        self.fire(names::event::SUSPEND);
        self.state.network = MediaNetworkState::Idle;
    }

    /// The load failed, or the file can't be played (on).
    fn failed(&mut self, failure: &MediaFailure) {
        self.stop_timers();
        let message = |message: &str| {
            if failure.opaque {
                String::new()
            } else {
                message.to_owned()
            }
        };
        if self.state.ready >= MediaReadyState::Metadata {
            // Its player and its `MediaSource` may both say so.
            if self.data.error.get(self.cx.gc).is_some() {
                return;
            }
            self.state.source = Source::None;
            self.set_position(self.state.player_position());
            self.state.seeking = false;
            let code = if failure.network {
                MediaError::NETWORK
            } else {
                MediaError::DECODE
            };
            self.set_error(code, message(&failure.message));
            self.fire(names::event::ERROR);
            self.state.network = MediaNetworkState::Idle;
            self.set_delaying(false);
            self.data.current_source.set(self.cx.gc, None);
            self.update_playing();
        } else if self.state.source == Source::Element {
            if let Some(source) = self.data.current_source.get(self.cx.gc) {
                self.source_failed(source);
            }
            self.step(NEXT_SOURCE);
        } else {
            self.state.source = Source::None;
            let text = match &*failure.message {
                "" if failure.network => "MEDIA_ELEMENT_ERROR: Network error",
                "" => "MEDIA_ELEMENT_ERROR: Format error",
                text => text,
            };
            self.set_error(MediaError::SRC_NOT_SUPPORTED, message(text));
            self.drop_player();
            self.state.network = MediaNetworkState::NoSource;
            self.fire(names::event::ERROR);
            self.settle_plays(Some(PlayError::NoSource));
            self.set_delaying(false);
        }
    }

    fn set_error(&self, code: u16, message: String) {
        let error = self.cx.gc.alloc_in(
            &sites::OTHER,
            MediaErrorInit {
                code: Cell::new(code),
                message: External::new(message),
                wrapper: (),
            },
        );
        self.data.error.set(self.cx.gc, Some(error));
    }

    // --- What there is to play -----------------------------------------------------

    fn set_ready(&mut self, ready: MediaReadyState) {
        use MediaReadyState::{CurrentData, EnoughData, FutureData, Metadata};

        let old = self.state.ready;
        if ready == old {
            return;
        }
        let ran_out = old >= FutureData && ready < FutureData && self.potentially_playing();
        self.state.ready = ready;
        if ran_out {
            if !self.state.seeking {
                self.set_position(self.state.player_position());
                self.time_update(false);
            }
            self.fire(names::event::WAITING);
        }
        if old < Metadata {
            self.set_position(self.state.player_position());
            self.fire(names::event::DURATIONCHANGE);
            // Whether it has pictures or not, as in HTML and Blink.
            if self.cx.is_video(self.element) {
                self.fire(names::event::RESIZE);
            }
            self.fire(names::event::LOADEDMETADATA);
            let start = std::mem::take(&mut self.state.start);
            if start > 0.0 {
                self.seek(start);
            }
        }
        if ready >= CurrentData && self.state.video.is_some() {
            self.set_has_picture(true);
        }
        self.state.may_have_changed = true;
        let sought = self.state.seeking && ready >= CurrentData;
        if sought {
            self.finish_seek();
        }
        if ready >= CurrentData && old < CurrentData && !self.state.fired_loaded_data {
            self.state.fired_loaded_data = true;
            self.fire(names::event::LOADEDDATA);
            self.set_delaying(false);
        }
        if ready >= FutureData && old < FutureData {
            self.fire(names::event::CANPLAY);
            if self.potentially_playing() {
                self.notify_playing();
            }
        }
        if ready == EnoughData {
            // HTML's order, which web-platform-tests looks at too: Blink's,
            // WebKit's and Gecko's `canplaythrough` comes last.
            self.fire(names::event::CANPLAYTHROUGH);
            if self.eligible_for_autoplay() {
                if self.may_play_muted() {
                    self.autoplay_when_seen();
                } else {
                    self.autoplay();
                    // Once only, as in Blink: HTML would have it play again when script
                    // sends it back after its end. One that is watched plays each time
                    // it is seen.
                    self.state.can_autoplay = false;
                }
            }
        }
        // There is nothing left to be heard.
        if sought && self.state.sought >= self.state.duration {
            if self.state.paused {
                // As in Blink: Gecko fires `ended` too.
                self.state.at_end = true;
            } else {
                self.reached_end();
            }
        }
        self.update_playing();
    }

    fn set_duration(&mut self, duration: f64) {
        if self.state.duration == duration {
            return;
        }
        self.state.duration = duration;
        self.fire(names::event::DURATIONCHANGE);
        if self.state.position > duration {
            self.set_position(duration);
        }
    }

    // --- Seeking -----------------------------------------------------------------------

    /// HTML's "seek", as far as it goes at once.
    fn seek(&mut self, time: f64) {
        self.set_show_poster(false);
        if self.state.ready == MediaReadyState::Nothing {
            return;
        }
        let Some((from, to)) = self.state.seekable() else {
            self.state.seeking = false;
            return;
        };
        self.note_played();
        let time = time.min(to).max(from);
        self.state.sought = time;
        self.state.seeking = true;
        self.state.at_end = false;
        self.set_position(time);
        self.fire(names::event::SEEKING);
        if let Some(player) = &self.state.player {
            player.seek(time);
        }
        self.set_ready(MediaReadyState::Metadata);
    }

    /// The rest, once there is something to play there.
    fn finish_seek(&mut self) {
        self.state.seeking = false;
        self.time_update(false);
        self.fire(names::event::SEEKED);
    }

    /// As if it had been sent to its start as it ended, but that it plays on
    /// meanwhile (as in Gecko; Blink does send it there).
    fn started_again(&mut self) {
        self.has_played(self.state.duration);
        self.state.sought = 0.0;
        self.fire(names::event::SEEKING);
        self.time_update(false);
        self.fire(names::event::SEEKED);
    }

    // --- Playing -----------------------------------------------------------------------

    fn has_autoplay(&self) -> bool {
        self.cx
            .attribute_value_by_id(self.element, names::local::AUTOPLAY)
            .is_some()
    }

    /// HTML's "eligible for autoplay".
    fn eligible_for_autoplay(&self) -> bool {
        let sandboxed = self.cx.sandbox_flags(self.document())
            & site::sandbox::SandboxFlags::AUTOMATIC_FEATURES.bits()
            != 0;
        self.state.can_autoplay
            && self.state.paused
            && !self.state.is_paused_hidden
            && self.has_autoplay()
            && !sandboxed
            && (self.cx.may_autoplay(self.document()) || self.may_play_muted())
    }

    /// Whether it may play though the user hasn't acted on its page, as long as
    /// nobody hears it: a video, where others may not (Blink's
    /// `AutoplayPolicy::IsEligibleForAutoplayMuted`).
    fn may_play_muted(&self) -> bool {
        self.cx.is_video(self.element)
            && self.effective_volume() == 0.0
            && !self.cx.changes.media.autoplay_without_gesture.get()
    }

    /// It plays by its `autoplay`.
    fn autoplay(&mut self) {
        self.unpause();
        self.notify_playing();
        self.update_playing();
    }

    /// It is to play from now on.
    fn unpause(&mut self) {
        self.state.paused = false;
        self.set_show_poster(false);
        self.fire(names::event::PLAY);
    }

    /// It is to play as long as it is seen, whatever the user did (Blink's
    /// `AutoplayPolicy::StartAutoplayMutedWhenVisible`).
    fn autoplay_when_seen(&self) {
        if let Some(observer) = self.cx.autoplay_observer(self.document()) {
            self.cx.observe_intersection(observer, self.element);
        }
    }

    /// Whether it is seen doesn't matter any more.
    fn stop_watching(&self) {
        let purpose = IntersectionObserverPurpose::Autoplay;
        if let Some(observer) = self.cx.intersection_observer_of(self.element, purpose) {
            self.cx.unobserve_intersection(observer, self.element);
        }
    }

    /// It plays, or would if there were enough of the file.
    fn would_play(&self) -> bool {
        // An error after `HAVE_METADATA` is its end: nothing goes on.
        let failed = self.data.error.get(self.cx.gc).is_some();
        !self.state.paused && !self.state.ended() && !failed
    }

    /// HTML's "potentially playing", but for how much is there: the player
    /// waits for that itself.
    fn potentially_playing(&self) -> bool {
        self.state.ready >= MediaReadyState::Metadata && self.would_play()
    }

    /// `play()`'s steps.
    fn play(&mut self) {
        self.stop_watching();
        self.play_internal();
    }

    /// HTML's "internal play steps".
    fn play_internal(&mut self) {
        if self.state.network == MediaNetworkState::Empty {
            self.select();
        }
        if self.state.ended() {
            self.seek(0.0);
        }
        let enough = self.state.ready >= MediaReadyState::FutureData;
        if self.state.paused {
            self.unpause();
            if enough {
                self.notify_playing();
            } else {
                self.fire(names::event::WAITING);
            }
        } else if enough {
            self.settle_plays(None);
        }
        self.state.can_autoplay = false;
        self.state.is_paused_hidden = false;
        self.state.ignore_preload_none = true;
        self.preload_changed();
        self.update_playing();
    }

    /// HTML's "internal pause steps", the promises rejected for `reason`.
    fn pause(&mut self, reason: PlayError) {
        self.state.can_autoplay = false;
        self.state.is_paused_hidden = false;
        if !self.state.paused {
            self.state.paused = true;
            self.time_update(false);
            self.fire(names::event::PAUSE);
            self.set_position(self.state.player_position());
            self.settle_plays(Some(reason));
        }
        self.update_playing();
    }

    /// Its page is hidden. If nobody hears it either it is paused: neither is it
    /// decoded then, nor read.
    fn pause_hidden(&mut self) {
        let is_silent = !self.state.has_sound || self.effective_volume() == 0.0;
        if is_silent && self.cx.is_video(self.element) && self.potentially_playing() {
            let can_autoplay = self.state.can_autoplay;
            self.pause(PlayError::Hidden);
            self.state.can_autoplay = can_autoplay;
            self.state.is_paused_hidden = true;
        }
    }

    /// It goes on as if it hadn't been paused for that, if it was.
    fn resume_hidden(&mut self) {
        if self.state.is_paused_hidden {
            let can_autoplay = self.state.can_autoplay;
            self.play_internal();
            self.state.can_autoplay = can_autoplay;
        }
    }

    /// HTML's "notify about playing".
    fn notify_playing(&mut self) {
        self.fire(names::event::PLAYING);
        self.settle_plays(None);
    }

    /// All of it was heard.
    fn reached_end(&mut self) {
        // It was sent there, and that was enough.
        if self.state.at_end {
            return;
        }
        // Its player couldn't start again by itself.
        let loops = self.state.duration > 0.0 && self.cx.has_loop(self.element);
        if loops && self.state.seekable().is_some() {
            self.has_played(self.state.duration);
            self.seek(0.0);
            return;
        }
        self.state.at_end = true;
        if self.state.ended() {
            self.time_update(false);
            if !self.state.paused {
                self.set_position(self.state.player_position());
                self.state.paused = true;
                self.fire(names::event::PAUSE);
                self.settle_plays(Some(PlayError::End));
            }
            self.fire(names::event::ENDED);
        }
        self.update_playing();
    }

    /// The player is told to play, or to stop, as the state is now.
    fn update_playing(&mut self) {
        let moves = self.state.player.is_some() && self.state.playback_rate != 0.0;
        let plays = self.potentially_playing() && moves;
        if plays == self.state.playing {
            return;
        }
        if !plays {
            self.note_played();
        }
        self.state.playing = plays;
        if let Some(player) = &self.state.player {
            if plays {
                player.play();
            } else {
                player.pause();
            }
        }
        if plays {
            // It was to play before there was a source, as in Blink.
            self.set_show_poster(false);
            self.start_update_timer(None);
        } else {
            self.state.update_timer = 0;
            self.state.may_have_changed = true;
        }
    }

    fn set_playback_rate(&mut self, rate: f64) {
        if self.state.playback_rate != rate {
            self.state.playback_rate = rate;
            self.speed_changed();
            self.fire(names::event::RATECHANGE);
        }
    }

    fn speed_changed(&mut self) {
        let rate = self.state.playback_rate;
        if let Some(player) = self.state.player.as_ref().filter(|_| rate != 0.0) {
            player.set_playback_rate(rate, self.state.preserves_pitch);
        }
        self.update_playing();
    }

    fn note_played(&mut self) {
        let to = self.current_time();
        self.has_played(to);
    }

    fn has_played(&mut self, to: f64) {
        let from = self.state.sought;
        if from < to {
            add_range(&mut self.state.played, (from, to));
        }
    }

    fn muted(&self) -> bool {
        self.state
            .muted
            .unwrap_or_else(|| self.cx.has_muted_attribute(self.element))
    }

    fn effective_volume(&self) -> f64 {
        if self.muted() { 0.0 } else { self.state.volume }
    }

    fn tell_volume(&self) {
        if let Some(player) = &self.state.player {
            player.set_volume(self.effective_volume());
        }
    }

    /// Script set how loud it is, which was `was`.
    fn volume_changed(&mut self, was: f64) {
        self.fire(names::event::VOLUMECHANGE);
        if was == 0.0 {
            self.check_unmute();
        }
        // Not before it is paused, or it is heard for a moment.
        self.tell_volume();
        self.stop_watching();
    }

    /// Nobody heard it until now: it may have been let play only for that (Blink's
    /// `AutoplayPolicy::RequestAutoplayUnmute`).
    fn check_unmute(&mut self) {
        let would_play = !self.state.paused || self.state.is_paused_hidden;
        if self.effective_volume() == 0.0 || !would_play {
            return;
        }
        if self.cx.may_autoplay(self.document()) {
            // It is heard now, though its page is hidden.
            if self.state.has_sound {
                self.resume_hidden();
            }
        } else {
            self.cx.warn_console(
                Some(self.cx.node_id(self.document())),
                "Unmuting failed and the element was paused instead because the user didn't \
                 interact with the document before. https://goo.gl/xX8pDD"
                    .to_owned(),
            );
            self.pause(PlayError::Pause);
        }
    }

    // --- Where it is --------------------------------------------------------------------

    fn current_time(&mut self) -> f64 {
        if self.state.start != 0.0 {
            return self.state.start;
        }
        if let Some(position) = self.state.moved_on() {
            self.set_position(position);
        }
        self.state.position
    }

    /// What script reads till it is done.
    fn set_position(&mut self, position: f64) {
        // `min` gives the other for a duration that isn't known.
        self.state.position = position.min(self.state.duration);
        self.state.position_stale = false;
        self.step(POSITION);
    }

    /// `timeupdate`; for its timer (`periodic`) only if it moved on.
    fn time_update(&mut self, periodic: bool) {
        let position = self.state.player_position();
        let before = self.state.updated_at;
        let moved = if before.is_nan() {
            position != 0.0
        } else {
            position != before
        };
        if periodic && !moved {
            return;
        }
        self.fire(names::event::TIMEUPDATE);
        self.state.updated_at = position;
    }

    // --- Its controls, over its pictures ---------------------------------------------------

    fn set_hides_controls(&mut self, hides: bool) {
        self.shows |= self.state.hides_controls != hides;
        self.state.hides_controls = hides;
    }

    /// They go out of sight, unless they have to be seen (Blink's
    /// `ShouldHideMediaControls`): while it is paused or sent elsewhere, has no
    /// pictures, or they are used. The pointer over the pictures, or the focus
    /// there, keeps them too, but not for `long`.
    fn hide_controls(&mut self, long: bool) {
        let may_hide = !self.state.paused
            && !self.state.seeking
            && self.state.video.is_some()
            && (long || !self.state.is_pointed_at)
            && !self.cx.media_controls_in_use(self.element, long);
        if may_hide {
            self.set_hides_controls(true);
        }
    }

    /// They hide once nothing has been done with them for a while, if it plays.
    fn controls_used(&mut self) {
        if self.state.paused || !self.cx.has_media_controls(self.element) {
            return;
        }
        self.state.used_at = self.cx.now_since(self.window());
        // One timer, however often the pointer moves: it goes on from there.
        if self.state.idle_timer == 0 {
            self.state.idle_timer = self.start_timer(NativeAction::MediaIdle, IDLE_TIME, None);
        }
    }

    fn idle_due(&mut self, now: f64) {
        let used_at = self.state.used_at;
        if now < used_at + IDLE_TIME {
            self.state.idle_timer =
                self.start_timer(NativeAction::MediaIdle, IDLE_TIME, Some(used_at));
        } else {
            self.state.idle_timer = 0;
            self.hide_controls(true);
        }
    }

    /// `event` is to fire, which they go by (Blink's listen to them).
    fn controls_hear(&mut self, event: NameId) {
        if !self.cx.is_video(self.element) {
            return;
        }
        let starts_again = self.state.sought == 0.0 && self.cx.has_loop(self.element);
        match event {
            names::event::SEEKING if starts_again => {}
            names::event::PAUSE | names::event::SEEKING | names::event::EMPTIED => {
                self.set_hides_controls(false);
            }
            // Also once it is where it was sent.
            names::event::PLAYING => self.controls_used(),
            names::event::TIMEUPDATE => self.hide_controls(false),
            _ => {}
        }
    }

    // --- Timers ---------------------------------------------------------------------------

    /// A timer that does `action` in `delay` milliseconds, or that long
    /// after `from`: its number.
    fn start_timer(&mut self, action: NativeAction, delay: f64, from: Option<f64>) -> u64 {
        self.state.timers = self
            .state
            .timers
            .checked_add(1)
            .expect("fewer than 2^64 timers");
        self.cx
            .add_native_timer(self.element, action, self.state.timers, delay, from);
        self.state.timers
    }

    fn start_update_timer(&mut self, from: Option<f64>) {
        self.state.update_timer =
            self.start_timer(NativeAction::MediaTimeUpdate, TIME_UPDATE_INTERVAL, from);
    }

    fn start_progress_timer(&mut self) {
        self.state.progress_at = self.cx.now_since(self.window());
        self.state.progress_timer =
            self.start_timer(NativeAction::MediaProgress, PROGRESS_INTERVAL, None);
    }

    fn stop_timers(&mut self) {
        self.state.progress_timer = 0;
        self.state.update_timer = 0;
        self.state.idle_timer = 0;
    }

    fn time_update_due(&mut self, now: f64) {
        self.time_update(true);
        self.start_update_timer(Some(now));
    }

    fn progress_due(&mut self, now: f64) {
        if self.data.media_source.get(self.cx.gc).is_some() {
            // It was appended to: the timer starts again as it next is, so that nothing
            // keeps an element that nobody has. That nothing comes is the page's doing:
            // there is no `stalled`, as in Blink.
            self.state.progress_timer = 0;
            self.fire(names::event::PROGRESS);
            return;
        }
        self.state.progress_timer =
            self.start_timer(NativeAction::MediaProgress, PROGRESS_INTERVAL, Some(now));
        if self
            .state
            .player
            .as_ref()
            .is_some_and(|player| player.take_progress())
        {
            self.fire(names::event::PROGRESS);
            self.state.progress_at = now;
            self.state.stalled = false;
        } else if now - self.state.progress_at > STALLED_AFTER && !self.state.stalled {
            self.fire(names::event::STALLED);
            self.state.stalled = true;
            self.set_delaying(false);
        }
    }

    // --- Its document -----------------------------------------------------------------------

    fn adopted(&mut self) {
        let gc = self.cx.gc;
        self.unlist();
        self.state.ignore_preload_none = false;
        if let Some(old) = self.data.delaying.get(gc) {
            let document = self.document();
            self.cx.change_load_delay(old, false);
            self.cx.change_load_delay(document, true);
            self.data.delaying.set(gc, Some(document));
        }
        match self.state.network {
            MediaNetworkState::Loading | MediaNetworkState::Idle => {
                let plays = !self.state.paused;
                self.load();
                if plays {
                    self.play();
                }
            }
            // Of a document no window showed: it had something to load.
            MediaNetworkState::Empty
                if self
                    .cx
                    .attribute_value_by_id(self.element, names::local::SRC)
                    .is_some()
                    || self.source_after(None).is_some() =>
            {
                self.load();
            }
            // One that failed, or has nothing: it has no player.
            MediaNetworkState::Empty | MediaNetworkState::NoSource => {}
        }
    }

    /// Its document is gone: nothing comes of it any more (Blink's
    /// `HTMLMediaElement::ContextDestroyed`).
    fn context_destroyed(&mut self) {
        let gc = self.cx.gc;
        self.unlist();
        self.stop_timers();
        self.drop_player();
        self.data.selected_source.set(gc, None);
        self.state.tasks.clear();
        self.state.plays.clear();
        self.state.steps = 0;
        self.state.deferred = Deferred::No;
        self.state.source = Source::None;
        self.data.failed_sources.set(gc, None);
        self.data.current_source.set(gc, None);
        self.data.delaying.set(gc, None);
        self.state.network = MediaNetworkState::Empty;
        self.state.ready = MediaReadyState::Nothing;
        self.state.paused = true;
        self.state.position = 0.0;
    }
}
