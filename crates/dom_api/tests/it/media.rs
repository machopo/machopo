//! A media element as its host runs it: its members, its `<source>` chosen
//! by the viewport and the type, its player made by its document's frame's
//! load sink, and its tasks and timers, which fire its events and settle
//! `play()`'s promises.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dom::{
    MediaFailure, MediaLoad, MediaPlayer, MediaPlayerEvent, MediaPreload, MediaReadyState,
    NodeRoot, ObjectRoot, QualName, VideoPicture,
};
use dom_api::{ApiError, FrameId, LocalFrame, MemberKind};
use elise::Persistent;

use crate::geometry::{fake, page};
use crate::media_source::Given;
use crate::{Arg, Ret, TestDom, This, call_on, get, method, set, with_host};

/// What the sink was asked for, and what the players are.
#[derive(Default)]
struct Asked {
    loads: Vec<(FrameId, MediaLoad, Option<String>, dom_api::FetchOrigin)>,
    refuses: bool,
    position: Rc<Cell<f64>>,
    came: Rc<Cell<bool>>,
    picture: Rc<RefCell<Option<VideoPicture>>>,
}

struct Sink(Rc<RefCell<Asked>>);

impl dom_api::LoadSink for Sink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn create_media_player(
        &mut self,
        frame: FrameId,
        load: &MediaLoad,
        request_origin: Option<&str>,
        origin: &dom_api::FetchOrigin,
    ) -> Option<Box<dyn MediaPlayer>> {
        let mut asked = self.0.borrow_mut();
        asked.loads.push((
            frame,
            load.clone(),
            request_origin.map(str::to_owned),
            origin.clone(),
        ));
        let player = Player(
            asked.position.clone(),
            asked.came.clone(),
            asked.picture.clone(),
            load.of_source,
        );
        (!asked.refuses).then(|| Box::new(player) as Box<dyn MediaPlayer>)
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

struct Player(
    Rc<Cell<f64>>,
    Rc<Cell<bool>>,
    Rc<RefCell<Option<VideoPicture>>>,
    /// Whether it plays what the page gives.
    bool,
);

impl MediaPlayer for Player {
    fn play(&self) {}
    fn pause(&self) {}
    fn set_volume(&self, _: f64) {}
    fn set_playback_rate(&self, _: f64, _: bool) {}
    fn set_loop(&self, _: bool) {}
    fn set_preload(&self, _: MediaPreload) {}
    fn seek(&self, to: f64) {
        self.0.set(to);
    }
    fn position(&self) -> f64 {
        self.0.get()
    }
    fn seekable(&self) -> Option<(f64, f64)> {
        Some((0.5, 4.0))
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        vec![(0.0, 1.5), (2.0, 4.0)]
    }
    fn take_progress(&self) -> bool {
        self.1.take()
    }
    fn picture(&self) -> Option<VideoPicture> {
        self.2.borrow().clone()
    }
    fn quality(&self) -> dom::PlaybackQuality {
        let total = self.2.borrow().as_ref().map_or(0, |one| one.number);
        dom::PlaybackQuality { total, dropped: 1 }
    }
    fn source(&self) -> Option<Box<dyn dom::MediaPlayerSource>> {
        self.3.then(|| Box::<Given>::default() as Box<_>)
    }
}

pub(crate) struct Page {
    pub(crate) window: Persistent<dom::Window>,
    frame: FrameId,
    /// An `<audio>` in the body, or what else it is asked for, which logs what
    /// `EVENTS` fire at it (and at its `<source>`s).
    pub(crate) audio: Rc<NodeRoot>,
    asked: Rc<RefCell<Asked>>,
    pub(crate) dom: TestDom,
}

const EVENTS: &[&str] = &[
    "loadstart",
    "progress",
    "suspend",
    "stalled",
    "loadedmetadata",
    "timeupdate",
    "play",
    "playing",
    "pause",
    "ended",
    "error",
];

/// A page at `https://example.test/dir/page`, 800 by 600.
pub(crate) fn media_page() -> Page {
    page_of("audio")
}

/// The same with a `name` in it.
pub(crate) fn page_of(name: &'static str) -> Page {
    let (mut dom, nodes, _) = page(false, &[name]);
    dom.0.borrow_mut().set_autoplay_without_gesture(true);
    let (document, audio) = (nodes[0].clone(), nodes[3].clone());
    let (window, frame) = dom.mutate(|cx| {
        let document = document.get(cx.gc);
        let window = cx.create_window(document);
        cx.set_document_url(document, "https://example.test/dir/page");
        let page = cx.create_page(None, true, false);
        let frame = dom_api::frame_tree::new_root_frame(cx, dom_api::PageId(cx.page_id(page)));
        cx.set_frame_document(cx.frame(frame.0).unwrap(), document);
        dom_api::frame_tree::set_tokens(cx, frame, [7; 16], dom_api::DevToolsFrameToken([7; 16]));
        (Persistent::new(cx.gc, window), frame)
    });
    fake(&dom, |layout| {
        layout.viewport.size.width = 800.0;
        layout.viewport.device_scale_factor = 1.0;
    });
    let asked = Rc::<RefCell<Asked>>::default();
    {
        let mut frames = dom.1.frames.borrow_mut();
        frames.create_local_root(frame, ());
        let document = dom.read(|cx| cx.root(document.get(cx.gc)));
        frames.set(LocalFrame::new(frame, (), document, false));
        frames.local_root_data_mut(frame).unwrap().load_sink = Some(Box::new(Sink(asked.clone())));
    }
    for event in EVENTS {
        listen(&mut dom, &audio, event);
    }
    Page {
        window,
        frame,
        audio,
        asked,
        dom,
    }
}

/// The decoders that players in `page` have from now on: neither, until it is set.
pub(crate) fn with_decoders(page: &Page) -> Rc<Cell<dom::MediaDecoders>> {
    let none = dom::MediaDecoders {
        aac: false,
        h264: false,
    };
    let has = Rc::new(Cell::new(none));
    let now = Rc::clone(&has);
    let mut dom = page.dom.0.borrow_mut();
    dom.set_media_decoders(Box::new(move || now.get()));
    has
}

fn listen(dom: &mut TestDom, node: &Rc<NodeRoot>, event: &'static str) {
    let listener = [Arg::Str(event), Arg::Callback(1), Arg::Undefined];
    method(dom, node, "EventTarget", "addEventListener", &listener).unwrap();
}

impl Page {
    pub(crate) fn attribute(&mut self, name: &str, value: &str) {
        self.dom
            .mutate(|cx| cx.set_attribute(self.audio.get(cx.gc), name, value));
    }

    fn source(&mut self, attributes: &[(&str, &str)]) {
        let source = self.dom.mutate(|cx| {
            let audio = self.audio.get(cx.gc);
            let source = cx.create_element(cx.document_of(audio), QualName::html("source"));
            for (name, value) in attributes {
                cx.set_attribute(source, name, value);
            }
            cx.append_child(audio, source).unwrap();
            Rc::new(cx.root(source))
        });
        listen(&mut self.dom, &source, "error");
    }

    /// The microtask: the URLs players were asked for.
    pub(crate) fn update(&mut self) -> Vec<String> {
        let before = self.asked.borrow().loads.len();
        with_host(&self.dom, |host| dom_api::run_media_updates(host));
        self.asked.borrow().loads[before..]
            .iter()
            .map(|(_, load, ..)| load.url.clone())
            .collect()
    }

    /// The tasks due by `now`: the events and the promises settled, in
    /// order.
    pub(crate) fn run(&mut self, now: f64) -> Vec<String> {
        crate::run_due(
            &self.dom,
            &dom::GlobalRoot::Window(self.window.clone()),
            now,
        );
        let mut events: Vec<String> = self
            .dom
            .1
            .log
            .borrow_mut()
            .drain(..)
            .map(|call| {
                assert!(call.trusted && !call.bubbles && !call.cancelable);
                match &*call.target {
                    "AUDIO" | "VIDEO" => call.event_type,
                    target => format!("{} at {target}", call.event_type),
                }
            })
            .collect();
        events.extend(self.dom.1.frame_hooks.borrow_mut().drain(..));
        events
    }

    pub(crate) fn now(&self) -> f64 {
        self.dom
            .read(|cx| cx.now_since(Some(self.window.get(cx.gc))))
    }

    pub(crate) fn tell(&mut self, event: &MediaPlayerEvent) {
        let player = self.asked.borrow().loads.last().unwrap().1.player;
        self.dom
            .mutate(|cx| cx.media_player_event(self.audio.get(cx.gc), player, event));
    }

    pub(crate) fn all_there(&mut self) {
        let is_video = self.dom.read(|cx| cx.is_video(self.audio.get(cx.gc)));
        self.tell(&MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: is_video.then_some(gfx::Size::new(2, 2)),
            has_sound: true,
        });
        self.tell(&MediaPlayerEvent::Ready(MediaReadyState::EnoughData));
    }

    pub(crate) fn play(&mut self, promise: u64) {
        self.dom
            .mutate(|cx| cx.play_media(self.audio.get(cx.gc), promise))
            .unwrap();
    }

    fn get(&mut self, name: &str) -> Ret {
        get(&mut self.dom, &self.audio, "HTMLMediaElement", name)
    }

    fn string(&mut self, name: &str) -> String {
        self.get(name).string().to_string()
    }

    /// A `TimeRanges` member's, read through its members.
    fn ranges(&mut self, name: &str) -> Vec<(f64, f64)> {
        let Ret::Object(ranges) = self.get(name) else {
            panic!("{name} is an object");
        };
        let ranges = Rc::new(ranges);
        let Ok(Ret::U32(length)) =
            object_member(&mut self.dom, &ranges, "TimeRanges", "length", None)
        else {
            panic!("a length");
        };
        let mut at = |name, index: u32| match object_member(
            &mut self.dom,
            &ranges,
            "TimeRanges",
            name,
            Some(index),
        ) {
            Ok(Ret::F64(at)) => at,
            other => panic!("{other:?}"),
        };
        let all = (0..length)
            .map(|index| (at("start", index), at("end", index)))
            .collect();
        for name in ["start", "end"] {
            let error = object_member(&mut self.dom, &ranges, "TimeRanges", name, Some(length))
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "IndexSizeError: The index provided ({length}) is greater than or equal to \
                     the maximum bound ({length})."
                )
            );
        }
        all
    }
}

