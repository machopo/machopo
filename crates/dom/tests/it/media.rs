//! A media element's algorithms, with a player the test makes: what it
//! loads (`src`, `<source>`s, `preload`) and what is refused, what it is
//! told of a player and what it tells in turn (events and `play()`'s
//! promises, each in a task), playing, pausing and the end, what its
//! document's load event waits for, its document's change and end, and what
//! keeps it from being collected.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::media_source::Host;
use dom::{
    Cx, Dom, DomWindow, DueMediaTask, ElementTaskKind, LayoutTreeFlags, MediaFailure, MediaLoad,
    MediaNetworkState, MediaPlayer, MediaPlayerEvent, MediaPlayerSource, MediaPreload,
    MediaReadyState, MediaSupport, NodeRef, NodeRoot, PlayError, QualName, RemoteWindowParent,
    SettledPlays, names,
};
use gfx::Size;

use site::csp::{Delivery, Disposition, Policy, SelfSource};

/// What a player was told, and what it says.
#[derive(Default)]
pub(crate) struct Told {
    log: RefCell<Vec<String>>,
    pub(crate) position: Cell<f64>,
    /// Where it can be sent.
    seekable: Cell<Option<(f64, f64)>>,
    came: Cell<bool>,
    /// Of what its page gives, if it plays that.
    pub(crate) host: Host,
}

/// It plays what its page gives, or a file.
struct Player(Rc<Told>, bool);

impl Player {
    fn told(&self, what: String) {
        self.0.log.borrow_mut().push(what);
    }
}

impl MediaPlayer for Player {
    fn play(&self) {
        self.told("play".into());
    }
    fn pause(&self) {
        self.told("pause".into());
    }
    fn set_volume(&self, volume: f64) {
        self.told(format!("volume {volume}"));
    }
    fn set_playback_rate(&self, rate: f64, preserves_pitch: bool) {
        self.told(format!("rate {rate} {preserves_pitch}"));
    }
    fn set_loop(&self, looping: bool) {
        self.told(format!("loop {looping}"));
    }
    fn set_preload(&self, preload: MediaPreload) {
        self.told(format!("{preload:?}"));
    }
    fn seek(&self, to: f64) {
        self.told(format!("seek {to}"));
        self.0.position.set(to);
    }
    fn position(&self) -> f64 {
        self.0.position.get()
    }
    fn seekable(&self) -> Option<(f64, f64)> {
        self.0.seekable.get()
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        vec![(0.0, 4.0)]
    }
    fn take_progress(&self) -> bool {
        self.0.came.take()
    }
    fn picture(&self) -> Option<dom::VideoPicture> {
        None
    }
    fn quality(&self) -> dom::PlaybackQuality {
        Default::default()
    }
    fn source(&self) -> Option<Box<dyn MediaPlayerSource>> {
        self.1.then(|| self.0.host.source())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.told("gone".into());
    }
}

pub(crate) struct Page {
    pub(crate) document: NodeRoot,
    pub(crate) element: NodeRoot,
    /// After its roots.
    pub(crate) dom: Dom,
}

const AT: &str = "https://example.test/";

fn window_document<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, AT);
    document
}

/// A page with an `<audio>` that has `attributes`, in no tree.
pub(crate) fn page(attributes: &[(&str, &str)]) -> Page {
    page_with("audio", attributes)
}

pub(crate) fn page_with(name: &str, attributes: &[(&str, &str)]) -> Page {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = cx.create_element(document, QualName::html(name));
        for (name, value) in attributes {
            cx.set_attribute(element, name, value);
        }
        (cx.root(document), cx.root(element))
    });
    Page {
        document,
        element,
        dom,
    }
}

impl Page {
    pub(crate) fn on<R>(&mut self, f: impl for<'gc> FnOnce(&Cx<'_, 'gc>, NodeRef<'gc>) -> R) -> R {
        let element = self.element.clone();
        self.dom.mutate(|cx| f(cx, element.get(cx.gc)))
    }

    /// The microtask: what it is to load. A media query of "no" doesn't
    /// match, and neither a type of "no" nor an empty one plays.
    pub(crate) fn update(&mut self) -> Vec<MediaLoad> {
        self.dom.mutate(|cx| {
            let support = MediaSupport {
                matches: &|_, query| query != "no",
                plays: &|of_type| !matches!(of_type, "no" | ""),
            };
            for element in cx.take_media_updates() {
                cx.run_media_update(element, &support);
            }
        });
        self.dom.take_media_loads()
    }

    /// The tasks queued so far, run: the events (a `<source>`'s with its
    /// `src`) and the promises settled.
    pub(crate) fn tasks(&mut self) -> Vec<String> {
        let (document, element) = (self.document.clone(), self.element.clone());
        self.dom.mutate(|cx| {
            let element = element.get(cx.gc);
            let window = cx.window_of(document.get(cx.gc)).expect("a window");
            crate::run::take_element_tasks(cx, &[cx.window_context(window)])
                .into_iter()
                .filter_map(|(target, kind, _)| {
                    let number = match kind {
                        ElementTaskKind::Media(number) => number,
                        ElementTaskKind::SecurityPolicyViolation(values) => {
                            return Some(format!("violation {}", values.blocked_uri));
                        }
                        kind => panic!("{kind:?}"),
                    };
                    assert!(elise::Gc::ptr_eq(target.unwrap(), element));
                    Some(match cx.take_media_task(element, number)? {
                        DueMediaTask::Fire(at, event) if elise::Gc::ptr_eq(at, element) => {
                            names::get(event).to_string()
                        }
                        DueMediaTask::Fire(at, event) => format!(
                            "{} at {}",
                            names::get(event),
                            cx.attribute_value(at, "src")
                                .map_or("-".into(), |src| src.borrow().to_str().into_owned())
                        ),
                        DueMediaTask::Settle(plays) => settled(&plays),
                    })
                })
                .collect()
        })
    }

    /// The first load asked for, with a player made for it.
    pub(crate) fn player(&mut self) -> (u64, Rc<Told>) {
        let loads = self.update();
        assert_eq!(loads.len(), 1, "{loads:?}");
        self.make(&loads[0])
    }

    pub(crate) fn make(&mut self, load: &MediaLoad) -> (u64, Rc<Told>) {
        let told = Rc::<Told>::default();
        told.seekable.set(Some((0.0, 4.0)));
        let player = Player(told.clone(), load.of_source);
        self.dom
            .mutate(|cx| cx.media_player_made(load, Some(Box::new(player))));
        (load.player, told)
    }

    pub(crate) fn tell(&mut self, player: u64, event: MediaPlayerEvent) {
        self.on(|cx, element| cx.media_player_event(element, player, &event));
    }

    pub(crate) fn ready(&mut self, player: u64, ready: MediaReadyState) {
        self.tell(player, MediaPlayerEvent::Ready(ready));
    }

    /// `player` told that all is there, `seconds` long.
    pub(crate) fn all_there(&mut self, player: u64, seconds: f64) {
        self.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: seconds,
                video: None,
                has_sound: true,
            },
        );
        self.ready(player, MediaReadyState::CurrentData);
        self.ready(player, MediaReadyState::EnoughData);
    }

    fn state(&mut self) -> (MediaNetworkState, MediaReadyState) {
        self.on(|cx, element| {
            (
                cx.media_network_state(element),
                cx.media_ready_state(element),
            )
        })
    }

    pub(crate) fn delays_load(&self) -> bool {
        self.dom
            .read(|cx| cx.load_event_delayed(self.document.get(cx.gc)))
    }

    fn error(&mut self) -> Option<(u16, String)> {
        self.on(|cx, element| {
            cx.media_error(element).map(|error| {
                (
                    cx.media_error_code(error),
                    cx.media_error_message(error).to_owned(),
                )
            })
        })
    }

    fn position(&mut self) -> f64 {
        self.on(|cx, element| cx.media_current_time(element))
    }

    /// `play()`, its promise numbered `promise`.
    pub(crate) fn play(&mut self, promise: u64) -> Result<(), PlayError> {
        self.on(|cx, element| cx.play_media(element, promise))
    }
}

/// A page whose `<audio>` plays, as nothing told yet says.
fn playing() -> (Page, u64, Rc<Told>) {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    page.tasks();
    page.update();
    log(&told);
    (page, player, told)
}

fn settled(plays: &SettledPlays) -> String {
    match plays.error {
        None => format!("resolve {:?}", plays.promises),
        Some(error) => format!("reject {:?} {error:?}", plays.promises),
    }
}

pub(crate) fn log(told: &Told) -> Vec<String> {
    told.log.take()
}

pub(crate) fn failure(network: bool, message: &str) -> MediaPlayerEvent {
    MediaPlayerEvent::Failed(MediaFailure {
        network,
        message: message.to_owned(),
        opaque: false,
    })
}

/// A `<video>` has the size of its pictures from when it is known until it has another
/// file, and is laid out anew for each. It says so for a file without any too, before the
/// rest that is known then (HTML's "resize").
#[test]
fn a_video_has_the_size_of_its_pictures() {
    let mut page = page_with("video", &[("src", "a.mp4")]);
    in_document(&mut page);
    let size = |page: &mut Page| page.on(|cx, element| cx.video_size(element));
    // Whether it was to be laid out again since.
    let laid_out = |page: &mut Page| {
        page.on(|cx, element| {
            let flags = cx.layout_tree_flags(element);
            cx.clear_layout_tree_flags(element);
            flags.contains(LayoutTreeFlags::NEEDS_REATTACH)
        })
    };
    let loads = page.update();
    assert!(loads[0].is_video);
    let (player, _told) = page.make(&loads[0]);
    page.tasks();
    laid_out(&mut page);
    assert_eq!(size(&mut page), None);
    let metadata = |video| MediaPlayerEvent::Metadata {
        duration: 4.0,
        video,
        has_sound: true,
    };
    page.tell(player, metadata(Some(Size::new(320, 240))));
    assert_eq!(size(&mut page), Some(Size::new(320, 240)));
    assert!(laid_out(&mut page));
    let known = ["durationchange", "resize", "loadedmetadata"];
    assert_eq!(page.tasks(), known);

    page.tell(player, MediaPlayerEvent::Resized(Size::new(200, 150)));
    assert_eq!(size(&mut page), Some(Size::new(200, 150)));
    assert!(laid_out(&mut page));
    assert_eq!(page.tasks(), ["resize"]);
    page.ready(player, MediaReadyState::CurrentData);
    assert!(!laid_out(&mut page));
    page.tasks();

    page.on(|cx, element| cx.set_attribute(element, "src", "b.mp4"));
    assert_eq!(size(&mut page), None);
    assert!(laid_out(&mut page));
    let (player, _told) = page.player();
    page.tasks();
    laid_out(&mut page);
    page.tell(player, metadata(None));
    assert_eq!(size(&mut page), None);
    assert!(!laid_out(&mut page));
    assert_eq!(page.tasks(), known);
}

