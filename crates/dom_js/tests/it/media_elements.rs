//! `HTMLAudioElement` and `HTMLVideoElement` from script: `Audio()`, the interfaces and their
//! constants, the members reflected, what it loads asked of the load sink
//! once script is done, `play()`'s promise settled in a task or by `load()`
//! before it returns, and its events' order beside the microtasks'; and the callbacks
//! of `requestVideoFrameCallback()`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dom::{MediaLoad, MediaPlayerEvent, MediaPreload, MediaReadyState, VideoPicture};
use dom_api::{FetchOrigin, FrameId, LoadSink, ScriptEngine};

use crate::history::Page;

/// What was loaded, and the picture that all have.
#[derive(Default, Clone)]
pub(crate) struct Sink(
    pub(crate) Rc<RefCell<Vec<(MediaLoad, FetchOrigin)>>>,
    pub(crate) Rc<RefCell<Option<VideoPicture>>>,
);

struct Player(Rc<RefCell<Option<VideoPicture>>>);

impl dom::MediaPlayer for Player {
    fn play(&self) {}
    fn pause(&self) {}
    fn set_volume(&self, _: f64) {}
    fn set_playback_rate(&self, _: f64, _: bool) {}
    fn set_loop(&self, _: bool) {}
    fn set_preload(&self, _: MediaPreload) {}
    fn seek(&self, _: f64) {}
    fn position(&self) -> f64 {
        0.0
    }
    fn seekable(&self) -> Option<(f64, f64)> {
        Some((0.0, 4.0))
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        vec![(0.0, 4.0)]
    }
    fn take_progress(&self) -> bool {
        false
    }
    fn picture(&self) -> Option<VideoPicture> {
        self.0.borrow().clone()
    }
    fn quality(&self) -> dom::PlaybackQuality {
        let total = self.0.borrow().as_ref().map_or(0, |one| one.number);
        let dropped = total / 3;
        dom::PlaybackQuality { total, dropped }
    }
}