/// `object`'s getter `name`, or its method called with `index`.
fn object_member(
    dom: &mut TestDom,
    object: &Rc<ObjectRoot>,
    interface: &str,
    name: &str,
    index: Option<u32>,
) -> Result<Ret, ApiError> {
    let (kind, args) = match index {
        None => (MemberKind::Getter, vec![]),
        Some(index) => (MemberKind::Method, vec![Arg::Number(f64::from(index))]),
    };
    call_on(
        dom,
        This::Object(object.clone()),
        interface,
        name,
        kind,
        &args,
    )
    .0
}

/// The load goes to its document's frame's sink, with where it is from.
#[test]
fn a_player_from_the_frames_sink() {
    let mut page = media_page();
    page.dom.mutate(|cx| {
        cx.set_document_referrer_policy(
            cx.document_of(page.audio.get(cx.gc)),
            dom::ReferrerPolicy::NoReferrer,
        );
    });
    page.attribute("src", "a.wav");
    assert_eq!(page.update(), ["https://example.test/dir/a.wav"]);
    let (frame, load, request_origin, origin) = page.asked.borrow_mut().loads.pop().unwrap();
    assert_eq!(frame, page.frame);
    assert_eq!(request_origin.as_deref(), Some("https://example.test"));
    assert_eq!(
        origin.document_url.as_deref(),
        Some("https://example.test/dir/page")
    );
    assert_eq!(
        origin.referrer.as_deref(),
        Some("https://example.test/dir/page")
    );
    assert_eq!(origin.referrer_policy, dom::ReferrerPolicy::NoReferrer);
    assert_eq!(
        origin.frame_token,
        Some(dom_api::DevToolsFrameToken([7; 16]).to_string())
    );
    assert!(!origin.upgrade_if_insecure && !load.upgrade_if_insecure);
    // It took the player it was given.
    page.asked
        .borrow_mut()
        .loads
        .push((frame, load, None, origin));
    page.tell(&MediaPlayerEvent::Metadata {
        duration: 4.0,
        video: None,
        has_sound: true,
    });
    assert!(matches!(page.get("readyState"), Ret::U32(1)));
    // One that isn't secure is asked for as if it were, wherever it leads.
    page.dom.mutate(|cx| {
        let document = cx.document_of(page.audio.get(cx.gc));
        cx.set_document_prohibits_mixed_security_contexts(document, true);
    });
    page.attribute("src", "http://other.test/b.wav");
    assert_eq!(page.update(), ["https://other.test/b.wav"]);
    assert!(
        page.asked
            .borrow()
            .loads
            .last()
            .unwrap()
            .3
            .upgrade_if_insecure
    );
}