/// A `<video>` with a poster shows it till it plays or is sent elsewhere, and has a
/// picture to show; and again with each new load.
#[test]
fn a_video_shows_its_poster_till_it_plays() {
    use MediaReadyState::{CurrentData, EnoughData, Metadata};

    // The poster is there: whether it shows, and is to be laid out again since.
    fn shows(page: &mut Page) -> (bool, bool) {
        page.on(|cx, element| {
            let flags = cx.layout_tree_flags(element);
            cx.clear_layout_tree_flags(element);
            (
                cx.video_poster(element).is_some(),
                flags.contains(LayoutTreeFlags::NEEDS_REATTACH),
            )
        })
    }
    const POSTER: (bool, bool) = (true, false);
    const VIDEO: (bool, bool) = (false, false);
    fn video() -> Page {
        let mut page = page_with("video", &[("poster", "a.png")]);
        in_document(&mut page);
        page.on(|cx, element| {
            cx.run_image_update(element, cx.image_src(element));
            let image = dom::Image::Raster(gfx::ImageData::new(vec![0; 4]), Size::new(1, 1));
            cx.image_fetched("https://example.test/a.png", Some(image), true);
            let window = cx.window_of(cx.document_of(element)).unwrap();
            crate::run::take_element_tasks(cx, &[cx.window_context(window)]);
        });
        shows(&mut page);
        page
    }
    fn load(page: &mut Page, src: &str, has_pictures: bool) -> u64 {
        page.on(|cx, element| cx.set_attribute(element, "src", src));
        known(page, has_pictures)
    }
    /// How large the pictures of what is to load are, if it has any.
    fn known(page: &mut Page, has_pictures: bool) -> u64 {
        let (player, _told) = page.player();
        let video = has_pictures.then_some(Size::new(2, 2));
        page.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video,
                has_sound: true,
            },
        );
        page.ready(player, Metadata);
        shows(page);
        player
    }

    let mut page = video();
    assert_eq!(shows(&mut page), POSTER);
    let player = load(&mut page, "a.mp4", true);
    assert_eq!(shows(&mut page), POSTER);
    page.ready(player, EnoughData);
    assert!(shows(&mut page).0);
    page.play(1).unwrap();
    assert_eq!(shows(&mut page), (false, true));
    page.on(|cx, element| cx.pause_media(element));
    assert_eq!(shows(&mut page), VIDEO);

    // Another file, played before there is any of it: the poster stays till there is, and
    // the picture while it is sent elsewhere.
    let player = load(&mut page, "b.mp4", true);
    assert_eq!(shows(&mut page), POSTER);
    page.play(2).unwrap();
    assert!(shows(&mut page).0);
    page.ready(player, CurrentData);
    assert_eq!(shows(&mut page), (false, true));
    page.on(|cx, element| cx.set_media_current_time(element, 2.0));
    assert_eq!(shows(&mut page), VIDEO);

    // It is sent elsewhere before it plays.
    let player = load(&mut page, "c.mp4", true);
    page.ready(player, EnoughData);
    assert!(shows(&mut page).0);
    page.on(|cx, element| cx.set_media_current_time(element, 2.0));
    assert_eq!(shows(&mut page), (false, true));

    // It plays by itself.
    let mut page = video();
    page.dom.set_autoplay_without_gesture(true);
    page.on(|cx, element| cx.set_attribute(element, "autoplay", ""));
    let player = load(&mut page, "a.mp4", true);
    page.ready(player, EnoughData);
    assert!(!shows(&mut page).0);
    // At no speed, which is playing all the same.
    page.on(|cx, element| cx.set_media_default_playback_rate(element, 0.0));
    let player = load(&mut page, "b.mp4", true);
    assert!(shows(&mut page).0);
    page.ready(player, EnoughData);
    assert!(!shows(&mut page).0);

    // It was to play before there was anything to: it does once there is. If it isn't to
    // any more, that was nothing.
    for plays in [true, false] {
        let mut page = video();
        page.play(1).unwrap();
        assert!(shows(&mut page).0);
        add_sources(&mut page, &[&[("src", "a.mp4"), ("type", "no")]]);
        assert!(page.update().is_empty());
        if !plays {
            page.on(|cx, element| cx.pause_media(element));
        }
        add_sources(&mut page, &[&[("src", "a.mp4")]]);
        let player = known(&mut page, true);
        page.ready(player, EnoughData);
        assert_eq!(shows(&mut page).0, !plays, "plays: {plays}");
    }

    // One without pictures has nothing else to show.
    let mut page = video();
    let player = load(&mut page, "a.mp3", false);
    page.ready(player, EnoughData);
    page.play(1).unwrap();
    assert_eq!(shows(&mut page), POSTER);

    // Neither has one that can't be played.
    let mut page = video();
    let player = load(&mut page, "a.mp4", true);
    page.ready(player, EnoughData);
    page.play(1).unwrap();
    assert!(!shows(&mut page).0);
    page.on(|cx, element| cx.set_attribute(element, "src", ""));
    page.update();
    assert!(shows(&mut page).0);
}

/// Without a poster nothing is laid out for having shown none.
#[test]
fn a_video_without_a_poster_isnt_laid_out_as_it_plays() {
    let mut page = page_with("video", &[("src", "a.mp4")]);
    in_document(&mut page);
    let (player, _told) = page.player();
    let metadata = MediaPlayerEvent::Metadata {
        duration: 4.0,
        video: Some(Size::new(2, 2)),
        has_sound: true,
    };
    page.tell(player, metadata);
    page.on(|cx, element| cx.clear_layout_tree_flags(element));
    page.ready(player, MediaReadyState::EnoughData);
    page.play(1).unwrap();
    page.on(|cx, element| {
        let flags = cx.layout_tree_flags(element);
        assert!(!flags.contains(LayoutTreeFlags::NEEDS_REATTACH));
        assert!(cx.video_poster(element).is_none());
    });
}

#[test]
fn an_element_no_one_used() {
    let mut page = page(&[]);
    page.on(|cx, element| {
        assert_eq!(cx.media_network_state(element), MediaNetworkState::Empty);
        assert_eq!(cx.media_ready_state(element), MediaReadyState::Nothing);
        assert!(cx.media_error(element).is_none());
        assert_eq!(cx.media_current_src(element), "");
        assert!(cx.media_paused(element));
        assert!(!cx.media_ended(element));
        assert!(cx.media_duration(element).is_nan());
        assert_eq!(cx.media_current_time(element), 0.0);
        assert!(cx.media_buffered(element).is_empty());
        assert!(cx.media_seekable(element).is_empty());
        assert!(!cx.media_seeking(element));
        assert!(cx.media_played(element).is_empty());
        assert_eq!(cx.media_volume(element), 1.0);
        assert!(!cx.media_muted(element));
        assert_eq!(cx.media_playback_rate(element), 1.0);
        assert_eq!(cx.media_default_playback_rate(element), 1.0);
        assert!(cx.media_preserves_pitch(element));
    });
    assert!(!page.dom.take_microtasks().media());
}

/// `src` is loaded once script is done, and everything told in order.
#[test]
fn src_from_its_attribute_to_the_end() {
    let mut page = page(&[("src", "a.wav")]);
    assert_eq!(
        page.state(),
        (MediaNetworkState::NoSource, MediaReadyState::Nothing)
    );
    assert!(page.dom.take_microtasks().media());
    assert!(page.dom.take_media_loads().is_empty());
    assert!(page.delays_load());
    let loads = page.update();
    let (element, document) = page.dom.read(|cx| {
        (
            cx.node_id(page.element.get(cx.gc)),
            cx.node_id(page.document.get(cx.gc)),
        )
    });
    assert_eq!(
        loads,
        [MediaLoad {
            element,
            player: loads[0].player,
            document,
            url: format!("{AT}a.wav"),
            cors: None,
            referrer_policy: dom::ReferrerPolicy::StrictOriginWhenCrossOrigin,
            upgrade_if_insecure: false,
            preload: MediaPreload::Metadata,
            is_video: false,
            of_source: false,
        }]
    );
    assert_eq!(
        page.on(|cx, element| cx.media_current_src(element)),
        format!("{AT}a.wav")
    );
    assert_eq!(page.state().0, MediaNetworkState::Loading);
    let (player, told) = page.make(&loads[0]);
    assert_eq!(log(&told), ["volume 1"]);
    assert_eq!(page.tasks(), ["loadstart"]);
    assert_eq!(page.play(1), Ok(()));
    assert_eq!(page.tasks(), ["play", "waiting"]);
    assert_eq!(log(&told), ["Metadata"], "nothing to play yet");

    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: true,
        },
    );
    assert_eq!(page.tasks(), ["durationchange", "loadedmetadata"]);
    assert_eq!(page.on(|cx, element| cx.media_duration(element)), 4.0);
    assert_eq!(log(&told), ["play"], "as soon as there is something");
    assert!(page.delays_load());
    page.ready(player, MediaReadyState::CurrentData);
    assert_eq!(page.tasks(), ["loadeddata"]);
    assert!(!page.delays_load());
    page.ready(player, MediaReadyState::FutureData);
    assert_eq!(page.tasks(), ["canplay", "playing", "resolve [1]"]);
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(page.tasks(), ["canplaythrough"]);

    told.came.set(true);
    page.tell(player, MediaPlayerEvent::Loading(false));
    assert_eq!(page.state().0, MediaNetworkState::Idle);
    assert_eq!(page.tasks(), ["progress", "suspend"]);
    page.tell(player, MediaPlayerEvent::Loading(false));
    assert_eq!(page.tasks(), [""; 0]);
    // More of it, and then no more.
    page.tell(player, MediaPlayerEvent::Loading(true));
    assert_eq!(page.state().0, MediaNetworkState::Loading);
    assert_eq!(page.tasks(), [""; 0]);
    page.tell(player, MediaPlayerEvent::Loading(false));
    assert_eq!(page.tasks(), ["suspend"]);

    // Wherever the player says it is.
    told.position.set(3.9);
    page.tell(player, MediaPlayerEvent::Ended);
    page.on(|cx, element| {
        assert!(cx.media_ended(element));
        assert!(cx.media_paused(element));
        assert_eq!(cx.media_current_time(element), 4.0);
        assert_eq!(cx.media_played(element), [(0.0, 4.0)]);
    });
    assert_eq!(page.tasks(), ["timeupdate", "pause", "ended"]);
    assert_eq!(log(&told), ["pause"]);
}

/// All there at once, in one step.
#[test]
fn from_nothing_to_enough() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.tasks();
    assert_eq!(page.play(1), Ok(()));
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: true,
        },
    );
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(
        page.tasks(),
        [
            "play",
            "waiting",
            "durationchange",
            "loadedmetadata",
            "loadeddata",
            "canplay",
            "playing",
            "resolve [1]",
            "canplaythrough",
        ]
    );
}

#[test]
fn autoplay_begins_once_there_is_enough() {
    let mut page = page(&[("autoplay", ""), ("src", "a.wav")]);
    let loads = page.update();
    assert_eq!(loads[0].preload, MediaPreload::Auto);
    let (player, told) = page.make(&loads[0]);
    page.tasks();
    log(&told);
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: true,
        },
    );
    page.ready(player, MediaReadyState::FutureData);
    page.tasks();
    assert!(page.on(|cx, element| cx.media_paused(element)));
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(page.tasks(), ["canplaythrough", "play", "playing"]);
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    assert_eq!(log(&told), ["play"]);
    // Not a second time.
    page.on(|cx, element| cx.pause_media(element));
    page.ready(player, MediaReadyState::CurrentData);
    page.ready(player, MediaReadyState::EnoughData);
    assert!(page.on(|cx, element| cx.media_paused(element)));
}

/// Sent back after its end it stays there, till it is loaded again.
#[test]
fn autoplay_not_again_after_the_end() {
    let mut page = page(&[("autoplay", ""), ("src", "a.wav")]);
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    assert!(!page.paused());
    ends_and_is_sent_back(&mut page, player);
    assert!(page.paused());
    assert_eq!(
        page.tasks(),
        [
            "seeking",
            "timeupdate",
            "seeked",
            "canplay",
            "canplaythrough"
        ]
    );

    page.on(|cx, element| cx.load_media(element));
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    assert!(!page.paused());
}

/// What plays reaches its end, and script sends it to its start.
fn ends_and_is_sent_back(page: &mut Page, player: u64) {
    page.tell(player, MediaPlayerEvent::Ended);
    assert!(page.paused());
    page.tasks();
    page.on(|cx, element| cx.set_media_current_time(element, 0.0));
    page.ready(player, MediaReadyState::EnoughData);
}

/// Script that said what is to be has the last word.
#[test]
fn autoplay_not_after_pause() {
    let mut page = page(&[("autoplay", ""), ("src", "a.wav")]);
    let (player, _) = page.player();
    page.on(|cx, element| cx.pause_media(element));
    page.tasks();
    page.all_there(player, 4.0);
    assert!(page.on(|cx, element| cx.media_paused(element)));
}

#[test]
fn autoplay_not_in_a_sandbox() {
    let mut page = page(&[]);
    page.on(|cx, element| {
        let flags = site::sandbox::SandboxFlags::AUTOMATIC_FEATURES.bits();
        cx.set_sandbox(cx.document_of(element), flags, false);
        cx.set_attribute(element, "autoplay", "");
        cx.set_attribute(element, "src", "a.wav");
    });
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    assert!(page.on(|cx, element| cx.media_paused(element)));
}

/// `page`'s document in a page's main frame, as a tab shows it: the frame.
fn in_a_tab(page: &mut Page) -> u64 {
    page.on(|cx, element| {
        let frame = cx.create_frame(Some(cx.create_page(None, false, false)));
        cx.set_frame_document(frame, cx.document_of(element));
        cx.frame_id(frame)
    })
}

/// Whether the element plays by `play()`, and by `autoplay` once all of its
/// file is there.
fn plays(page: &mut Page, player: u64) -> (bool, bool) {
    page.tell(
        player,
        MediaPlayerEvent::Ready(MediaReadyState::CurrentData),
    );
    page.ready(player, MediaReadyState::EnoughData);
    let autoplays = !page.on(|cx, element| cx.media_paused(element));
    let plays = page.play(1);
    assert!(matches!(plays, Ok(()) | Err(PlayError::NotAllowed)));
    // As it was, and to autoplay again.
    page.on(|cx, element| {
        cx.pause_media(element);
        cx.load_media(element);
    });
    (plays.is_ok(), autoplays)
}

