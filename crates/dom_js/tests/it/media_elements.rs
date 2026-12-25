//! `HTMLAudioElement` and `HTMLVideoElement` from script: `Audio()`, the interfaces and their
//! constants, the members reflected, what it loads asked of the load sink
//! once script is done, `play()`'s promise settled in a task or by `load()`
//! before it returns, and its events' order beside the microtasks'.

use std::cell::RefCell;
use std::rc::Rc;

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