/// No player from the sink, or no sink: the load fails.
#[test]
fn no_player_from_the_sink() {
    let mut page = media_page();
    page.asked.borrow_mut().refuses = true;
    page.attribute("src", "a.wav");
    page.update();
    assert_eq!(page.run(0.0), ["loadstart", "error"]);

    page.dom
        .1
        .frames
        .borrow_mut()
        .local_root_data_mut(page.frame)
        .unwrap()
        .load_sink = None;
    page.attribute("src", "b.wav");
    assert!(page.update().is_empty());
    assert_eq!(page.run(0.0), ["loadstart", "error"]);
}

#[test]
fn a_source_by_the_viewport_and_the_type() {
    let mut page = media_page();
    for attributes in [
        [("src", "wide.wav"), ("media", "(min-width: 900px)")],
        [("src", "a.ogv"), ("type", "video/ogg")],
        [("src", "a.x"), ("type", "nothing")],
        [("src", "a.wav"), ("type", "audio/wav; codecs=\"2\"")],
        [
            ("src", "b.x"),
            ("type", "application/octet-stream; codecs=1"),
        ],
        [("src", "a.bin"), ("type", "application/octet-stream")],
        [("src", "b.wav"), ("media", " ")],
        [("src", "c.wav"), ("media", "(max-width: 800px)")],
        [("src", "d.wav"), ("type", "Audio/WAV; codecs=\"1\"")],
    ] {
        page.source(&attributes);
    }
    let mut loaded = Vec::new();
    loop {
        let urls = page.update();
        if urls.is_empty() {
            break;
        }
        loaded.extend(urls);
        page.tell(&MediaPlayerEvent::Failed(MediaFailure {
            network: false,
            message: String::new(),
            opaque: false,
        }));
    }
    assert_eq!(
        loaded,
        ["a.bin", "b.wav", "c.wav", "d.wav"].map(|name| format!("https://example.test/dir/{name}"))
    );
    let mut expected = vec!["loadstart"];
    expected.extend(["error at SOURCE"; 9]);
    assert_eq!(page.run(0.0), expected);
}