/// A page's sound waits for the user to have acted on it, or on what is
/// around it if that lets it.
#[test]
fn not_before_the_user_acts() {
    let mut page = page(&[("autoplay", ""), ("src", "a.wav")]);
    let try_it = |page: &mut Page| {
        let (player, _) = page.player();
        page.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: None,
                has_sound: true,
            },
        );
        plays(page, player)
    };
    assert_eq!(try_it(&mut page), (true, true), "no one shows it");
    let frame = in_a_tab(&mut page);
    assert_eq!(try_it(&mut page), (false, false));
    page.dom.set_autoplay_without_gesture(true);
    assert_eq!(try_it(&mut page), (true, true));
    page.dom.set_autoplay_without_gesture(false);

    // In the document before, as the browser says.
    let before = |cx: &Cx<'_, '_>, activated| {
        cx.set_frame_user_activated(cx.frame(frame).unwrap(), activated);
    };
    page.on(|cx, _| before(cx, true));
    assert_eq!(try_it(&mut page), (true, true));
    page.on(|cx, _| before(cx, false));
    assert_eq!(try_it(&mut page), (false, false));
    page.on(|cx, element| {
        let window = cx.window_of(cx.document_of(element)).unwrap();
        cx.notify_activation(window);
        cx.consume_activation(window);
    });
    assert_eq!(try_it(&mut page), (true, true), "long ago");
}

/// In an iframe, of a page in another process: what the user did there counts
/// if the page lets the iframe `autoplay`.
#[test]
fn for_what_the_user_did_around_it() {
    for (allowed, expected) in [(true, Ok(())), (false, Err(PlayError::NotAllowed))] {
        let mut page = page(&[("src", "a.wav")]);
        let frame = in_a_tab(&mut page);
        page.on(|cx, element| {
            let top =
                cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(None));
            let middle = cx.create_remote_window(
                [2; 16],
                String::new(),
                RemoteWindowParent::Remote {
                    parent: top,
                    previous: None,
                },
            );
            cx.set_frame_remote_parent(cx.frame(frame).unwrap(), middle, None);
            let origin = url::Url::parse(AT).unwrap().origin();
            let header = if allowed { "" } else { "autoplay=()" };
            let policy = site::PermissionsPolicy::create_from_parent(
                None,
                &[],
                site::permissions_policy::parse_header_value(header, &origin),
                origin,
            );
            cx.set_document_permissions_policy(cx.document_of(element), policy);
        });
        assert_eq!(page.play(1), Err(PlayError::NotAllowed));
        let top_acted = |cx: &Cx<'_, '_>, acted| {
            let top = cx.frame_of_token([1; 16], true).unwrap();
            let DomWindow::Remote(window) = cx.frame_window(top).unwrap() else {
                panic!("a remote window");
            };
            cx.set_remote_window_user_activated(window, acted);
        };
        page.on(|cx, _| top_acted(cx, true));
        assert_eq!(page.play(1), expected);
        page.on(|cx, element| {
            cx.pause_media(element);
            top_acted(cx, false);
        });
        assert_eq!(page.play(1), Err(PlayError::NotAllowed));
        page.on(|cx, _| cx.set_frame_user_activated(cx.frame(frame).unwrap(), true));
        assert_eq!(page.play(1), Ok(()), "in the iframe itself");
    }
}

/// A window the user just had opened may `play()`, though it doesn't by itself.
#[test]
fn in_a_window_just_opened() {
    let mut page = page(&[("autoplay", ""), ("src", "a.wav")]);
    let frame = in_a_tab(&mut page);
    let opener = page.on(|cx, _| {
        let opener = cx.create_frame(Some(cx.create_page(None, false, false)));
        let document = window_document(cx);
        cx.set_frame_document(opener, document);
        cx.set_frame_opener(cx.frame(frame).unwrap(), Some(opener));
        cx.frame_id(opener)
    });
    let (player, _) = page.player();
    assert_eq!(page.play(1), Err(PlayError::NotAllowed));
    page.on(|cx, _| {
        let document = cx.frame_document(cx.frame(opener).unwrap()).unwrap();
        cx.notify_activation(cx.window_of(document).unwrap());
    });
    page.all_there(player, 4.0);
    assert!(page.on(|cx, element| cx.media_paused(element)));
    assert_eq!(page.play(1), Ok(()));
    page.on(|cx, element| {
        cx.pause_media(element);
        let document = cx.frame_document(cx.frame(opener).unwrap()).unwrap();
        cx.consume_activation(cx.window_of(document).unwrap());
    });
    assert_eq!(page.play(1), Err(PlayError::NotAllowed));
}

/// A `<video>` of a tab whose user has done nothing yet, with `attributes`: all of its
/// file is there. And its frame, its player, and what that was told.
fn video_in_a_tab(attributes: &[(&str, &str)]) -> (Page, u64, u64, Rc<Told>) {
    let mut page = page_with("video", attributes);
    page.on(|cx, element| cx.set_attribute(element, "src", "a.mp4"));
    let frame = in_a_tab(&mut page);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    log(&told);
    (page, frame, player, told)
}

impl Page {
    fn paused(&mut self) -> bool {
        self.on(|cx, element| cx.media_paused(element))
    }

    /// Whether it is told when it is seen on this page.
    fn is_watched(&mut self) -> bool {
        self.dom.mutate(|cx| {
            let window = cx.window_of(self.document.get(cx.gc)).unwrap();
            let observers = cx.window_intersection_observers(window);
            observers.into_iter().any(|observer| {
                let purpose = cx.intersection_observer_options(observer).purpose;
                assert_eq!(purpose, dom::IntersectionObserverPurpose::Autoplay);
                let observed = cx.intersection_observations(observer);
                assert!(observed.len() < 2);
                !observed.is_empty()
            })
        })
    }

    fn seen(&mut self, seen: bool) {
        self.on(|cx, element| cx.media_seen(element, seen));
    }

    /// Its page is hidden, or shown again.
    fn hidden(&mut self, hidden: bool) {
        self.dom.mutate(|cx| {
            let document = self.document.get(cx.gc);
            assert!(cx.set_page_is_hidden(cx.document_page(document).unwrap(), hidden));
            let window = cx.window_of(document).unwrap();
            if hidden {
                cx.pause_hidden_videos(window);
            } else {
                cx.resume_hidden_videos(window);
            }
        });
    }

    fn acted(&mut self, frame: u64, acted: bool) {
        self.on(|cx, _| cx.set_frame_user_activated(cx.frame(frame).unwrap(), acted));
    }
}

const MUTED_AUTOPLAY: &[(&str, &str)] = &[("autoplay", ""), ("muted", "")];

/// Nobody hears it: it plays by `autoplay` though the user has done nothing, as long as
/// it is seen, and goes on where it was.
#[test]
fn a_muted_video_plays_while_it_is_seen() {
    let (mut page, _, _, told) = video_in_a_tab(MUTED_AUTOPLAY);
    assert!(page.paused() && page.is_watched());
    page.seen(false);
    assert_eq!(page.tasks(), [""; 0], "it hasn't played");
    page.seen(true);
    assert!(!page.paused());
    assert_eq!(page.tasks(), ["play", "playing"]);
    assert_eq!(log(&told), ["play"]);
    // As it does already.
    page.seen(true);
    assert_eq!(page.tasks(), [""; 0]);
    told.position.set(1.5);
    page.seen(false);
    assert!(page.paused() && page.is_watched());
    assert_eq!(page.tasks(), ["timeupdate", "pause"]);
    assert_eq!(log(&told), ["pause"]);
    page.seen(true);
    assert_eq!(page.tasks(), ["play", "playing"]);
    assert_eq!(log(&told), ["play"]);
    assert_eq!(page.position(), 1.5);
}

/// Sent back after its end it plays once it is seen anew, or as it can be heard by then
/// (both as in Blink).
#[test]
fn a_muted_video_that_ended() {
    let (mut page, _, player, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    ends_and_is_sent_back(&mut page, player);
    assert!(page.paused() && page.is_watched());
    page.seen(false);
    page.seen(true);
    assert!(!page.paused());

    let (mut page, frame, player, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    page.acted(frame, true);
    page.on(|cx, element| cx.set_media_muted(element, false));
    assert!(!page.paused());
    ends_and_is_sent_back(&mut page, player);
    assert!(!page.paused());
}

/// Paused by a click on its pictures it stays so, seen or not.
#[test]
fn a_muted_video_the_user_paused() {
    let (mut page, ..) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    assert!(!page.paused());
    page.on(|cx, element| cx.media_pictures_clicked(element));
    assert!(page.paused() && !page.is_watched());
}

/// It waits to be seen whatever the user has done; not if everything may play, nor
/// does what is heard, or has no pictures.
#[test]
fn what_waits_to_be_seen() {
    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.dom.mutate(|cx| {
        let window = cx.window_of(page.document.get(cx.gc)).unwrap();
        let observers = cx.window_intersection_observers(window);
        assert_eq!(observers.len(), 1);
        let options = cx.intersection_observer_options(observers[0]);
        let none = [gfx::MarginLength::Px(0.0); 4];
        assert_eq!((options.root_margin, options.scroll_margin), (none, none));
    });

    let try_it = |name: &str, attributes: &[(&str, &str)], acted: bool, all_may: bool| {
        let mut page = page_with(name, attributes);
        page.on(|cx, element| cx.set_attribute(element, "src", "a.mp4"));
        page.dom.set_autoplay_without_gesture(all_may);
        let frame = in_a_tab(&mut page);
        page.acted(frame, acted);
        let (player, _) = page.player();
        page.all_there(player, 4.0);
        (page.is_watched(), !page.paused())
    };
    let (waits, plays, neither) = ((true, false), (false, true), (false, false));
    assert_eq!(try_it("video", MUTED_AUTOPLAY, false, false), waits);
    assert_eq!(try_it("video", MUTED_AUTOPLAY, true, false), waits);
    assert_eq!(try_it("video", MUTED_AUTOPLAY, false, true), plays);
    assert_eq!(try_it("video", &[("autoplay", "")], false, false), neither);
    assert_eq!(try_it("video", &[("autoplay", "")], true, false), plays);
    assert_eq!(try_it("video", &[("muted", "")], true, false), neither);
    assert_eq!(try_it("audio", MUTED_AUTOPLAY, false, false), neither);
    assert_eq!(try_it("audio", MUTED_AUTOPLAY, true, false), plays);
}

/// Once its page has let go of it, it is paused for good.
#[test]
fn a_muted_video_that_was_taken_out() {
    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    fn put_in<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) {
        cx.append_child(cx.document_of(element), element).unwrap();
    }
    page.on(put_in);
    page.seen(true);
    assert!(!page.paused());
    page.on(|cx, element| cx.remove(element));
    page.update();
    assert!(page.paused());
    page.seen(false);
    page.on(put_in);
    page.seen(true);
    assert!(page.paused());
}

/// The console says what it is whose file is asked for by `https:` instead.
#[test]
fn what_is_upgraded() {
    for (name, called) in [
        ("audio", "insecure audio file"),
        ("video", "insecure video"),
    ] {
        let mut page = page_with(name, &[("src", "http://b.test/a.mp4")]);
        page.on(|cx, element| {
            cx.set_document_prohibits_mixed_security_contexts(cx.document_of(element), true);
        });
        assert_eq!(page.update()[0].url, "https://b.test/a.mp4");
        let notes = page.dom.take_console_notes();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].text.contains(called), "{}", notes[0].text);
    }
}

/// One that nobody hears, which script plays, in a tab whose user has done nothing yet.
fn plays_silently() -> (Page, u64, u64, Rc<Told>) {
    let (mut page, frame, player, told) = video_in_a_tab(&[("muted", "")]);
    page.play(1).unwrap();
    assert_eq!(page.tasks(), ["play", "playing", "resolve [1]"]);
    log(&told);
    (page, frame, player, told)
}

/// Nobody sees or hears it: it is paused as long as its page is hidden, and goes on
/// from there.
#[test]
fn a_silent_video_rests_while_its_page_is_hidden() {
    let (mut page, _, player, told) = plays_silently();
    told.position.set(1.5);
    page.hidden(true);
    assert!(page.paused());
    assert_eq!(page.tasks(), ["timeupdate", "pause"]);
    assert_eq!(log(&told), ["pause"]);
    page.hidden(false);
    assert!(!page.paused());
    assert_eq!(page.tasks(), ["play", "playing"]);
    assert_eq!(log(&told), ["Metadata", "play"]);
    assert_eq!(page.position(), 1.5);
    // Each time.
    page.hidden(true);
    assert!(page.paused());
    page.hidden(false);
    // But not once it is over.
    told.position.set(4.0);
    page.tell(player, MediaPlayerEvent::Ended);
    assert!(page.paused());
    page.hidden(true);
    page.hidden(false);
    assert!(page.paused());
}

/// Others play on; and none plays that didn't.
#[test]
fn what_rests_while_its_page_is_hidden() {
    let try_it = |name: &str, attributes: &[(&str, &str)], has_sound: bool| {
        let mut page = page_with(name, attributes);
        page.on(|cx, element| cx.set_attribute(element, "src", "a.mp4"));
        page.dom.set_autoplay_without_gesture(true);
        in_a_tab(&mut page);
        let (player, _) = page.player();
        page.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: Some(Size::new(4, 3)),
                has_sound,
            },
        );
        page.ready(player, MediaReadyState::EnoughData);
        page.play(1).unwrap();
        page.hidden(true);
        page.paused()
    };
    assert!(!try_it("video", &[], true));
    assert!(try_it("video", &[], false));
    assert!(try_it("video", &[("muted", "")], true));
    assert!(!try_it("audio", &[("muted", "")], true));

    let (mut page, _, _, told) = video_in_a_tab(&[("muted", "")]);
    page.hidden(true);
    page.hidden(false);
    assert!(page.paused());
    assert!(page.tasks().is_empty() && log(&told).is_empty());
}