impl LoadSink for Sink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn create_media_player(
        &mut self,
        _: FrameId,
        load: &MediaLoad,
        _: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<Box<dyn dom::MediaPlayer>> {
        self.0.borrow_mut().push((load.clone(), origin.clone()));
        Some(Box::new(Player(self.1.clone())))
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

fn page() -> (Page, Sink) {
    let mut page = Page::new("https://example.test/dir/page.html");
    let sink = Sink::default();
    page.engine.set_load_sink(Box::new(sink.clone()));
    page.engine.dom_mut().set_autoplay_without_gesture(true);
    page.exec(
        "var log = [];
         function watch(audio) {
           for (const type of ['loadstart', 'play', 'playing', 'canplay', 'pause', 'emptied']) {
             audio.addEventListener(type, () => log.push(type));
           }
           return audio;
         }
         function played(promise, name) {
           promise.then(() => log.push(name + ' plays'), e => log.push(name + ' ' + e.name));
         }",
    );
    (page, sink)
}

/// The last player asked for told that all of `4` seconds is there.
fn all_there(page: &mut Page, sink: &Sink) {
    let load = sink.0.borrow().last().unwrap().0.clone();
    page.engine.dom_mut().mutate(|cx| {
        let element = cx.node_by_id(load.element).expect("the element");
        for event in [
            MediaPlayerEvent::Metadata {
                duration: 4.0,
                video: None,
                has_sound: true,
            },
            MediaPlayerEvent::Ready(MediaReadyState::EnoughData),
        ] {
            cx.media_player_event(element, load.player, &event);
        }
    });
}

fn log(page: &mut Page) -> String {
    page.engine.run_all_due_tasks();
    page.value("log.splice(0).join()")
}

#[test]
fn the_audio_constructor_and_the_members() {
    let (mut page, _) = page();
    for (expression, expected) in [
        (
            "[Audio.prototype === HTMLAudioElement.prototype, Audio.length, Audio.name].join()",
            "true,0,Audio",
        ),
        (
            "(a => [a.localName, a.preload, a.hasAttribute('src'), a.src, a.ownerDocument === document].join())(new Audio())",
            "audio,auto,false,,true",
        ),
        (
            "(a => [a.getAttribute('src'), a.src].join())(new Audio('a.wav'))",
            "a.wav,https://example.test/dir/a.wav",
        ),
        ("new Audio(undefined).hasAttribute('src')", "false"),
        ("Audio()", "!TypeError"),
        ("new HTMLAudioElement()", "!TypeError"),
        ("new HTMLMediaElement()", "!TypeError"),
        (
            "Object.getPrototypeOf(HTMLAudioElement) === HTMLMediaElement",
            "true",
        ),
        (
            "[HTMLMediaElement.HAVE_ENOUGH_DATA, new Audio().NETWORK_NO_SOURCE, MediaError.MEDIA_ERR_DECODE].join()",
            "4,3,3",
        ),
        (
            "(a => { a.autoplay = true; a.defaultMuted = true; a.crossOrigin = 'what'; a.preload = 'none'; a.loop = !a.loop; return a.outerHTML; })(document.createElement('audio'))",
            "<audio autoplay=\"\" muted=\"\" crossorigin=\"what\" preload=\"none\" loop=\"\"></audio>",
        ),
        (
            "(a => { a.volume = 0.5; a.muted = true; return [a.volume, a.muted, a.hasAttribute('muted')].join(); })(new Audio())",
            "0.5,true,false",
        ),
        ("new Audio().volume = 2", "!IndexSizeError"),
        (
            "(a => { a.playbackRate = 2; a.defaultPlaybackRate = 0.5; a.preservesPitch = false; return [a.playbackRate, a.defaultPlaybackRate, a.preservesPitch].join(); })(new Audio())",
            "2,0.5,false",
        ),
        ("new Audio().playbackRate = -1", "!NotSupportedError"),
        ("new Audio().playbackRate = NaN", "!TypeError"),
        (
            "(a => { a.controls = true; a.controlsList = 'nodownload what'; a.controlsList.add('noplaybackrate'); return a.outerHTML; })(new Audio())",
            "<audio preload=\"auto\" controls=\"\" controlslist=\"nodownload what noplaybackrate\"></audio>",
        ),
        (
            "(l => [l === l, l.supports('NoDownload'), l.supports('nofullscreen'), l.supports('noplaybackrate'), l.supports('noremoteplayback'), l.supports('what')].join())(new Audio().controlsList)",
            "true,true,true,true,true,false",
        ),
        ("new Audio().volume = NaN", "!TypeError"),
        ("new Audio().currentTime = Infinity", "!TypeError"),
        ("new Audio().fastSeek(NaN)", "!TypeError"),
        ("new Audio().fastSeek()", "!TypeError"),
        ("new Audio().fastSeek(1)", "undefined"),
        ("new Audio().canPlayType('audio/mpeg')", "probably"),
        (
            "(a => [a.duration, a.buffered.length, a.buffered === a.buffered, a.error, a.seekable].join())(new Audio())",
            "NaN,0,false,,[object TimeRanges]",
        ),
        ("new Audio().buffered.start(0)", "!IndexSizeError"),
        (
            "(v => { v.width = 160; v.height = 90; v.playsInline = true; return v.outerHTML; })(document.createElement('video'))",
            "<video width=\"160\" height=\"90\" playsinline=\"\"></video>",
        ),
        (
            "(v => [v.width, v.height, v.videoWidth, v.videoHeight, v.playsInline].join())(document.createElement('video'))",
            "0,0,0,0,false",
        ),
        ("new HTMLVideoElement()", "!TypeError"),
        (
            "Object.getPrototypeOf(HTMLVideoElement) === HTMLMediaElement",
            "true",
        ),
    ] {
        assert_eq!(page.value(expression), expected, "{expression}");
    }
}

/// The player is asked for once script is done, after the promises'
/// reactions queued before; its events and promises come in tasks.
#[test]
fn from_src_to_playing() {
    let (mut page, sink) = page();
    page.exec(
        "var a = watch(new Audio());
         Promise.resolve().then(() => log.push('before ' + a.networkState));
         a.src = 'a.wav';
         Promise.resolve().then(() => log.push('after ' + a.networkState));
         played(a.play(), 'first');
         log.push(a.paused);",
    );
    {
        let loads = sink.0.borrow();
        let [(load, origin)] = &loads[..] else {
            panic!("{loads:?}");
        };
        assert_eq!(load.url, "https://example.test/dir/a.wav");
        assert_eq!(load.preload, MediaPreload::Auto);
        assert_eq!(
            origin.document_url.as_deref(),
            Some("https://example.test/dir/page.html")
        );
    }
    assert_eq!(log(&mut page), "false,before 3,after 2,play,loadstart");
    all_there(&mut page, &sink);
    assert_eq!(log(&mut page), "canplay,playing,first plays");
    // At once: still in a task.
    page.exec("played(a.play(), 'second'); log.push('called');");
    assert_eq!(log(&mut page), "called,second plays");
    assert_eq!(
        page.value("[a.readyState, a.duration, a.buffered.end(0)].join()"),
        "4,4,4"
    );
}

/// Script reads how large a video's pictures are, whatever size it asks for itself.
#[test]
fn how_large_a_video_is() {
    let (mut page, sink) = page();
    page.exec(
        "var v = document.createElement('video');
         v.width = 100;
         v.onresize = () => log.push([v.videoWidth, v.videoHeight, v.readyState].join('x'));
         v.src = 'a.mp4';",
    );
    let load = sink.0.borrow().last().unwrap().0.clone();
    for event in [
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: Some(gfx::Size::new(320, 240)),
            has_sound: true,
        },
        MediaPlayerEvent::Resized(gfx::Size::new(200, 150)),
    ] {
        page.engine.dom_mut().mutate(|cx| {
            let element = cx.node_by_id(load.element).expect("the element");
            cx.media_player_event(element, load.player, &event);
        });
        page.engine.run_all_due_tasks();
    }
    assert_eq!(page.value("log.join()"), "320x240x1,200x150x1");
    assert_eq!(page.value("[v.width, v.height].join()"), "100,0");
}

/// A page that pauses its videos itself as it is hidden, and plays those again that did,
/// finds them playing; and is told why one it is about to play doesn't.
#[test]
fn a_silent_video_while_the_page_is_hidden() {
    let (mut page, sink) = page();
    page.exec(
        "var v = watch(document.body.appendChild(document.createElement('video')));
         v.muted = true;
         v.src = 'a.mp4';
         v.play().catch(() => {});
         document.onvisibilitychange = () => log.push([document.visibilityState, v.paused].join(' '));",
    );
    all_there(&mut page, &sink);
    log(&mut page);
    page.engine.set_page_visible(false);
    assert_eq!(log(&mut page), "hidden false,pause");
    assert_eq!(page.value("v.paused"), "true");
    page.engine.set_page_visible(true);
    assert_eq!(log(&mut page), "visible true,play,playing");

    page.exec(
        "v.load();
         v.play().catch(e => log.push(e.name + ': ' + e.message));",
    );
    page.engine.set_page_visible(false);
    log(&mut page);
    all_there(&mut page, &sink);
    assert_eq!(
        log(&mut page),
        "pause,AbortError: The play() request was interrupted because video-only background \
         media was paused to save power. https://goo.gl/LdLk22,canplay"
    );
}

/// `load()` settles what waits before it returns: the reactions come
/// before what is chosen to load next.
#[test]
fn load_settles_what_waits() {
    let (mut page, sink) = page();
    page.exec("var a = watch(new Audio('a.wav')); played(a.play(), 'first');");
    page.exec(
        "a.load();
         Promise.resolve().then(() => log.push('then ' + a.networkState));
         log.push(a.paused);",
    );
    assert_eq!(sink.0.borrow().len(), 2);
    assert_eq!(
        log(&mut page),
        "true,first AbortError,then 2,emptied,loadstart"
    );
    // What was to resolve does.
    page.exec("played(a.play(), 'second');");
    all_there(&mut page, &sink);
    page.exec("a.load(); log.push('loads');");
    let events = log(&mut page);
    assert!(events.starts_with("loads,second plays,"), "{events}");
}

/// Before the user has acted on the page, `play()` is refused, with where to
/// read of it.
#[test]
fn play_before_the_user_acts() {
    let (mut page, _) = page();
    page.engine.dom_mut().set_autoplay_without_gesture(false);
    page.exec("new Audio('a.wav').play().catch(e => log.push(e.name, e.message));");
    assert_eq!(
        log(&mut page),
        "NotAllowedError,play() failed because the user didn't interact with the document \
         first. https://goo.gl/xX8pDD"
    );
}

/// A `play()` that can't succeed says so at once, as a rejection.
#[test]
fn play_of_what_failed() {
    let (mut page, _) = page();
    page.exec("var a = new Audio(''); played(a.play(), 'first');");
    assert_eq!(log(&mut page), "first NotSupportedError");
    page.exec("a.play().catch(e => log.push(e.message, a.error.code, a.error.message));");
    assert_eq!(
        log(&mut page),
        "The element has no supported sources.,4,MEDIA_ELEMENT_ERROR: Empty src attribute"
    );
}

/// However an element is made: by the parser, a clone, out of a template.
#[test]
fn however_it_is_made() {
    let (mut page, sink) = page();
    let mut loaded = |script: &str| {
        page.exec(script);
        let loads = sink.0.borrow_mut().drain(..).collect::<Vec<_>>();
        loads
            .into_iter()
            .map(|(load, _)| load.url.rsplit('/').next().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        loaded(
            "document.body.innerHTML = '<audio src=a.wav></audio><p><audio><source src=b.wav type=audio/none><source src=c.wav></audio>';"
        ),
        ["a.wav", "c.wav"]
    );
    assert_eq!(
        loaded("var clones = [...document.querySelectorAll('audio')].map(a => a.cloneNode(true));"),
        ["a.wav", "c.wav"]
    );
    assert_eq!(
        loaded(
            "var t = document.createElement('template');
             t.innerHTML = '<audio><source src=d.wav></audio>';"
        ),
        [""; 0]
    );
    assert_eq!(
        loaded("document.body.append(t.content.cloneNode(true));"),
        ["d.wav"]
    );
    assert_eq!(loaded("document.body.append(t.content);"), ["d.wav"]);
    // Loaded where it is; not again as it is moved in its document.
    assert_eq!(
        loaded("document.body.prepend(document.body.lastChild);"),
        [""; 0]
    );
}

// --- requestVideoFrameCallback() ------------------------------------------------------

/// The `number`th picture, of 6 by 4 pixels that are twice as wide as they are high.
fn picture(number: u32, seen_from: Option<Instant>) -> Option<VideoPicture> {
    Some(VideoPicture {
        image: gfx::ImageData::decoded(gfx::Size::new(6, 4), vec![255; 96]),
        size: gfx::Size::new(12, 4),
        origin_clean: true,
        number,
        time: f64::from(number) / 8.0,
        seen_from,
        decoding: Duration::from_micros(12_345),
    })
}

/// The `at`th player asked for told of `events`.
fn tell(page: &mut Page, sink: &Sink, at: usize, events: &[MediaPlayerEvent]) {
    let load = sink.0.borrow()[at].0.clone();
    page.engine.dom_mut().mutate(|cx| {
        let element = cx.node_by_id(load.element).expect("the element");
        for event in events {
            cx.media_player_event(element, load.player, event);
        }
    });
}

const METADATA: MediaPlayerEvent = MediaPlayerEvent::Metadata {
    duration: 4.0,
    video: Some(gfx::Size::new(12, 4)),
    has_sound: true,
};

/// Whether a frame was wanted, and what the callbacks logged that ran in it.
fn frame(page: &mut Page) -> (bool, String) {
    let wanted = page.engine.has_animation_frames();
    page.engine.run_animation_frames(Instant::now());
    (wanted, page.value("log.splice(0).join()"))
}

#[test]
fn a_callback_is_told_of_each_picture() {
    use MediaReadyState::{CurrentData, EnoughData};
    let (mut page, sink) = page();
    page.exec(
        "var v = document.createElement('video');
         v.src = 'a.mp4';
         var last;
         function ask(name) {
           return v.requestVideoFrameCallback((...told) => {
             last = told;
             log.push(name + told[1].presentedFrames);
           });
         }",
    );
    let nothing = |wanted: bool| (wanted, String::new());
    let told = |what: &str| (true, what.to_owned());
    assert_eq!(page.value("ask('a')"), "1");
    page.engine.perform_microtask_checkpoint();
    assert_eq!(frame(&mut page), nothing(false), "there is no file yet");
    *sink.1.borrow_mut() = picture(1, None);
    tell(&mut page, &sink, 0, &[METADATA]);
    assert_eq!(frame(&mut page), nothing(false), "nor a picture");
    let ready = MediaPlayerEvent::Ready;
    tell(&mut page, &sink, 0, &[ready(CurrentData)]);
    assert_eq!(frame(&mut page), told("a1"));
    assert_eq!(
        page.value("[last[0] == last[1].presentationTime, delete last[1].presentationTime]"),
        "true,true"
    );
    assert_eq!(
        page.value("[last[0] == last[1].expectedDisplayTime, delete last[1].expectedDisplayTime]"),
        "true,true"
    );
    assert_eq!(
        page.value("JSON.stringify(last[1])"),
        r#"{"height":4,"mediaTime":0.125,"presentedFrames":1,"processingDuration":0.0123,"width":6}"#
    );

    // It is told of one once, and nobody asks again before there may be another one.
    page.exec("ask('b')");
    assert_eq!(frame(&mut page), nothing(true));
    *sink.1.borrow_mut() = picture(2, None);
    assert_eq!(frame(&mut page), nothing(false));
    tell(&mut page, &sink, 0, &[ready(EnoughData)]);
    assert_eq!(frame(&mut page), told("b2"));
    assert_eq!(frame(&mut page), nothing(false), "none waits");

    // As it plays there may be at any time.
    page.exec("ask('c'); v.play()");
    for _ in 0..3 {
        assert_eq!(frame(&mut page), nothing(true));
    }
    *sink.1.borrow_mut() = picture(3, None);
    assert_eq!(frame(&mut page), told("c3"));
    assert_eq!(frame(&mut page), nothing(false));
    // But not where its file isn't there.
    page.exec("ask('d')");
    tell(&mut page, &sink, 0, &[ready(CurrentData)]);
    assert_eq!(frame(&mut page), nothing(true));
    assert_eq!(frame(&mut page), nothing(false));
    tell(&mut page, &sink, 0, &[ready(EnoughData)]);
    assert_eq!(frame(&mut page), nothing(true));
    // Or once it is paused, which may be after another one was seen.
    page.exec("v.pause()");
    *sink.1.borrow_mut() = picture(4, None);
    assert_eq!(frame(&mut page), told("d4"));
    page.exec("ask('e'); ask('f')");
    assert_eq!(frame(&mut page), nothing(true));
    assert_eq!(frame(&mut page), nothing(false));

    // Those that wait do so for the next file too, whose pictures are others.
    page.exec("v.src = 'b.mp4'");
    page.engine.perform_microtask_checkpoint();
    assert_eq!(frame(&mut page), nothing(false));
    tell(&mut page, &sink, 1, &[METADATA, ready(EnoughData)]);
    assert_eq!(frame(&mut page), told("e4,f4"));

    // One that has only sound has none, and may play for long.
    page.exec("ask('g'); v.src = 'c.mp3'; v.play()");
    page.engine.perform_microtask_checkpoint();
    let sound = MediaPlayerEvent::Metadata {
        duration: 4.0,
        video: None,
        has_sound: true,
    };
    *sink.1.borrow_mut() = None;
    tell(&mut page, &sink, 2, &[sound, ready(EnoughData)]);
    assert_eq!(page.value("v.paused"), "false");
    assert_eq!(frame(&mut page), nothing(false));
}

/// One that is seen by now was given to the screen before: the times go up from picture
/// to picture then too.
#[test]
fn when_a_picture_is_seen() {
    let (mut page, sink) = page();
    page.exec("var v = document.createElement('video'); v.src = 'a.mp4'; v.play()");
    page.engine.perform_microtask_checkpoint();
    let ready = MediaPlayerEvent::Ready(MediaReadyState::EnoughData);
    tell(&mut page, &sink, 0, &[METADATA, ready]);
    let start = Instant::now();
    let after = |millis| start + Duration::from_millis(millis);
    for (number, seen_from, expected) in [
        (1, 500, "-500,-500"),
        (2, 1_000, "0,0"),
        (3, 1_500, "500,0"),
    ] {
        page.exec(
            "v.requestVideoFrameCallback((now, metadata) => {
               for (const time of [metadata.expectedDisplayTime, metadata.presentationTime]) {
                 log.push(Math.round((time - now) / 10) * 10 || 0);
               }
             });",
        );
        *sink.1.borrow_mut() = picture(number, Some(after(seen_from)));
        page.engine.run_animation_frames(after(1_000));
        assert_eq!(page.value("log.splice(0).join()"), expected, "{number}");
    }
}