#[test]
fn promises_settled_as_chrome_says() {
    let mut page = media_page();
    page.attribute("src", "a.wav");
    page.update();
    page.play(1);
    page.all_there();
    assert_eq!(
        page.run(0.0),
        [
            "loadstart",
            "play",
            "loadedmetadata",
            "playing",
            "settle [1]"
        ]
    );
    // By `load()`: before it returns.
    page.play(2);
    page.dom.mutate(|cx| cx.load_media(page.audio.get(cx.gc)));
    page.play(3);
    page.dom.mutate(|cx| cx.load_media(page.audio.get(cx.gc)));
    with_host(&page.dom, |host| dom_api::settle_plays(host));
    let settled: Vec<String> = page.dom.1.frame_hooks.borrow_mut().drain(..).collect();
    assert_eq!(
        settled,
        [
            "settle [2]",
            "settle [3] AbortError: The play() request was interrupted by a new load request. \
             https://goo.gl/LdLk22",
        ]
    );
    page.run(0.0);

    let audio = page.audio.clone();
    page.update();
    page.play(4);
    page.dom.mutate(|cx| cx.pause_media(audio.get(cx.gc)));
    assert_eq!(
        page.run(0.0).last().unwrap(),
        "settle [4] AbortError: The play() request was interrupted by a call to pause(). \
         https://goo.gl/LdLk22"
    );
    page.play(5);
    page.dom.mutate(|cx| cx.remove(audio.get(cx.gc)));
    page.update();
    assert_eq!(
        page.run(0.0).last().unwrap(),
        "settle [5] AbortError: The play() request was interrupted because the media was removed \
         from the document. https://goo.gl/LdLk22"
    );
    page.play(6);
    page.tell(&MediaPlayerEvent::Metadata {
        duration: 4.0,
        video: None,
        has_sound: true,
    });
    page.tell(&MediaPlayerEvent::Ended);
    assert_eq!(
        page.run(0.0).last().unwrap(),
        "settle [6] AbortError: The play() request was interrupted by end of playback. \
         https://goo.gl/LdLk22"
    );
    page.attribute("src", "b.wav");
    page.update();
    page.play(7);
    page.tell(&MediaPlayerEvent::Failed(MediaFailure {
        network: true,
        message: String::new(),
        opaque: false,
    }));
    assert_eq!(
        page.run(0.0).last().unwrap(),
        "settle [7] NotSupportedError: Failed to load because no supported source was found."
    );
}