/// What waits for it to play is told why it doesn't.
#[test]
fn a_video_that_was_about_to_play_as_its_page_is_hidden() {
    let about_to_play = || {
        let mut page = page_with("video", &[("muted", ""), ("src", "a.mp4")]);
        in_a_tab(&mut page);
        let (player, told) = page.player();
        page.play(1).unwrap();
        (page, player, told)
    };
    let metadata = MediaPlayerEvent::Metadata {
        duration: 4.0,
        video: None,
        has_sound: true,
    };
    let (mut page, player, _) = about_to_play();
    page.tell(player, metadata.clone());
    assert!(!page.paused(), "its page is seen");

    let (mut page, player, told) = about_to_play();
    // Nobody knows yet whether it will.
    page.hidden(true);
    assert!(!page.paused());
    page.tasks();
    page.tell(player, metadata);
    assert!(page.paused());
    let tasks = page.tasks();
    assert_eq!(
        tasks[tasks.len() - 3..],
        ["timeupdate", "pause", "reject [1] Hidden"]
    );
    page.ready(player, MediaReadyState::EnoughData);
    assert!(page.paused());
    page.tasks();
    page.hidden(false);
    assert_eq!(page.tasks(), ["play", "playing"]);
    assert_eq!(log(&told).last().unwrap(), "play");
}

/// Whatever is done with it meanwhile counts.
#[test]
fn a_video_of_a_hidden_page_does_what_script_says() {
    let (mut page, _, _, _) = plays_silently();
    page.hidden(true);
    page.on(|cx, element| cx.pause_media(element));
    page.hidden(false);
    assert!(page.paused());

    let (mut page, _, _, _) = plays_silently();
    page.hidden(true);
    page.play(2).unwrap();
    assert!(!page.paused());
    page.tasks();
    page.hidden(false);
    assert!(!page.paused());
    assert_eq!(page.tasks(), [""; 0], "it plays already");

    let (mut page, _, _, _) = plays_silently();
    page.hidden(true);
    page.on(|cx, element| cx.load_media(element));
    page.hidden(false);
    assert!(page.paused());
}

/// One that plays by its `autoplay` goes on only as its page is shown, whatever else
/// comes; and is still paused where it isn't seen.
#[test]
fn an_autoplaying_video_of_a_hidden_page() {
    let (mut page, _, player, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    page.hidden(true);
    assert!(page.paused());
    page.seen(true);
    page.ready(player, MediaReadyState::FutureData);
    page.ready(player, MediaReadyState::EnoughData);
    assert!(page.paused());
    page.hidden(false);
    assert!(!page.paused() && page.is_watched());
    page.seen(false);
    assert!(page.paused());

    // As one is that everybody could hear, had it any sound.
    let mut page = page_with("video", &[("autoplay", ""), ("src", "a.mp4")]);
    let frame = in_a_tab(&mut page);
    page.acted(frame, true);
    let (player, _) = page.player();
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: false,
        },
    );
    page.ready(player, MediaReadyState::EnoughData);
    assert!(!page.paused());
    page.hidden(true);
    page.ready(player, MediaReadyState::FutureData);
    page.ready(player, MediaReadyState::EnoughData);
    assert!(page.paused());
}

/// Once it is heard it plays, if it may.
#[test]
fn a_video_of_a_hidden_page_that_is_heard() {
    fn unmute<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) {
        cx.set_media_muted(element, false);
    }

    let (mut page, frame, _, _) = plays_silently();
    page.acted(frame, true);
    page.hidden(true);
    page.on(|cx, element| cx.set_media_volume(element, 0.5));
    assert!(page.paused(), "it is still muted");
    page.on(unmute);
    assert!(!page.paused());
    // It isn't paused as nobody hears it again: its page was hidden before.
    page.on(|cx, element| cx.set_media_muted(element, true));
    assert!(!page.paused());

    let (mut page, _, _, _) = plays_silently();
    page.hidden(true);
    page.on(unmute);
    assert!(page.paused());
    assert_eq!(page.dom.take_console_notes().len(), 1);
    page.hidden(false);
    assert!(page.paused(), "nor is it heard then");

    // There is nothing to be heard of this one.
    let (mut page, frame, player, _) = plays_silently();
    page.acted(frame, true);
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: false,
        },
    );
    page.hidden(true);
    page.on(unmute);
    assert!(page.paused());
    page.hidden(false);
    assert!(!page.paused());

    // One that was paused isn't played by that.
    let (mut page, frame, _, _) = plays_silently();
    page.acted(frame, true);
    page.on(|cx, element| cx.pause_media(element));
    page.hidden(true);
    page.on(unmute);
    assert!(page.paused());
}

/// Script may play it too, wherever it is, and has the last word.
#[test]
fn a_muted_video_does_what_script_says() {
    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    assert_eq!(page.play(1), Ok(()));
    assert!(!page.paused() && !page.is_watched());
    // Said before that.
    page.seen(false);
    assert!(!page.paused());

    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.on(|cx, element| cx.pause_media(element));
    assert!(!page.is_watched());
    page.seen(true);
    assert!(page.paused());

    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.on(|cx, element| cx.load_media(element));
    assert!(!page.is_watched());

    let (mut page, frame, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    page.acted(frame, true);
    page.on(|cx, element| cx.set_media_muted(element, false));
    page.seen(false);
    assert!(!page.paused(), "it is heard");

    // Its document knows no more of it as it is another's.
    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.on(|cx, element| {
        let other = window_document(cx);
        cx.adopt_node(element, other);
    });
    assert!(!page.is_watched());

    // It plays by itself no more, nor stops.
    let (mut page, _, _, _) = video_in_a_tab(MUTED_AUTOPLAY);
    page.on(|cx, element| cx.remove_attribute(element, "autoplay"));
    page.seen(true);
    assert!(page.paused());
    page.on(|cx, element| cx.set_attribute(element, "autoplay", ""));
    page.seen(true);
    page.on(|cx, element| cx.remove_attribute(element, "autoplay"));
    page.seen(false);
    assert!(!page.paused());

    // Volume 0 is as good; and sound isn't let play by it.
    for (name, expected) in [("video", Ok(())), ("audio", Err(PlayError::NotAllowed))] {
        let mut page = page_with(name, &[("src", "a.mp4")]);
        in_a_tab(&mut page);
        assert_eq!(page.play(1), Err(PlayError::NotAllowed));
        page.on(|cx, element| cx.set_media_volume(element, 0.0));
        assert_eq!(page.play(1), expected);
    }
}

/// One that plays as nobody hears it is paused as it is to be heard, if the user has
/// done nothing by then.
#[test]
fn a_muted_video_isnt_heard_before_the_user_acts() {
    const NOTE: &str = "Unmuting failed and the element was paused instead because the user \
                        didn't interact with the document before. https://goo.gl/xX8pDD";
    let notes = |page: &Page| {
        let notes = page.dom.take_console_notes().into_iter();
        notes.map(|note| note.text).collect::<Vec<_>>()
    };
    fn unmute<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) {
        cx.set_media_muted(element, false);
    }

    let (mut page, _, _, told) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    page.tasks();
    log(&told);
    // It still isn't heard, but script has taken over.
    page.on(|cx, element| cx.set_media_volume(element, 0.5));
    assert!(!page.paused() && !page.is_watched());
    page.on(unmute);
    assert!(page.paused());
    assert_eq!(notes(&page), [NOTE]);
    assert_eq!(
        page.tasks(),
        ["volumechange", "volumechange", "timeupdate", "pause"]
    );
    assert_eq!(log(&told), ["volume 0", "pause", "volume 0.5"]);
    // As it doesn't play, there is nothing to stop.
    page.on(|cx, element| cx.set_media_muted(element, true));
    page.on(unmute);
    assert_eq!(notes(&page), [""; 0]);

    // Without its attribute, which tells no one.
    let (mut page, _, _, told) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    page.tasks();
    log(&told);
    page.on(|cx, element| cx.remove_attribute(element, "muted"));
    assert!(page.paused());
    assert_eq!(notes(&page), [NOTE]);
    assert_eq!(page.tasks(), ["timeupdate", "pause"]);
    assert_eq!(log(&told), ["pause", "volume 1"]);
    page.on(|cx, element| {
        cx.set_attribute(element, "muted", "");
        cx.set_media_muted(element, true);
    });
    assert_eq!(page.play(1), Ok(()));
    page.on(|cx, element| cx.remove_attribute(element, "muted"));
    assert!(!page.paused(), "script said that it is muted");

    // By its volume; and louder is no other than heard.
    let (mut page, frame, _, _) = video_in_a_tab(&[]);
    page.on(|cx, element| cx.set_media_volume(element, 0.0));
    assert_eq!(page.play(1), Ok(()));
    page.on(|cx, element| cx.set_media_volume(element, 0.5));
    assert!(page.paused());
    assert_eq!(notes(&page), [NOTE]);
    page.acted(frame, true);
    assert_eq!(page.play(2), Ok(()));
    page.acted(frame, false);
    page.on(|cx, element| cx.set_media_volume(element, 1.0));
    assert!(!page.paused());
    page.acted(frame, true);
    page.on(|cx, element| cx.set_media_volume(element, 0.0));
    page.on(|cx, element| cx.set_media_volume(element, 1.0));
    assert!(!page.paused());
    assert_eq!(notes(&page), [""; 0]);
}

/// Seen again after its end, it doesn't play again.
#[test]
fn a_muted_video_plays_once() {
    let (mut page, _, player, told) = video_in_a_tab(MUTED_AUTOPLAY);
    page.seen(true);
    told.position.set(4.0);
    page.tell(player, MediaPlayerEvent::Ended);
    assert!(page.paused());
    page.tasks();
    page.seen(false);
    page.seen(true);
    assert!(page.paused());
    assert_eq!(page.tasks(), [""; 0]);
}

/// That it isn't allowed is said first; not of one that plays.
#[test]
fn what_play_says_when_not_allowed() {
    let mut page = page(&[("src", "")]);
    let frame = in_a_tab(&mut page);
    page.update();
    page.tasks();
    assert!(page.error().is_some());
    assert_eq!(page.play(1), Err(PlayError::NotAllowed));
    let acted = |cx: &Cx<'_, '_>, acted| {
        cx.set_frame_user_activated(cx.frame(frame).unwrap(), acted);
    };
    page.on(|cx, _| acted(cx, true));
    assert_eq!(page.play(1), Err(PlayError::NotSupported));
    page.on(|cx, element| cx.set_attribute(element, "src", "a.wav"));
    assert_eq!(page.play(2), Ok(()));
    page.on(|cx, _| acted(cx, false));
    assert_eq!(page.play(3), Ok(()));
}

#[test]
fn it_runs_out_and_goes_on() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    assert_eq!(
        page.tasks()[5..],
        ["canplaythrough", "play", "playing", "resolve [1]"]
    );
    log(&told);
    told.position.set(1.5);
    page.ready(player, MediaReadyState::CurrentData);
    assert_eq!(page.tasks(), ["timeupdate", "waiting"]);
    assert_eq!(page.on(|cx, element| cx.media_current_time(element)), 1.5);
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(page.tasks(), ["canplay", "playing", "canplaythrough"]);
    // The player waits by itself.
    assert_eq!(log(&told), [""; 0]);
}

#[test]
fn play_and_pause_in_turn() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    log(&told);
    page.play(1).unwrap();
    page.play(2).unwrap();
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    page.on(|cx, element| cx.pause_media(element));
    page.on(|cx, element| cx.pause_media(element));
    assert!(page.on(|cx, element| cx.media_paused(element)));
    assert_eq!(
        page.tasks(),
        [
            "play",
            "playing",
            "resolve [1]",
            "resolve [2]",
            "timeupdate",
            "pause"
        ]
    );
    assert_eq!(log(&told), ["Metadata", "play", "Metadata", "pause"]);
}

#[test]
fn pause_rejects_what_waits() {
    let mut page = page(&[("src", "a.wav")]);
    let (_, _) = page.player();
    page.tasks();
    page.play(1).unwrap();
    page.play(2).unwrap();
    page.on(|cx, element| cx.pause_media(element));
    assert_eq!(
        page.tasks(),
        [
            "play",
            "waiting",
            "timeupdate",
            "pause",
            "reject [1, 2] Pause"
        ]
    );
}

/// What script reads stays the same till it is done.
#[test]
fn the_position_while_script_runs() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    page.update();
    told.position.set(1.0);
    page.on(|cx, element| {
        assert_eq!(cx.media_current_time(element), 1.0);
        told.position.set(2.0);
        assert_eq!(cx.media_current_time(element), 1.0);
    });
    page.update();
    assert_eq!(page.on(|cx, element| cx.media_current_time(element)), 2.0);
    // Never past the end.
    page.update();
    told.position.set(5.0);
    page.on(|cx, element| {
        assert_eq!(cx.media_current_time(element), 4.0);
        assert_eq!(cx.media_played(element), [(0.0, 4.0)]);
    });
}