/// What callbacks ask for waits for the next picture, and what they cancel isn't
/// called; what they throw is told, and the others go on.
#[test]
fn what_callbacks_do() {
    let (mut page, sink) = page();
    page.exec(
        "var v = document.createElement('video');
         v.src = 'a.mp4';
         onerror = message => { log.push(message); return true };
         var time, ids = [
           v.requestVideoFrameCallback(now => {
             time = now;
             log.push('first');
             v.cancelVideoFrameCallback(2);
             ids.push(v.requestVideoFrameCallback(() => log.push('later')));
             Promise.resolve().then(() => log.push('microtask'));
           }),
           v.requestVideoFrameCallback(() => log.push('canceled')),
           v.requestVideoFrameCallback(() => { throw new Error('thrown') }),
           v.requestVideoFrameCallback(function () {
             'use strict';
             log.push(String(this));
           }),
           document.createElement('video').requestVideoFrameCallback(() => {}),
         ];
         requestAnimationFrame(now => log.push(now === time));",
    );
    page.engine.perform_microtask_checkpoint();
    let ready = MediaPlayerEvent::Ready(MediaReadyState::EnoughData);
    *sink.1.borrow_mut() = picture(1, None);
    tell(&mut page, &sink, 0, &[METADATA, ready]);
    let first = "first,microtask,Uncaught Error: thrown,undefined,true";
    assert_eq!(frame(&mut page), (true, first.to_owned()));
    assert_eq!(page.value("ids.join()"), "1,2,3,4,1,5");
    page.exec("v.play()");
    *sink.1.borrow_mut() = picture(2, None);
    assert_eq!(frame(&mut page), (true, "later".to_owned()));
    assert_eq!(page.value("v.requestVideoFrameCallback(1)"), "!TypeError");
}