/// A window that goes takes the promises that wait with it, and those of
/// elements collected since.
#[test]
fn promises_forgotten_with_their_window() {
    let mut page = media_page();
    let document = page.dom.mutate(|cx| {
        let document = cx.window_document(page.window.get(cx.gc));
        cx.root(document)
    });
    page.play(1);
    page.dom.mutate(|cx| {
        let other = cx.create_element(document.get(cx.gc), dom::QualName::html("audio"));
        cx.play_media(other, 2).unwrap();
    });
    page.dom.0.borrow_mut().collect();
    page.dom.1.frame_hooks.borrow_mut().clear();
    with_host(&page.dom, |host| {
        dom_api::destroy_local_root(host, page.frame);
    });
    assert!(
        page.dom
            .1
            .frame_hooks
            .borrow()
            .contains(&"forget [1, 2]".to_owned())
    );
    page.dom.mutate(|cx| {
        assert_eq!(cx.take_waiting_plays(document.get(cx.gc)), [0; 0]);
    });
}

/// `progress` as more comes, every 350 ms, and `stalled` once after 3 s of
/// nothing.
#[test]
fn progress_and_stalled() {
    let mut page = media_page();
    page.attribute("src", "a.wav");
    page.update();
    assert_eq!(page.run(0.0), ["loadstart"]);
    // The timers count from their own times.
    let begun = page.now();
    let came = page.asked.borrow().came.clone();
    came.set(true);
    assert_eq!(page.run(begun + 340.0), [""; 0]);
    assert_eq!(page.run(begun + 351.0), ["progress"]);
    assert_eq!(page.run(begun + 2900.0), [""; 0]);
    assert!(page.dom.read(|cx| {
        let audio = page.audio.get(cx.gc);
        cx.load_event_delayed(cx.document_of(audio))
    }));
    assert_eq!(page.run(begun + 8000.0), ["stalled"]);
    assert!(!page.dom.read(|cx| {
        let audio = page.audio.get(cx.gc);
        cx.load_event_delayed(cx.document_of(audio))
    }));
    // Nor again, till something has come.
    assert_eq!(page.run(begun + 8400.0), [""; 0]);
    came.set(true);
    assert_eq!(page.run(begun + 8800.0), ["progress"]);
    assert_eq!(page.run(begun + 11000.0), [""; 0]);
    assert_eq!(page.run(begun + 16000.0), ["stalled"]);
    // No more is to come.
    page.tell(&MediaPlayerEvent::Loading(false));
    assert_eq!(page.run(begun + 30000.0), ["suspend"]);
    // Then more is.
    page.tell(&MediaPlayerEvent::Loading(true));
    came.set(true);
    assert_eq!(page.run(begun + 60000.0), ["progress"]);
    assert_eq!(page.run(begun + 64000.0), ["stalled"]);
}

/// `timeupdate` every 250 ms as it plays, if it goes on.
#[test]
fn time_updates() {
    let mut page = media_page();
    page.attribute("src", "a.wav");
    page.update();
    page.all_there();
    page.tell(&MediaPlayerEvent::Loading(false));
    page.play(1);
    page.run(0.0);
    let begun = page.now();
    let position = page.asked.borrow().position.clone();
    assert_eq!(page.run(begun + 251.0), [""; 0]);
    position.set(0.3);
    assert_eq!(page.run(begun + 490.0), [""; 0]);
    assert_eq!(page.run(begun + 501.0), ["timeupdate"]);
    assert_eq!(page.run(begun + 751.0), [""; 0]);
    position.set(0.8);
    assert_eq!(page.run(begun + 1001.0), ["timeupdate"]);
    // Not once it pauses.
    let audio = page.audio.clone();
    page.dom.mutate(|cx| cx.pause_media(audio.get(cx.gc)));
    assert_eq!(page.run(begun + 1002.0), ["timeupdate", "pause"]);
    position.set(0.9);
    assert_eq!(page.run(begun + 5000.0), [""; 0]);
}