/// `currentTime` set before anything is there is where it is to start.
#[test]
fn the_position_set_before_it_is_known_what_the_file_has() {
    for (set, starts) in [(3.0, 3.0), (9.0, 4.0), (-1.0, 0.0)] {
        let mut page = page(&[("src", "a.wav")]);
        let (player, told) = page.player();
        page.tasks();
        page.on(|cx, element| {
            // It isn't known yet where that would be.
            cx.fast_seek_media(element, 1.0);
            assert_eq!(cx.media_current_time(element), 0.0);
            cx.set_media_current_time(element, set);
            assert_eq!(cx.media_current_time(element), set);
            assert!(!cx.media_seeking(element));
            // Its player says that, as of what a page gives.
            assert_eq!(cx.media_seekable(element), [(0.0, 4.0)]);
        });
        let asked = log(&told);
        assert!(
            !asked.iter().any(|one| one.starts_with("seek")),
            "{asked:?}"
        );
        page.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: None,
                has_sound: true,
            },
        );
        assert_eq!(page.position(), starts);
        assert!(page.on(|cx, element| cx.media_played(element).is_empty()));
        let sent = starts > 0.0;
        assert_eq!(page.on(|cx, element| cx.media_seeking(element)), sent);
        let known = ["durationchange", "loadedmetadata", "seeking"];
        assert_eq!(page.tasks(), known[..2 + usize::from(sent)]);
        assert_eq!(log(&told).len(), usize::from(sent));
        page.ready(player, MediaReadyState::EnoughData);
        let ready = [
            "timeupdate",
            "seeked",
            "loadeddata",
            "canplay",
            "canplaythrough",
        ];
        assert_eq!(page.tasks(), ready[if sent { 0 } else { 2 }..]);
        assert_eq!(page.position(), starts);
    }
}

#[test]
fn paused_it_goes_elsewhere() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    log(&told);
    // Where it is, too.
    for to in [3.0, 3.0] {
        page.on(|cx, element| {
            cx.set_media_current_time(element, to);
            assert_eq!(cx.media_current_time(element), to);
            assert!(cx.media_seeking(element));
            assert_eq!(cx.media_ready_state(element), MediaReadyState::Metadata);
        });
        assert_eq!(log(&told), [format!("seek {to}")]);
        // As near as the player gets, which isn't seen.
        told.position.set(to + 1e-9);
        page.update();
        assert_eq!(page.position(), to);
        page.ready(player, MediaReadyState::CurrentData);
        assert!(!page.on(|cx, element| cx.media_seeking(element)));
        page.ready(player, MediaReadyState::EnoughData);
        assert_eq!(
            page.tasks(),
            [
                "seeking",
                "timeupdate",
                "seeked",
                "canplay",
                "canplaythrough"
            ]
        );
        page.update();
        assert_eq!(page.position(), to);
    }
    page.on(|cx, element| {
        assert!(cx.media_paused(element));
        assert!(cx.media_played(element).is_empty());
        cx.fast_seek_media(element, 1.0);
        assert_eq!(cx.media_current_time(element), 1.0);
    });
    assert_eq!(log(&told), ["seek 1"]);
}

/// Sent on before anything of it is there, it is where it was sent last.
#[test]
fn as_it_plays_it_goes_elsewhere() {
    let (mut page, player, told) = playing();
    told.position.set(1.0);
    page.update();
    page.on(|cx, element| {
        cx.set_media_current_time(element, 3.0);
        cx.set_media_current_time(element, 2.0);
        assert_eq!(cx.media_current_time(element), 2.0);
        assert_eq!(cx.media_played(element), [(0.0, 1.0)]);
    });
    // It wasn't stopped.
    assert_eq!(log(&told), ["seek 3", "seek 2"]);
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(
        page.tasks(),
        [
            "seeking",
            "waiting",
            "seeking",
            "timeupdate",
            "seeked",
            "canplay",
            "playing",
            "canplaythrough"
        ]
    );
    page.update();
    told.position.set(2.5);
    assert_eq!(page.position(), 2.5);
    assert_eq!(log(&told), [""; 0]);
}

#[test]
fn paused_and_played_while_it_goes_elsewhere() {
    let (mut page, player, told) = playing();
    page.on(|cx, element| {
        cx.set_media_current_time(element, 3.0);
        cx.pause_media(element);
        assert_eq!(cx.media_current_time(element), 3.0);
    });
    assert_eq!(page.tasks(), ["seeking", "waiting", "timeupdate", "pause"]);
    page.play(2).unwrap();
    assert_eq!(page.tasks(), ["play", "waiting"]);
    assert_eq!(log(&told), ["seek 3", "pause", "Metadata", "play"]);
    page.ready(player, MediaReadyState::FutureData);
    assert_eq!(
        page.tasks(),
        ["timeupdate", "seeked", "canplay", "playing", "resolve [2]"]
    );
}

#[test]
fn it_goes_only_where_it_can() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    let goes = |page: &mut Page, to| {
        page.on(|cx, element| cx.set_media_current_time(element, to));
        page.position()
    };
    assert_eq!(goes(&mut page, -3.0), 0.0);
    assert_eq!(goes(&mut page, f64::MAX), 4.0);
    // Of a station: what is there of it.
    told.seekable.set(Some((1.0, 3.0)));
    assert_eq!(
        page.on(|cx, element| cx.media_seekable(element)),
        [(1.0, 3.0)]
    );
    assert_eq!(goes(&mut page, 0.0), 1.0);
    assert_eq!(goes(&mut page, 3.5), 3.0);
    // Its host may know of another end before it says so.
    told.seekable.set(Some((0.0, 9.0)));
    assert_eq!(goes(&mut page, 9.0), 4.0);
    page.ready(player, MediaReadyState::EnoughData);
    page.tasks();
    log(&told);
    // Nowhere, nor where it was on its way to.
    told.seekable.set(None);
    assert_eq!(goes(&mut page, 2.0), 4.0);
    assert!(!page.on(|cx, element| cx.media_seeking(element)));
    assert_eq!(page.tasks(), [""; 0]);
    told.seekable.set(Some((0.0, 4.0)));
    goes(&mut page, 1.0);
    told.seekable.set(None);
    goes(&mut page, 2.0);
    assert!(!page.on(|cx, element| cx.media_seeking(element)));
    assert_eq!(page.tasks(), ["seeking"]);
    assert_eq!(log(&told), ["seek 1"]);
}

#[test]
fn sent_to_its_end() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    log(&told);
    page.on(|cx, element| cx.set_media_current_time(element, 4.0));
    assert!(!page.on(|cx, element| cx.media_ended(element)));
    page.ready(player, MediaReadyState::EnoughData);
    assert!(page.on(|cx, element| cx.media_ended(element)));
    assert_eq!(
        page.tasks(),
        [
            "seeking",
            "timeupdate",
            "seeked",
            "canplay",
            "canplaythrough"
        ]
    );
    assert_eq!(log(&told), ["seek 4"]);
    // From its start again.
    page.play(1).unwrap();
    assert!(!page.on(|cx, element| cx.media_ended(element)));
    assert_eq!(page.position(), 0.0);
    assert_eq!(page.tasks(), ["seeking", "play", "waiting"]);
    assert_eq!(log(&told), ["seek 0", "Metadata", "play"]);

    page.on(|cx, element| cx.set_media_current_time(element, 4.0));
    page.ready(player, MediaReadyState::EnoughData);
    page.on(|cx, element| {
        assert!(cx.media_ended(element) && cx.media_paused(element));
        assert!(cx.media_played(element).is_empty());
    });
    // The player may have been about to say so.
    page.tell(player, MediaPlayerEvent::Ended);
    assert_eq!(
        page.tasks(),
        [
            "seeking",
            "timeupdate",
            "seeked",
            "canplay",
            "playing",
            "resolve [1]",
            "canplaythrough",
            "timeupdate",
            "pause",
            "ended"
        ]
    );
    assert_eq!(log(&told), ["seek 4", "pause"]);
}

#[test]
fn from_its_end_it_plays_again() {
    let (mut page, player, told) = playing();
    page.tell(player, MediaPlayerEvent::Ended);
    page.tasks();
    log(&told);
    // Or from elsewhere.
    page.on(|cx, element| cx.set_media_current_time(element, 1.0));
    assert!(!page.on(|cx, element| cx.media_ended(element)));
    page.ready(player, MediaReadyState::EnoughData);
    page.play(2).unwrap();
    assert_eq!(log(&told), ["seek 1", "Metadata", "play"]);
    page.tell(player, MediaPlayerEvent::Ended);
    assert!(page.on(|cx, element| cx.media_ended(element)));
    page.play(3).unwrap();
    assert_eq!(log(&told), ["pause", "seek 0", "Metadata", "play"]);
}

/// Its player goes on by itself: there is always something to play.
#[test]
fn it_starts_again_without_a_gap() {
    let (mut page, player, told) = playing();
    page.on(|cx, element| {
        cx.set_media_current_time(element, 3.0);
        cx.set_attribute(element, "loop", "");
    });
    assert_eq!(log(&told), ["seek 3", "loop true"]);
    page.ready(player, MediaReadyState::EnoughData);
    page.tasks();
    page.update();
    told.position.set(0.25);
    page.tell(player, MediaPlayerEvent::StartedAgain);
    page.on(|cx, element| {
        assert_eq!(cx.media_ready_state(element), MediaReadyState::EnoughData);
        assert!(!cx.media_paused(element) && !cx.media_ended(element));
        assert!(!cx.media_seeking(element));
        assert_eq!(cx.media_current_time(element), 0.25);
        assert_eq!(cx.media_played(element), [(0.0, 0.25), (3.0, 4.0)]);
        cx.remove_attribute(element, "loop");
    });
    assert_eq!(page.tasks(), ["seeking", "timeupdate", "seeked"]);
    assert_eq!(log(&told), ["loop false"]);
    page.tell(player, MediaPlayerEvent::Ended);
    assert_eq!(page.tasks(), ["timeupdate", "pause", "ended"]);
    assert_eq!(
        page.on(|cx, element| cx.media_played(element)),
        [(0.0, 4.0)]
    );
}

/// Or it can't, and is sent there.
#[test]
fn it_starts_again_with_a_gap() {
    let mut page = page(&[("src", "a.wav"), ("loop", "")]);
    let (player, told) = page.player();
    assert_eq!(log(&told), ["volume 1", "loop true"]);
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    page.tasks();
    log(&told);
    page.tell(player, MediaPlayerEvent::Ended);
    page.on(|cx, element| {
        assert!(!cx.media_paused(element) && !cx.media_ended(element));
        assert_eq!(cx.media_current_time(element), 0.0);
        assert_eq!(cx.media_played(element), [(0.0, 4.0)]);
    });
    assert_eq!(page.tasks(), ["seeking", "waiting"]);
    assert_eq!(log(&told), ["seek 0"]);
    page.ready(player, MediaReadyState::EnoughData);

    // As where it is sent is its end.
    page.tasks();
    page.on(|cx, element| cx.set_media_current_time(element, 4.0));
    page.ready(player, MediaReadyState::EnoughData);
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    page.ready(player, MediaReadyState::EnoughData);
    let there = [
        "timeupdate",
        "seeked",
        "canplay",
        "playing",
        "canplaythrough",
    ];
    let going = ["seeking", "waiting"];
    assert_eq!(page.tasks(), [&going[..], &there, &going, &there].concat());
    assert_eq!(log(&told), ["seek 4", "seek 0"]);

    // Nor is it to be sent anywhere.
    told.seekable.set(None);
    page.tell(player, MediaPlayerEvent::Ended);
    assert_eq!(page.tasks(), ["timeupdate", "pause", "ended"]);
}