/// The videos of all documents come before the animation frames of any.
#[test]
fn callbacks_come_before_animation_frames() {
    let (mut page, sink) = page();
    page.exec(
        "var frame = document.body.appendChild(document.createElement('iframe'));
         for (const [name, w] of [['page', window], ['frame', frame.contentWindow]]) {
           const video = w.document.createElement('video');
           video.src = 'https://example.test/a.mp4';
           video.requestVideoFrameCallback(() => log.push(`${name}'s video`));
           w.requestAnimationFrame(() => log.push(name));
         }",
    );
    page.engine.perform_microtask_checkpoint();
    *sink.1.borrow_mut() = picture(1, None);
    let ready = MediaPlayerEvent::Ready(MediaReadyState::EnoughData);
    for at in 0..2 {
        tell(&mut page, &sink, at, &[METADATA, ready.clone()]);
    }
    let log = "page's video,frame's video,page,frame";
    assert_eq!(frame(&mut page), (true, log.to_owned()));
}

#[test]
fn how_many_pictures_there_were() {
    let (mut page, sink) = page();
    page.exec(
        "while (performance.now() < 1);
         var v = document.createElement('video');
         var before = performance.now();
         var first = v.getVideoPlaybackQuality();
         var after = performance.now();
         function counts(q) {
           return [q.totalVideoFrames, q.droppedVideoFrames, q.corruptedVideoFrames];
         }",
    );
    assert_eq!(
        page.value("[first, before <= first.creationTime, first.creationTime <= after]"),
        "[object VideoPlaybackQuality],true,true"
    );
    assert_eq!(page.value("counts(first)"), "0,0,0", "there is no file yet");
    page.exec("v.src = 'a.mp4'");
    page.engine.perform_microtask_checkpoint();
    *sink.1.borrow_mut() = picture(7, None);
    assert_eq!(page.value("counts(v.getVideoPlaybackQuality())"), "7,2,0");
    assert_eq!(page.value("counts(first)"), "0,0,0", "as it was then");
    assert_eq!(
        page.value(
            "document.implementation.createHTMLDocument('').createElement('video')
               .getVideoPlaybackQuality().creationTime"
        ),
        "0"
    );
}