#[test]
fn members() {
    let mut page = media_page();
    assert!(matches!(page.get("error"), Ret::Null));
    assert!(matches!(page.get("networkState"), Ret::U32(0)));
    assert!(matches!(page.get("readyState"), Ret::U32(0)));
    assert_eq!(page.string("currentSrc"), "");
    assert!(matches!(page.get("duration"), Ret::F64(d) if d.is_nan()));
    assert!(matches!(page.get("paused"), Ret::Bool(true)));
    assert!(matches!(page.get("ended"), Ret::Bool(false)));
    assert!(matches!(page.get("seeking"), Ret::Bool(false)));
    assert!(page.ranges("buffered").is_empty());

    page.attribute("src", "a.wav");
    page.update();
    page.all_there();
    assert!(matches!(page.get("networkState"), Ret::U32(2)));
    assert!(matches!(page.get("readyState"), Ret::U32(4)));
    assert_eq!(page.string("src"), "https://example.test/dir/a.wav");
    assert_eq!(page.string("currentSrc"), "https://example.test/dir/a.wav");
    assert!(matches!(page.get("duration"), Ret::F64(4.0)));
    assert_eq!(page.ranges("buffered"), [(0.0, 1.5), (2.0, 4.0)]);
    assert_eq!(page.ranges("seekable"), [(0.5, 4.0)]);
    assert!(page.ranges("played").is_empty());
    page.play(1);
    assert!(matches!(page.get("paused"), Ret::Bool(false)));
    page.update();
    page.asked.borrow().position.set(1.25);
    assert!(matches!(page.get("currentTime"), Ret::F64(1.25)));
    assert_eq!(page.ranges("played"), [(0.0, 1.25)]);
    let audio = page.audio.clone();
    method(&mut page.dom, &audio, "HTMLMediaElement", "pause", &[]).unwrap();
    assert!(matches!(page.get("paused"), Ret::Bool(true)));
    set(
        &mut page.dom,
        &audio,
        "HTMLMediaElement",
        "currentTime",
        Arg::Number(2.0),
    )
    .unwrap();
    assert!(matches!(page.get("seeking"), Ret::Bool(true)));
    assert!(matches!(page.get("currentTime"), Ret::F64(2.0)));
    let to = [Arg::Number(3.0)];
    method(&mut page.dom, &audio, "HTMLMediaElement", "fastSeek", &to).unwrap();
    assert!(matches!(page.get("currentTime"), Ret::F64(3.0)));
    method(&mut page.dom, &audio, "HTMLMediaElement", "load", &[]).unwrap();
    assert!(matches!(page.get("networkState"), Ret::U32(3)));
}

/// As fast as a player goes, or not at all; the default isn't refused aloud.
#[test]
fn playback_rates() {
    let mut page = media_page();
    let audio = page.audio.clone();
    let set =
        |page: &mut Page, name, value| set(&mut page.dom, &audio, "HTMLMediaElement", name, value);
    for (rate, said) in [
        (-1.0, "-1"),
        (0.06, "0.06"),
        (16.5, "16.5"),
        (f64::MIN_POSITIVE, "0.00"),
    ] {
        let refused = set(&mut page, "playbackRate", Arg::Number(rate))
            .unwrap_err()
            .to_string();
        let expected = format!("NotSupportedError: The provided playback rate ({said}");
        assert!(refused.starts_with(&expected), "{refused}");
        assert!(refused.ends_with(") is not in the supported playback range."));
        set(&mut page, "defaultPlaybackRate", Arg::Number(rate)).unwrap();
    }
    assert!(matches!(page.get("defaultPlaybackRate"), Ret::F64(1.0)));
    for rate in [0.0625, 16.0, 0.0] {
        set(&mut page, "playbackRate", Arg::Number(rate)).unwrap();
        set(&mut page, "defaultPlaybackRate", Arg::Number(rate)).unwrap();
    }
    set(&mut page, "playbackRate", Arg::Number(2.0)).unwrap();
    set(&mut page, "preservesPitch", Arg::Bool(false)).unwrap();
    assert!(matches!(page.get("playbackRate"), Ret::F64(2.0)));
    assert!(matches!(page.get("defaultPlaybackRate"), Ret::F64(0.0)));
    assert!(matches!(page.get("preservesPitch"), Ret::Bool(false)));
}

#[test]
fn volume_muted_and_current_time() {
    let mut page = media_page();
    let audio = page.audio.clone();
    let mut set = |name, value| set(&mut page.dom, &audio, "HTMLMediaElement", name, value);
    for (volume, said) in [(1.5, "1.5"), (-0.25, "-0.25")] {
        assert_eq!(
            set("volume", Arg::Number(volume)).unwrap_err().to_string(),
            format!("IndexSizeError: The volume provided ({said}) is outside the range [0, 1].")
        );
    }
    set("volume", Arg::Number(0.0)).unwrap();
    set("volume", Arg::Number(0.75)).unwrap();
    set("muted", Arg::Bool(true)).unwrap();
    set("currentTime", Arg::Number(2.0)).unwrap();
    assert!(matches!(page.get("volume"), Ret::F64(0.75)));
    assert!(matches!(page.get("muted"), Ret::Bool(true)));
    assert!(matches!(page.get("defaultMuted"), Ret::Bool(false)));
    assert!(matches!(page.get("currentTime"), Ret::F64(2.0)));
}