#[test]
fn paused_at_its_end_it_starts_again_once_it_plays() {
    let mut page = page(&[("src", "a.wav"), ("loop", "")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.on(|cx, element| cx.set_media_current_time(element, 4.0));
    page.ready(player, MediaReadyState::EnoughData);
    let ended = |page: &mut Page| page.on(|cx, element| cx.media_ended(element));
    assert!(!ended(&mut page));
    assert_eq!(page.position(), 4.0);
    page.on(|cx, element| cx.remove_attribute(element, "loop"));
    assert!(ended(&mut page));
    page.on(|cx, element| cx.set_attribute(element, "loop", "loop"));
    assert!(!ended(&mut page));
    log(&told);
    page.play(1).unwrap();
    assert_eq!(page.position(), 0.0);
    assert_eq!(log(&told), ["seek 0", "Metadata", "play"]);
}

/// It would do nothing else.
#[test]
fn nothing_does_not_start_again() {
    let mut page = page(&[("src", "a.wav"), ("loop", "")]);
    let (player, _) = page.player();
    page.all_there(player, 0.0);
    page.play(1).unwrap();
    page.tasks();
    page.tell(player, MediaPlayerEvent::Ended);
    assert_eq!(page.tasks(), ["timeupdate", "pause", "ended"]);
    assert!(page.on(|cx, element| cx.media_ended(element)));
}

/// Each part once, in order.
#[test]
fn what_was_played() {
    let (mut page, player, told) = playing();
    let plays = |page: &mut Page, from: f64, to: f64| {
        page.on(|cx, element| cx.set_media_current_time(element, from));
        page.ready(player, MediaReadyState::EnoughData);
        told.position.set(to);
        page.update();
        page.on(|cx, element| cx.media_played(element))
    };
    assert_eq!(plays(&mut page, 2.0, 2.5), [(2.0, 2.5)]);
    assert_eq!(plays(&mut page, 0.5, 1.0), [(0.5, 1.0), (2.0, 2.5)]);
    assert_eq!(
        plays(&mut page, 3.0, 3.5),
        [(0.5, 1.0), (2.0, 2.5), (3.0, 3.5)]
    );
    assert_eq!(
        plays(&mut page, 1.5, 2.0),
        [(0.5, 1.0), (1.5, 2.5), (3.0, 3.5)]
    );
    assert_eq!(plays(&mut page, 1.0, 3.25), [(0.5, 3.5)]);
    assert_eq!(plays(&mut page, 1.0, 1.25), [(0.5, 3.5)]);
    // What another file had is forgotten.
    page.on(|cx, element| {
        cx.set_attribute(element, "src", "b.wav");
        assert!(cx.media_played(element).is_empty());
    });
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(9).unwrap();
    page.update();
    told.position.set(0.25);
    assert_eq!(
        page.on(|cx, element| cx.media_played(element)),
        [(0.0, 0.25)]
    );
}

#[test]
fn what_goes_wrong_as_it_goes_elsewhere() {
    // The file.
    let (mut page, player, _) = playing();
    page.on(|cx, element| cx.set_media_current_time(element, 3.0));
    page.tell(player, failure(true, ""));
    assert_eq!(page.position(), 3.0);
    assert!(!page.on(|cx, element| cx.media_seeking(element)));
    assert_eq!(page.tasks(), ["seeking", "waiting", "error"]);

    // It is to play another.
    let (mut page, ..) = playing();
    page.on(|cx, element| {
        cx.set_media_current_time(element, 3.0);
        cx.load_media(element);
        assert!(!cx.media_seeking(element));
        assert_eq!(cx.media_current_time(element), 0.0);
    });
}

/// It ends before where it was sent.
#[test]
fn the_duration_turns_out_to_be_another_as_it_goes_elsewhere() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    page.on(|cx, element| cx.set_media_current_time(element, 3.5));
    page.tell(player, MediaPlayerEvent::Duration(3.0));
    page.ready(player, MediaReadyState::EnoughData);
    page.on(|cx, element| {
        assert_eq!(cx.media_current_time(element), 3.0);
        assert!(cx.media_ended(element));
    });
}

#[test]
fn the_duration_turns_out_to_be_another() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, f64::INFINITY);
    page.play(1).unwrap();
    page.tasks();
    page.update();
    told.position.set(3.0);
    page.on(|cx, element| cx.media_current_time(element));
    page.tell(player, MediaPlayerEvent::Duration(2.5));
    page.tell(player, MediaPlayerEvent::Duration(2.5));
    assert_eq!(page.tasks(), ["durationchange"]);
    page.on(|cx, element| {
        assert_eq!(cx.media_duration(element), 2.5);
        assert_eq!(cx.media_current_time(element), 2.5);
    });
}

/// How long it is isn't known, so it doesn't end.
#[test]
fn no_end_without_a_duration() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.all_there(player, f64::INFINITY);
    page.play(1).unwrap();
    page.tasks();
    page.tell(player, MediaPlayerEvent::Ended);
    assert_eq!(page.tasks(), [""; 0]);
    assert!(!page.on(|cx, element| cx.media_ended(element)));
}

#[test]
fn how_fast_it_plays() {
    let (mut page, _, told) = playing();
    page.on(|cx, element| {
        cx.set_media_playback_rate(element, 2.0);
        cx.set_media_playback_rate(element, 2.0);
        cx.set_media_preserves_pitch(element, false);
        cx.set_media_preserves_pitch(element, false);
        assert_eq!(cx.media_playback_rate(element), 2.0);
        assert!(!cx.media_preserves_pitch(element));
    });
    assert_eq!(log(&told), ["rate 2 true", "rate 2 false"]);
    assert_eq!(page.tasks(), ["ratechange"]);

    // It stands still, but isn't paused.
    told.position.set(1.0);
    page.on(|cx, element| {
        cx.set_media_playback_rate(element, 0.0);
        assert!(!cx.media_paused(element));
        cx.set_media_preserves_pitch(element, true);
        assert_eq!(cx.media_current_time(element), 1.0);
    });
    assert_eq!(log(&told), ["pause"]);
    assert_eq!(page.tasks(), ["ratechange"]);
    page.on(|cx, element| {
        cx.set_media_playback_rate(element, 0.5);
        assert_eq!(cx.media_played(element), [(0.0, 1.0)]);
    });
    assert_eq!(log(&told), ["rate 0.5 true", "play"]);
    assert_eq!(page.tasks(), ["ratechange"]);

    // Paused, it is told all the same: it may have more to get ready.
    page.on(|cx, element| {
        cx.pause_media(element);
        cx.set_media_playback_rate(element, 4.0);
    });
    assert_eq!(log(&told), ["pause", "rate 4 true"]);
}

#[test]
fn it_plays_once_it_is_to_move() {
    let mut page = page(&[("src", "a.wav")]);
    page.on(|cx, element| cx.set_media_playback_rate(element, 0.0));
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    assert_eq!(
        page.tasks()[..2],
        ["ratechange", "loadstart"],
        "before anything else"
    );
    // None of that is what a player can do.
    assert_eq!(log(&told), ["volume 1", "Metadata"]);
    page.on(|cx, element| cx.set_media_playback_rate(element, 1.0));
    assert_eq!(log(&told), ["rate 1 true", "play"]);
}

/// How fast each file begins: a new one's player is told, unless that is as it
/// is.
#[test]
fn the_default_is_the_next_files() {
    let (mut page, _, told) = playing();
    page.on(|cx, element| {
        cx.set_media_default_playback_rate(element, 1.5);
        cx.set_media_default_playback_rate(element, 1.5);
        assert_eq!(cx.media_default_playback_rate(element), 1.5);
        assert_eq!(cx.media_playback_rate(element), 1.0);
    });
    assert_eq!(page.tasks(), ["ratechange"]);
    assert_eq!(log(&told), Vec::<String>::new());
    page.on(|cx, element| {
        cx.load_media(element);
        assert_eq!(cx.media_playback_rate(element), 1.5);
    });
    assert!(page.tasks().ends_with(&["ratechange".into()]));
    let (_, told) = page.player();
    assert_eq!(log(&told), ["volume 1", "rate 1.5 true"]);

    page.on(|cx, element| {
        cx.set_media_playback_rate(element, 1.0);
        cx.set_media_default_playback_rate(element, 1.0);
        cx.set_media_preserves_pitch(element, false);
        cx.load_media(element);
    });
    let (_, told) = page.player();
    assert_eq!(log(&told), ["volume 1", "rate 1 false"]);
}

#[test]
fn volume_and_muted() {
    let mut page = page(&[("src", "a.wav"), ("muted", "")]);
    let (_, told) = page.player();
    page.tasks();
    assert_eq!(log(&told), ["volume 0"]);
    page.on(|cx, element| {
        assert!(cx.media_muted(element));
        cx.set_media_volume(element, 0.5);
        cx.set_media_volume(element, 0.5);
        assert_eq!(cx.media_volume(element), 0.5);
        cx.set_media_muted(element, true);
    });
    assert_eq!(page.tasks(), ["volumechange"]);
    assert_eq!(log(&told), ["volume 0"]);
    page.on(|cx, element| {
        cx.set_media_muted(element, false);
        assert!(!cx.media_muted(element));
        // Script said: the attribute counts no more.
        cx.remove_attribute(element, "muted");
        cx.set_attribute(element, "muted", "");
        assert!(!cx.media_muted(element));
    });
    assert_eq!(page.tasks(), ["volumechange"]);
    assert_eq!(log(&told), ["volume 0.5"; 3]);
}

#[test]
fn the_muted_attribute_till_script_says() {
    let mut page = page(&[("src", "a.wav")]);
    let (_, told) = page.player();
    page.on(|cx, element| {
        cx.set_attribute(element, "muted", "");
        assert!(cx.media_muted(element));
        cx.remove_attribute(element, "muted");
        assert!(!cx.media_muted(element));
    });
    assert_eq!(log(&told), ["volume 1", "volume 0", "volume 1"]);
    assert_eq!(page.tasks(), ["loadstart"]);
}

/// `src` set again: what was under way is over.
#[test]
fn another_load() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    page.tasks();
    page.update();
    told.position.set(2.0);
    page.play(2).unwrap();
    assert_eq!(
        page.on(|cx, element| cx.media_played(element)),
        [(0.0, 2.0)]
    );
    page.on(|cx, element| cx.set_attribute(element, "src", "b.wav"));
    assert_eq!(log(&told).last().unwrap(), "gone");
    // The promise that was to resolve does, before the call returns.
    assert!(page.dom.take_microtasks().plays());
    assert_eq!(
        page.on(|cx, _| cx.take_settled_plays())
            .iter()
            .map(settled)
            .collect::<Vec<_>>(),
        ["resolve [2]"]
    );
    page.on(|cx, element| {
        assert!(cx.media_paused(element));
        assert!(cx.media_duration(element).is_nan());
        assert_eq!(cx.media_current_time(element), 0.0);
        assert!(cx.media_played(element).is_empty());
    });
    assert_eq!(
        page.state(),
        (MediaNetworkState::NoSource, MediaReadyState::Nothing)
    );
    assert_eq!(page.tasks(), ["abort", "emptied", "timeupdate"]);
    // The player that went has nothing to say.
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 9.0,
            video: None,
            has_sound: true,
        },
    );
    assert_eq!(page.state().1, MediaReadyState::Nothing);
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}b.wav"));
    assert_eq!(page.tasks(), ["loadstart"]);
    // Nor once there is another.
    let (_, told) = page.make(&loads[0]);
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 9.0,
            video: None,
            has_sound: true,
        },
    );
    assert_eq!(page.state().1, MediaReadyState::Nothing);
    // Taking `src` away does nothing.
    log(&told);
    page.on(|cx, element| cx.remove_attribute(element, "src"));
    assert_eq!(log(&told), [""; 0]);
    assert!(page.update().is_empty());
}

/// One that is all there, its document's `load` about to be let go.
#[test]
fn another_load_after_all_is_there() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    page.tell(player, MediaPlayerEvent::Loading(false));
    page.on(|cx, element| cx.load_media(element));
    assert_eq!(page.tasks(), ["abort", "emptied"]);
    assert!(page.delays_load());
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    page.tasks();
    assert!(!page.delays_load());
}

/// `pause()` has an element that has loaded nothing choose what to load.
#[test]
fn pause_before_anything_is_loaded() {
    let mut page = page(&[]);
    page.on(|cx, element| cx.pause_media(element));
    assert_eq!(page.state().0, MediaNetworkState::NoSource);
}

/// Where the player is by the time it has stopped, or runs out, isn't told:
/// a page that looks twice finds it where it was.
#[test]
fn the_position_while_it_doesnt_play() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.play(1).unwrap();
    page.all_there(player, 4.0);
    let position = |page: &mut Page, player_at: f64| {
        page.update();
        told.position.set(player_at);
        page.on(|cx, element| cx.media_current_time(element))
    };
    assert_eq!(position(&mut page, 1.0), 1.0);
    page.ready(player, MediaReadyState::CurrentData);
    assert_eq!(position(&mut page, 1.5), 1.0);
    page.ready(player, MediaReadyState::EnoughData);
    assert_eq!(position(&mut page, 2.0), 2.0);
    page.on(|cx, element| cx.pause_media(element));
    assert_eq!(position(&mut page, 2.5), 2.0);
}

/// Less is there, and then more again.
#[test]
fn what_is_told_and_done_once_in_a_load() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, _) = page.player();
    page.play(1).unwrap();
    page.all_there(player, 4.0);
    page.tell(player, MediaPlayerEvent::Ended);
    page.on(|cx, element| cx.set_attribute(element, "autoplay", ""));
    page.tasks();
    page.ready(player, MediaReadyState::Metadata);
    page.ready(player, MediaReadyState::EnoughData);
    // No `loadeddata`; and no `play`, as it has played.
    assert_eq!(page.tasks(), ["canplay", "canplaythrough"]);
}