#[test]
fn preload_as_it_is_read() {
    let mut page = media_page();
    assert_eq!(page.string("preload"), "metadata");
    for (value, read) in [
        ("NONE", "none"),
        ("metadata", "metadata"),
        ("Auto", "auto"),
        ("", "auto"),
        ("what", "metadata"),
    ] {
        page.attribute("preload", value);
        assert_eq!(page.string("preload"), read, "{value:?}");
    }
}

/// The one observer of the document's videos that play as long as they are seen: its
/// task plays and pauses them, as it is by then, and calls no script.
#[test]
fn a_muted_video_plays_as_its_observer_sees_it() {
    let mut page = page_of("video");
    page.dom.0.borrow_mut().set_autoplay_without_gesture(false);
    for (name, value) in [("autoplay", ""), ("muted", ""), ("src", "a.mp4")] {
        page.attribute(name, value);
    }
    page.update();
    page.all_there();
    page.run(1.0);
    let mut seen = |all: &[bool]| {
        page.dom.mutate(|cx| {
            let window = page.window.get(cx.gc);
            let observers = cx.window_intersection_observers(window);
            assert_eq!(observers.len(), 1);
            let rect = Some(gfx::RectF::new(0.0, 0.0, 10.0, 10.0));
            for seen in all {
                let computed = [dom_api::ComputedIntersection {
                    observer: observers[0],
                    target: page.audio.get(cx.gc),
                    target_rect: rect,
                    intersection_rect: rect.filter(|_| *seen),
                    root_bounds: rect,
                    is_visible: false,
                }];
                let cx = dom_api::ApiCx::new(cx);
                dom_api::update_intersections(&cx, window, &computed, 1.0);
            }
        });
        with_host(&page.dom, |host| {
            dom_api::notify_intersection_observers(host, &page.window);
        });
        assert!(page.dom.1.intersection_log.borrow().is_empty());
        page.run(2.0)
    };
    assert_eq!(seen(&[false]), [""; 0]);
    assert_eq!(seen(&[true]), ["play", "playing"]);
    assert_eq!(seen(&[false, true]), [""; 0], "it was for a moment");
    assert_eq!(seen(&[false]), ["timeupdate", "pause"]);
}