/// What `play()` waits for is rejected as another load begins, the events
/// queued never fire.
#[test]
fn a_load_while_play_waits() {
    let mut page = page(&[("src", "a.wav")]);
    let loads = page.update();
    page.play(1).unwrap();
    page.on(|cx, element| cx.load_media(element));
    assert_eq!(
        page.on(|cx, _| cx.take_settled_plays())
            .iter()
            .map(settled)
            .collect::<Vec<_>>(),
        ["reject [1] Load"]
    );
    assert_eq!(page.tasks(), ["abort", "emptied"]);
    // Its player comes too late.
    let (_, told) = page.make(&loads[0]);
    assert_eq!(log(&told), ["gone"]);
}

/// `play()` first, `src` after: nothing was loaded, so it stays playing.
#[test]
fn play_before_src() {
    let mut page = page(&[]);
    page.play(1).unwrap();
    assert_eq!(page.state().0, MediaNetworkState::NoSource);
    assert!(page.update().is_empty());
    assert_eq!(page.state().0, MediaNetworkState::Empty);
    assert_eq!(page.tasks(), ["play", "waiting"]);
    assert!(!page.delays_load());
    page.on(|cx, element| cx.set_attribute(element, "src", "a.wav"));
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    assert!(page.tasks().contains(&"resolve [1]".to_owned()));
}

#[test]
fn a_file_that_cant_be_played() {
    for (event, message) in [
        (failure(false, ""), "MEDIA_ELEMENT_ERROR: Format error"),
        (failure(true, ""), "MEDIA_ELEMENT_ERROR: Network error"),
        (failure(false, "404: Not Found"), "404: Not Found"),
        (
            MediaPlayerEvent::Failed(MediaFailure {
                network: true,
                message: "why".into(),
                opaque: true,
            }),
            "",
        ),
    ] {
        let mut page = page(&[("src", "a.wav")]);
        let (player, told) = page.player();
        page.play(1).unwrap();
        page.tasks();
        page.tell(player, event);
        assert_eq!(
            page.state(),
            (MediaNetworkState::NoSource, MediaReadyState::Nothing)
        );
        assert_eq!(page.error(), Some((4, message.to_owned())));
        assert_eq!(log(&told).last().unwrap(), "gone");
        assert!(page.delays_load(), "till its `error` fired");
        assert_eq!(page.tasks(), ["error", "reject [1] NoSource"]);
        assert!(!page.delays_load());
        assert_eq!(page.play(2), Err(PlayError::NotSupported));
        // Another load forgets it.
        page.on(|cx, element| cx.load_media(element));
        assert_eq!(page.error(), None);
    }
}

#[test]
fn what_fails_while_it_plays() {
    for (network, code) in [(true, 2), (false, 3)] {
        let mut page = page(&[("src", "a.wav")]);
        let (player, told) = page.player();
        page.all_there(player, 4.0);
        page.play(1).unwrap();
        page.tasks();
        log(&told);
        told.position.set(1.0);
        page.tell(player, failure(network, "why"));
        assert_eq!(page.error(), Some((code, "why".to_owned())));
        assert_eq!(
            page.state(),
            (MediaNetworkState::Idle, MediaReadyState::EnoughData)
        );
        assert_eq!(page.tasks(), ["error"]);
        assert_eq!(log(&told), ["pause"]);
        page.on(|cx, element| {
            assert!(!cx.media_paused(element));
            assert_eq!(cx.media_current_time(element), 1.0);
        });
        // What was there is, though it doesn't go on.
        page.play(2).unwrap();
        assert_eq!(page.tasks(), ["resolve [2]"]);
        assert_eq!(log(&told), ["Metadata"]);
    }
}

/// What is wrong before anything is asked for.
#[test]
fn src_that_is_not_loaded() {
    for (src, message) in [
        ("", "MEDIA_ELEMENT_ERROR: Empty src attribute"),
        (
            "https://exa mple/",
            "MEDIA_ELEMENT_ERROR: Media load rejected by URL safety check",
        ),
        (
            "data:no,x",
            "MEDIA_ELEMENT_ERROR: Unable to load URL due to content type",
        ),
    ] {
        let mut page = page(&[("src", src)]);
        assert!(page.update().is_empty(), "{src}");
        assert_eq!(page.error(), Some((4, message.to_owned())), "{src}");
        assert_eq!(page.tasks(), ["loadstart", "error"], "{src}");
        assert!(!page.delays_load());
    }
}

/// No player could be made (a revoked blob URL's).
#[test]
fn no_player() {
    let mut page = page(&[("src", "a.wav")]);
    let loads = page.update();
    page.on(|cx, _| cx.media_player_made(&loads[0], None));
    assert_eq!(page.state().0, MediaNetworkState::NoSource);
    assert_eq!(page.tasks(), ["loadstart", "error"]);
}

#[test]
fn what_the_content_security_policy_refuses() {
    let mut page = page(&[]);
    page.on(|cx, element| {
        let own = SelfSource::new("https", "example.test", Some(443));
        let policy = Policy::parse(
            "media-src https://good.test/",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        );
        cx.set_document_content_security_policies(cx.document_of(element), [policy].into());
        for src in ["https://bad.test/a.wav", "https://good.test/a.wav"] {
            let source = cx.create_element(cx.document_of(element), QualName::html("source"));
            cx.set_attribute(source, "src", src);
            cx.append_child(element, source).unwrap();
        }
    });
    let loads = page.update();
    assert_eq!(loads[0].url, "https://good.test/a.wav");
    assert_eq!(
        page.tasks(),
        [
            "loadstart",
            "violation https://bad.test/a.wav",
            "error at https://bad.test/a.wav"
        ]
    );
}

#[test]
fn a_request_has_no_password() {
    let mut page = page(&[
        ("crossorigin", "use-credentials"),
        ("src", "https://me:secret@example.test/a.wav"),
    ]);
    let loads = page.update();
    assert_eq!(loads[0].url, "https://example.test/a.wav");
    assert_eq!(loads[0].cors, Some(dom::ScriptCors::UseCredentials));
    assert_eq!(
        page.on(|cx, element| cx.media_current_src(element)),
        "https://me:secret@example.test/a.wav"
    );
}

// --- `preload` ------------------------------------------------------------------

#[test]
fn preload_none_waits_for_play() {
    let mut page = page(&[("preload", "none"), ("src", "a.wav")]);
    assert!(page.update().is_empty());
    assert_eq!(page.state().0, MediaNetworkState::Idle);
    assert!(page.delays_load());
    assert_eq!(page.tasks(), ["loadstart", "suspend"]);
    assert!(!page.delays_load());
    assert!(page.update().is_empty());
    page.play(1).unwrap();
    assert_eq!(page.state().0, MediaNetworkState::Loading);
    assert!(page.delays_load());
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}a.wav"));
    assert_eq!(page.tasks(), ["play", "waiting"]);
    // Nor again for its next load.
    page.on(|cx, element| cx.load_media(element));
    assert_eq!(page.update().len(), 1);
    // A new `src` is another matter.
    page.on(|cx, element| cx.set_attribute(element, "src", "b.wav"));
    assert!(page.update().is_empty());
}

/// Asked for before the task that puts it off: it begins after that.
#[test]
fn preload_none_and_play_at_once() {
    let mut page = page(&[("preload", "none"), ("src", "a.wav")]);
    assert!(page.update().is_empty());
    page.play(1).unwrap();
    assert!(page.update().is_empty());
    assert_eq!(page.tasks(), ["loadstart", "suspend", "play", "waiting"]);
    assert_eq!(page.update().len(), 1);
}

#[test]
fn preload_none_waits_for_another_preload() {
    let mut page = page(&[("preload", "none"), ("src", "a.wav")]);
    page.update();
    page.tasks();
    page.on(|cx, element| cx.set_attribute(element, "preload", "NONE"));
    assert!(page.update().is_empty());
    page.on(|cx, element| cx.set_attribute(element, "preload", "Auto"));
    let loads = page.update();
    assert_eq!(loads[0].preload, MediaPreload::Auto);
}

#[test]
fn preload_none_doesnt_wait_after_load() {
    let mut page = page(&[("preload", "none"), ("src", "a.wav")]);
    page.on(|cx, element| cx.load_media(element));
    assert_eq!(page.update().len(), 1);
}

/// A blob URL's file is here already: it may be revoked soon.
#[test]
fn preload_none_of_a_blob() {
    let mut page = page(&[("preload", "none"), ("src", "blob:https://example.test/1")]);
    assert_eq!(page.update().len(), 1);
}

#[test]
fn what_preload_says() {
    for (attributes, expected) in [
        (vec![("preload", "metadata")], MediaPreload::Metadata),
        (vec![("preload", "what")], MediaPreload::Metadata),
        (vec![("preload", "AUTO")], MediaPreload::Auto),
        (vec![("preload", "")], MediaPreload::Auto),
        (
            vec![("preload", "none"), ("autoplay", "")],
            MediaPreload::Auto,
        ),
    ] {
        let mut page = page(&attributes);
        page.on(|cx, element| cx.set_attribute(element, "src", "a.wav"));
        assert_eq!(page.update()[0].preload, expected, "{attributes:?}");
    }
    let mut page = page(&[("src", "a.wav")]);
    let (_, told) = page.player();
    page.on(|cx, element| cx.set_attribute(element, "preload", "auto"));
    page.on(|cx, element| cx.set_attribute(element, "preload", "none"));
    page.on(|cx, element| cx.set_attribute(element, "autoplay", ""));
    assert_eq!(log(&told), ["volume 1", "Auto", "Auto"]);
}

// --- `<source>` --------------------------------------------------------------------

/// `<source>`s with `attributes` put into the element.
fn add_sources(page: &mut Page, sources: &[&[(&str, &str)]]) -> Vec<NodeRoot> {
    page.on(|cx, element| {
        sources
            .iter()
            .map(|attributes| {
                let source = cx.create_element(cx.document_of(element), QualName::html("source"));
                for (name, value) in *attributes {
                    cx.set_attribute(source, name, value);
                }
                cx.append_child(element, source).unwrap();
                cx.root(source)
            })
            .collect()
    })
}

#[test]
fn sources_till_one_plays() {
    let mut page = page(&[]);
    add_sources(
        &mut page,
        &[
            &[("media", "all")],
            &[("src", "")],
            &[("src", "query.wav"), ("media", "no")],
            &[("src", "type.wav"), ("type", "no")],
            &[("src", "https://exa mple/")],
            &[("src", "one.wav"), ("media", "all"), ("type", "")],
            &[("src", "two.wav"), ("type", "yes")],
        ],
    );
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}one.wav"));
    assert_eq!(
        page.tasks(),
        [
            "loadstart",
            "error at -",
            "error at ",
            "error at query.wav",
            "error at type.wav",
            "error at https://exa mple/",
        ]
    );
    let (player, _) = page.make(&loads[0]);
    page.play(1).unwrap();
    page.tell(player, failure(false, ""));
    assert_eq!(page.error(), None);
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}two.wav"));
    assert_eq!(page.tasks(), ["play", "waiting", "error at one.wav"]);
    let (player, told) = page.make(&loads[0]);
    page.tell(player, failure(false, ""));
    assert!(page.update().is_empty());
    assert_eq!(log(&told).last().unwrap(), "gone");
    assert_eq!(page.state().0, MediaNetworkState::NoSource);
    assert_eq!(page.tasks(), ["error at two.wav"], "no error of its own");
    assert!(!page.delays_load());

    // One more comes: tried, and the promise is still good.
    add_sources(&mut page, &[&[("src", "three.wav")]]);
    assert_eq!(page.state().0, MediaNetworkState::Loading);
    assert!(page.delays_load());
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}three.wav"));
    let (player, _) = page.make(&loads[0]);
    page.all_there(player, 4.0);
    assert!(page.tasks().contains(&"resolve [1]".to_owned()));
}

/// One put before those tried isn't tried.
#[test]
fn a_source_before_the_pointer() {
    let mut page = page(&[]);
    let sources = add_sources(&mut page, &[&[]]);
    assert!(page.update().is_empty());
    page.on(|cx, element| {
        let source = cx.create_element(cx.document_of(element), QualName::html("source"));
        cx.set_attribute(source, "src", "a.wav");
        cx.insert(element, source, Some(sources[0].get(cx.gc)));
    });
    assert_eq!(page.state().0, MediaNetworkState::NoSource);
    assert!(page.update().is_empty());
}

/// The pointer stays where it is as what is before it goes, and that is told all the
/// same.
#[test]
fn a_source_taken_away() {
    let mut page = page(&[]);
    let sources = add_sources(
        &mut page,
        &[&[], &[("src", "one.wav")], &[("src", "two.wav")]],
    );
    let (player, _) = page.player();
    page.tasks();
    page.on(|cx, _| {
        cx.remove(sources[1].get(cx.gc));
    });
    page.tell(player, failure(false, ""));
    let loads = page.update();
    assert_eq!(loads[0].url, format!("{AT}two.wav"));
    assert_eq!(page.tasks(), ["error at one.wav"]);
    let (player, _) = page.make(&loads[0]);
    // The last, with the pointer after it.
    page.on(|cx, _| {
        cx.remove(sources[2].get(cx.gc));
    });
    page.tell(player, failure(false, ""));
    assert!(page.update().is_empty());
    assert_eq!(page.tasks(), ["error at two.wav"], "the first was tried");
    page.on(|cx, _| {
        cx.remove(sources[0].get(cx.gc));
    });
    add_sources(&mut page, &[&[("src", "three.wav")]]);
    assert_eq!(page.update()[0].url, format!("{AT}three.wav"));
}