#[test]
fn can_play_type() {
    let mut page = media_page();
    with_decoders(&page).set(dom::MediaDecoders {
        aac: true,
        h264: true,
    });
    let audio = page.audio.clone();
    for (of_type, answer) in [
        ("audio/mpeg", "probably"),
        ("AUDIO/WAV", "maybe"),
        ("audio/wav; codecs=1", "probably"),
        ("audio/wav; codecs=\"vorbis\"", ""),
        ("audio/flac", "probably"),
        ("audio/ogg", "maybe"),
        ("audio/ogg; codecs=vorbis", "probably"),
        ("audio/ogg; codecs=opus", "probably"),
        ("audio/ogg; codecs=theora", ""),
        ("audio/webm", "maybe"),
        ("audio/webm; codecs=opus", "probably"),
        ("audio/webm; codecs=vorbis", "probably"),
        ("audio/webm; codecs=vp9", ""),
        ("video/webm", "maybe"),
        ("video/webm; codecs=vp8", ""),
        ("audio/aac", "probably"),
        ("audio/mp4", "maybe"),
        ("audio/mp4; codecs=\"mp4a.40.2\"", "probably"),
        ("audio/mp4; codecs=\"mp4a.40\"", "maybe"),
        ("video/mp4", "maybe"),
        ("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"", "probably"),
        ("video/mp4; codecs=\"hvc1.1.6.L93.B0\"", ""),
        ("application/octet-stream", ""),
        ("audio", ""),
        ("", ""),
    ] {
        let answered = method(
            &mut page.dom,
            &audio,
            "HTMLMediaElement",
            "canPlayType",
            &[Arg::Str(of_type)],
        )
        .unwrap();
        assert_eq!(answered.string().to_string(), answer, "{of_type:?}");
    }
}

/// Without a decoder of it, H.264 or AAC can't be played: as its host says each time it is
/// asked, for `canPlayType()` and a `<source>`'s type.
#[test]
fn what_is_played_goes_by_the_decoders() {
    const AAC: &str = "audio/mp4; codecs=\"mp4a.40.2\"";
    const H264: &str = "video/mp4; codecs=\"avc1.42E01E\"";
    let mut page = media_page();
    let audio = page.audio.clone();
    let has = with_decoders(&page);
    for (name, of_type) in [("a.m4a", AAC), ("a.mp4", H264), ("a.opus", "audio/ogg")] {
        page.source(&[("src", name), ("type", of_type)]);
    }
    let asked = |page: &mut Page, of_type| {
        let args = [Arg::Str(of_type)];
        let answer = method(
            &mut page.dom,
            &audio,
            "HTMLMediaElement",
            "canPlayType",
            &args,
        );
        answer.unwrap().string().to_string()
    };
    for (aac, h264, chosen) in [
        (false, false, "a.opus"),
        (false, true, "a.mp4"),
        (true, false, "a.m4a"),
    ] {
        has.set(dom::MediaDecoders { aac, h264 });
        let answer = |is| if is { "probably" } else { "" };
        assert_eq!(asked(&mut page, AAC), answer(aac));
        assert_eq!(asked(&mut page, H264), answer(h264));
        assert_eq!(asked(&mut page, "audio/ogg; codecs=opus"), "probably");
        let audio = audio.clone();
        page.dom.mutate(|cx| cx.load_media(audio.get(cx.gc)));
        assert_eq!(
            page.update(),
            [format!("https://example.test/dir/{chosen}")]
        );
    }
}

#[test]
fn an_error_through_its_members() {
    let mut page = media_page();
    page.attribute("src", "a.wav");
    page.update();
    page.tell(&MediaPlayerEvent::Failed(MediaFailure {
        network: false,
        message: "DEMUXER_ERROR".into(),
        opaque: false,
    }));
    let Ret::Object(error) = page.get("error") else {
        panic!("an error");
    };
    let error = Rc::new(error);
    let mut read = |name| object_member(&mut page.dom, &error, "MediaError", name, None).unwrap();
    assert!(matches!(read("code"), Ret::U32(4)));
    assert_eq!(read("message").string().to_string(), "DEMUXER_ERROR");
}

/// `requestVideoFrameCallback()` and its canceling: a frame of the host's calls those
/// that are left, each once and with a checkpoint after it. And
/// `getVideoPlaybackQuality()`.
#[test]
fn a_videos_callbacks() {
    let mut page = page_of("video");
    page.attribute("src", "a.mp4");
    page.update();
    page.all_there();
    page.asked.borrow().picture.replace(Some(VideoPicture {
        image: gfx::ImageData::decoded(gfx::Size::new(2, 2), vec![0; 16]),
        size: gfx::Size::new(2, 2),
        origin_clean: false,
        number: 7,
        time: 0.25,
        seen_from: None,
        decoding: std::time::Duration::ZERO,
    }));
    let interface = "HTMLVideoElement";
    for callback in 1..=3 {
        let name = "requestVideoFrameCallback";
        let asked = [Arg::Callback(callback)];
        let handle = method(&mut page.dom, &page.audio, interface, name, &asked);
        assert!(matches!(handle, Ok(Ret::U32(handle)) if u64::from(handle) == callback));
    }
    let handle = [Arg::Number(2.0)];
    let name = "cancelVideoFrameCallback";
    method(&mut page.dom, &page.audio, interface, name, &handle).unwrap();

    let name = "getVideoPlaybackQuality";
    let Ok(Ret::Object(quality)) = method(&mut page.dom, &page.audio, interface, name, &[]) else {
        panic!("{name}() is an object");
    };
    let quality = Rc::new(quality);
    for (name, count) in [
        ("totalVideoFrames", 7),
        ("droppedVideoFrames", 1),
        ("corruptedVideoFrames", 0),
    ] {
        let interface = "VideoPlaybackQuality";
        let member = object_member(&mut page.dom, &quality, interface, name, None);
        assert!(matches!(member, Ok(Ret::U32(is)) if is == count), "{name}");
    }

    let global = dom::GlobalRoot::Window(page.window.clone());
    let checkpoints = page.dom.1.checkpoints.get();
    for expected in [&["1 at Number(0.25)", "3 at Number(0.25)"][..], &[]] {
        with_host(&page.dom, |host| {
            dom_api::run_video_frame_callbacks(host, &global, std::time::Instant::now());
        });
        let called: Vec<String> = page.dom.1.frame_hooks.borrow_mut().drain(..).collect();
        assert_eq!(called, expected);
    }
    assert_eq!(page.dom.1.checkpoints.get(), checkpoints + 2);
}