/// What was tried before the one being loaded goes: the next is the one after it all
/// the same.
#[test]
fn a_source_tried_before_taken_away() {
    let mut page = page(&[]);
    let sources = add_sources(
        &mut page,
        &[&[], &[("src", "one.wav")], &[("src", "two.wav")]],
    );
    let (player, _) = page.player();
    page.on(|cx, _| {
        cx.remove(sources[0].get(cx.gc));
    });
    page.tell(player, failure(false, ""));
    assert_eq!(page.update()[0].url, format!("{AT}two.wav"));
}

/// `src` goes before the children, and what isn't a `<source>` is none.
#[test]
fn src_before_sources() {
    let mut page = page(&[("src", "a.wav")]);
    add_sources(&mut page, &[&[("src", "b.wav")]]);
    assert_eq!(page.update()[0].url, format!("{AT}a.wav"));

    let mut page = self::page(&[]);
    page.on(|cx, element| {
        let track = cx.create_element(cx.document_of(element), QualName::html("track"));
        cx.set_attribute(track, "src", "b.wav");
        cx.append_child(element, track).unwrap();
    });
    assert!(!page.dom.take_microtasks().media());
    assert_eq!(page.state().0, MediaNetworkState::Empty);
}

// --- Its document -------------------------------------------------------------------

pub(crate) fn in_document(page: &mut Page) {
    let document = page.document.clone();
    page.on(|cx, element| {
        let document = document.get(cx.gc);
        let root = cx.create_element(document, QualName::html("html"));
        let outer = cx.create_element(document, QualName::html("div"));
        cx.append_child(document, root).unwrap();
        cx.append_child(root, outer).unwrap();
        cx.append_child(outer, element).unwrap();
    });
}

/// Taken out of its document it pauses, unless it is back once script is
/// done. One that never was in one plays all the same.
#[test]
fn taken_out_of_the_document() {
    let mut page = page(&[("src", "a.wav")]);
    in_document(&mut page);
    let (player, _) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    page.tasks();
    page.on(|cx, element| {
        let outer = cx.parent(element).unwrap();
        let root = cx.parent(outer).unwrap();
        cx.remove(outer);
        cx.append_child(root, outer).unwrap();
    });
    page.update();
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    page.on(|cx, element| {
        let outer = cx.parent(element).unwrap();
        cx.remove(outer);
    });
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    page.update();
    assert!(page.on(|cx, element| cx.media_paused(element)));
    assert_eq!(page.tasks(), ["timeupdate", "pause"]);
}

#[test]
fn taken_out_while_play_waits() {
    let mut page = page(&[("src", "a.wav")]);
    in_document(&mut page);
    page.player();
    page.play(1).unwrap();
    page.tasks();
    page.on(|cx, element| {
        cx.remove(element);
    });
    page.update();
    assert_eq!(page.tasks(), ["timeupdate", "pause", "reject [1] Removed"]);
}

/// Another document's: it loads again there, and goes on playing. The
/// load event of the new one waits for it.
#[test]
fn adopted_while_it_loads() {
    let mut page = page(&[("src", "a.wav")]);
    let (_, told) = page.player();
    page.play(1).unwrap();
    let other = page.on(|cx, element| {
        let other = window_document(cx);
        cx.set_document_url(other, "https://other.test/");
        cx.adopt_node(element, other);
        cx.root(other)
    });
    assert_eq!(log(&told).last().unwrap(), "gone");
    assert!(!page.delays_load());
    page.document = other;
    assert!(page.delays_load());
    assert!(!page.on(|cx, element| cx.media_paused(element)));
    let loads = page.update();
    assert_eq!(loads[0].url, "https://other.test/a.wav");
    assert_eq!(
        loads[0].document,
        page.dom.read(|cx| cx.node_id(page.document.get(cx.gc)))
    );
}

/// `preload="none"` counts again, as for another `src`.
#[test]
fn adopted_with_preload_none() {
    let mut page = page(&[("preload", "none"), ("src", "a.wav")]);
    page.on(|cx, element| cx.load_media(element));
    assert_eq!(page.update().len(), 1);
    page.on(|cx, element| cx.adopt_node(element, window_document(cx)));
    assert!(page.update().is_empty());
}

/// Nothing is loaded in a document no window shows, only once it is in
/// another: what is made from a template's contents.
#[test]
fn in_a_document_without_a_window() {
    let mut page = page(&[]);
    let document = page.document.clone();
    let element = page.on(|cx, _| {
        let inert = cx.create_document(true);
        let element = cx.create_element(inert, QualName::html("audio"));
        cx.set_attribute(element, "src", "a.wav");
        cx.root(element)
    });
    page.element = element;
    assert!(page.update().is_empty());
    assert_eq!(page.state().0, MediaNetworkState::Empty);
    page.on(|cx, element| cx.adopt_node(element, document.get(cx.gc)));
    assert_eq!(page.update()[0].url, format!("{AT}a.wav"));
    assert_eq!(page.tasks(), ["loadstart"]);

    // Adopted before its microtask, it is as any other.
    let element = page.on(|cx, _| {
        let inert = cx.create_document(true);
        let element = cx.create_element(inert, QualName::html("audio"));
        cx.set_attribute(element, "src", "b.wav");
        cx.adopt_node(element, document.get(cx.gc));
        cx.root(element)
    });
    page.element = element;
    assert_eq!(page.update()[0].url, format!("{AT}b.wav"));
    assert_eq!(page.tasks(), ["loadstart"]);
}

/// As the document goes, so does all the element had.
#[test]
fn the_end_of_its_document() {
    let mut page = page(&[("src", "a.wav")]);
    let (player, told) = page.player();
    page.all_there(player, 4.0);
    page.play(1).unwrap();
    let document = page.document.clone();
    page.on(|cx, _| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        cx.abort_context_transports(cx.window_context(window));
    });
    assert_eq!(log(&told).last().unwrap(), "gone");
    assert_eq!(
        page.state(),
        (MediaNetworkState::Empty, MediaReadyState::Nothing)
    );
    page.on(|cx, element| {
        assert!(cx.media_paused(element));
        assert_eq!(cx.media_current_time(element), 0.0);
    });
    assert_eq!(page.tasks(), [""; 0]);
    assert!(page.update().is_empty());
}

/// Script of a document that was navigated from still runs: what it loads
/// goes nowhere.
#[test]
fn in_a_document_that_was_discarded() {
    let mut page = page(&[]);
    let document = page.document.clone();
    page.on(|cx, element| {
        cx.discard_document(document.get(cx.gc));
        cx.set_attribute(element, "src", "a.wav");
        cx.play_media(element, 1).unwrap();
    });
    assert!(page.update().is_empty());
    assert_eq!(page.state().0, MediaNetworkState::Empty);
    assert_eq!(page.tasks(), [""; 0]);
}

/// What it was about to load isn't, then; nor is a `<source>` put beside
/// `src` after.
#[test]
fn the_end_of_its_document_before_it_loads() {
    let mut page = page(&[("src", "a.wav")]);
    let document = page.document.clone();
    page.on(|cx, _| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        cx.abort_context_transports(cx.window_context(window));
    });
    assert!(page.update().is_empty());
    add_sources(&mut page, &[&[("src", "b.wav")]]);
    assert_eq!(page.state().0, MediaNetworkState::Empty);
}

/// The promises that still wait as a document goes, its elements collected
/// or not: those of others stay.
#[test]
fn the_promises_that_wait() {
    let mut page = page(&[("src", "a.wav")]);
    let waiting = |page: &mut Page| {
        let document = page.document.clone();
        page.on(|cx, _| cx.take_waiting_plays(document.get(cx.gc)))
    };
    let (player, _) = page.player();
    page.play(1).unwrap();
    page.all_there(player, 4.0);
    page.on(|cx, element| cx.pause_media(element));
    page.tasks();
    page.play(2).unwrap();
    page.on(|cx, element| cx.load_media(element));
    page.on(|cx, _| cx.take_settled_plays());
    // Settled, each its way.
    assert!(waiting(&mut page).is_empty());
    page.play(3).unwrap();
    page.on(|cx, element| {
        // Never to have anything to play.
        let gone = cx.create_element(cx.document_of(element), QualName::html("audio"));
        cx.play_media(gone, 4).unwrap();
        // Another document's; and one of a document script made here.
        let other = window_document(cx);
        let its = cx.create_element(other, QualName::html("audio"));
        cx.play_media(its, 5).unwrap();
        let made = cx.create_document(true);
        cx.commit_document_origin(made, None, false, Some(cx.document_of(element)));
        let its = cx.create_element(made, QualName::html("audio"));
        cx.play_media(its, 6).unwrap();
    });
    page.dom.collect();
    assert_eq!(waiting(&mut page), [3, 4, 6]);
    assert!(waiting(&mut page).is_empty());
}

// --- What keeps it ------------------------------------------------------------------

/// Whether an element nothing holds is there after a collection, with
/// what `before` does to it.
pub(crate) fn stays(page: Page) -> bool {
    // The document stays till the end (what is bound first goes last).
    let Page {
        mut dom,
        document,
        element,
    } = page;
    let id = dom.read(|cx| cx.node_id(element.get(cx.gc)));
    drop(element);
    // What a timer that was stopped holds goes as it is due.
    dom.mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        let later = std::time::Instant::now() + std::time::Duration::from_secs(60);
        for number in crate::run::tokens(|tokens| tokens.take_due_by(later)) {
            cx.take_native_timer_numbered(cx.window_context(window), number);
        }
    });
    dom.collect();
    dom.read(|cx| cx.node_by_id(id).is_some())
}

#[test]
fn what_keeps_an_element_no_one_holds() {
    // Nothing of it to come.
    assert!(!stays(page(&[])));

    // It is loading.
    let mut loading = page(&[("src", "a.wav")]);
    loading.player();
    loading.tasks();
    loading.update();
    assert!(stays(loading));

    // It is, its document's `load` not waiting for it any more.
    let mut loading = page(&[("src", "a.wav")]);
    let (player, _) = loading.player();
    loading.all_there(player, 4.0);
    loading.tasks();
    loading.update();
    assert!(!loading.delays_load());
    assert!(stays(loading));

    // It isn't for now, but its document's `load` waits for it.
    let mut waited_for = page(&[("src", "a.wav")]);
    let (player, _) = waited_for.player();
    waited_for.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: true,
        },
    );
    waited_for.tell(player, MediaPlayerEvent::Loading(false));
    waited_for.tasks();
    waited_for.update();
    assert!(waited_for.delays_load());
    assert!(stays(waited_for));

    // All of it is there, and it isn't to play.
    let there = |play: bool| {
        let mut page = page(&[("src", "a.wav")]);
        let (player, told) = page.player();
        page.all_there(player, 4.0);
        page.tell(player, MediaPlayerEvent::Loading(false));
        if play {
            page.play(1).unwrap();
        }
        page.tasks();
        page.update();
        (page, player, told)
    };
    let (paused, _, told) = there(false);
    assert!(!stays(paused));
    assert_eq!(log(&told).last().unwrap(), "gone");

    // It is on its way elsewhere.
    let (mut sent, ..) = there(false);
    sent.on(|cx, element| cx.set_media_current_time(element, 2.0));
    sent.tasks();
    sent.update();
    assert!(stays(sent));

    // It plays; and it has ended.
    let (playing, ..) = there(true);
    assert!(stays(playing));
    let (mut over, player, _) = there(true);
    over.tell(player, MediaPlayerEvent::Ended);
    over.tasks();
    over.update();
    assert!(!stays(over));

    // It has failed.
    let (mut failed, player, _) = there(true);
    failed.tell(player, failure(false, ""));
    failed.tasks();
    failed.update();
    assert!(!stays(failed));

    // It has a picture that a callback wasn't told of, and then none.
    for is_told in [false, true] {
        let mut waits = page(&[("src", "a.mp4")]);
        let (player, _) = waits.player();
        waits.tell(
            player,
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: Some(Size::new(2, 2)),
                has_sound: true,
            },
        );
        waits.tell(player, MediaPlayerEvent::Ready(MediaReadyState::EnoughData));
        waits.tell(player, MediaPlayerEvent::Loading(false));
        waits.on(|cx, element| _ = cx.add_video_frame_request(element));
        waits.tasks();
        waits.update();
        if is_told {
            waits.on(|cx, element| assert!(cx.next_video_frame(element).is_none()));
        }
        assert_eq!(stays(waits), !is_told);
    }

    // What it has to tell.
    let (mut telling, ..) = there(false);
    telling.on(|cx, element| cx.set_media_volume(element, 0.5));
    assert!(stays(telling));
}
