//! `MediaSource`, `SourceBuffer` and `SourceBufferList` from script, and the media element
//! that plays one: what the members throw, what is done in which task, which events come of
//! it, and what is asked of the host for it.
//!
//! What is appended is a text here: each letter is a bit that is taken apart by itself.
//! `i` says what there is, a digit is the second from then on, `[` and `]` are the start
//! and the end of a "media segment", `>` moves what follows by a second, and `!` is broken.

use std::cell::RefCell;
use std::rc::Rc;

use dom::{
    AppendMode, MediaLoad, MediaPlayerEvent, MediaPlayerSource, MediaPlayerSourceBuffer,
    MediaPreload, ParseStatus,
};
use dom_api::{FetchOrigin, FrameId, LoadSink, ScriptEngine};

use crate::history::Page;

/// The players' host: what it was asked for, and of what is there.
#[derive(Default)]
struct Host {
    loads: Vec<MediaLoad>,
    /// It makes no player.
    refuses: bool,
    log: Vec<String>,
    duration: f64,
    /// So many it takes.
    room: usize,
    buffers: Vec<Vec<f64>>,
    /// How many letters may come at once, if not any number.
    most: Option<usize>,
}

type Shared = Rc<RefCell<Host>>;

#[derive(Clone)]
struct Sink(Shared);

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
        _: &FetchOrigin,
    ) -> Option<Box<dyn dom::MediaPlayer>> {
        let mut host = self.0.borrow_mut();
        host.loads.push(load.clone());
        host.duration = f64::NAN;
        (!host.refuses).then(|| Box::new(Player(load.of_source, self.0.clone())) as Box<_>)
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

struct Player(bool, Shared);

impl dom::MediaPlayer for Player {
    fn play(&self) {}
    fn pause(&self) {}
    fn set_volume(&self, _: f64) {}
    fn set_playback_rate(&self, _: f64, _: bool) {}
    fn set_loop(&self, _: bool) {}
    fn set_preload(&self, _: MediaPreload) {}
    fn seek(&self, to: f64) {
        self.1.borrow_mut().log.push(format!("seek {to}"));
    }
    fn position(&self) -> f64 {
        3.0
    }
    fn seekable(&self) -> Option<(f64, f64)> {
        Some((0.0, 100.0))
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        Vec::new()
    }
    fn take_progress(&self) -> bool {
        false
    }
    fn picture(&self) -> Option<dom::VideoPicture> {
        None
    }
    fn quality(&self) -> dom::PlaybackQuality {
        dom::PlaybackQuality::default()
    }
    fn source(&self) -> Option<Box<dyn MediaPlayerSource>> {
        self.0.then(|| Box::new(Source(self.1.clone())) as Box<_>)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.1.borrow_mut().log.push("player gone".into());
    }
}

struct Source(Shared);

impl Source {
    fn log(&self, what: String) {
        self.0.borrow_mut().log.push(what);
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.log("source gone".into());
    }
}

impl MediaPlayerSource for Source {
    fn add_buffer(&self, essence: &str, codecs: &str) -> Option<Box<dyn MediaPlayerSourceBuffer>> {
        self.log(format!("add {essence} {codecs}"));
        let host = &mut *self.0.borrow_mut();
        if host.buffers.len() == host.room {
            return None;
        }
        host.buffers.push(Vec::new());
        Some(Box::new(Buffer {
            host: self.0.clone(),
            index: host.buffers.len() - 1,
            text: String::new(),
            is_known: false,
            is_in_segment: false,
            offset: 0.0,
        }))
    }
    fn duration(&self) -> f64 {
        self.0.borrow().duration
    }
    fn set_duration(&self, duration: f64) -> bool {
        self.log(format!("duration {duration}"));
        let host = &mut *self.0.borrow_mut();
        let has_later = host.buffers.iter().flatten().any(|from| *from > duration);
        if !has_later {
            host.duration = duration;
        }
        !has_later
    }
    fn set_live_seekable_range(&self, range: Option<(f64, f64)>) {
        self.log(format!("live {range:?}"));
    }
    fn end_of_stream(&self) {
        self.log("end".into());
        let host = &mut *self.0.borrow_mut();
        let ends = host.buffers.iter().flatten().map(|from| from + 1.0);
        host.duration = ends.fold(0.0, f64::max);
    }
    fn reopen(&self) {
        self.log("reopen".into());
    }
}

struct Buffer {
    host: Shared,
    index: usize,
    text: String,
    is_known: bool,
    is_in_segment: bool,
    offset: f64,
}

impl Buffer {
    fn log(&self, what: String) {
        let what = format!("{}: {what}", self.index);
        self.host.borrow_mut().log.push(what);
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.log("gone".into());
        self.host.borrow_mut().buffers[self.index].clear();
    }
}

impl MediaPlayerSourceBuffer for Buffer {
    fn push(&mut self, data: Vec<u8>) {
        self.text += &String::from_utf8(data).unwrap();
    }
    fn parse(&mut self) -> ParseStatus {
        if self.text.is_empty() {
            return ParseStatus::Done;
        }
        let next = self.text.remove(0);
        self.log(next.into());
        let host = &mut *self.host.borrow_mut();
        match next {
            'i' => {
                self.is_known = true;
                if host.duration.is_nan() {
                    host.duration = 4.0;
                }
            }
            '[' => self.is_in_segment = true,
            ']' => self.is_in_segment = false,
            '>' => self.offset += 1.0,
            '!' => return ParseStatus::Failed,
            digit => {
                let from = f64::from(digit.to_digit(10).unwrap()) + self.offset;
                host.duration = host.duration.max(from + 1.0);
                host.buffers[self.index].push(from);
            }
        }
        if self.text.is_empty() {
            ParseStatus::Done
        } else {
            ParseStatus::HasMore
        }
    }
    fn reset(&mut self) {
        self.log(format!("reset with '{}'", self.text));
        self.text.clear();
        self.is_in_segment = false;
    }
    fn change_type(&mut self, essence: &str, codecs: &str) {
        self.log(format!("now {essence} {codecs}"));
        self.is_in_segment = false;
    }
    fn is_known(&self) -> bool {
        self.is_known
    }
    fn is_in_segment(&self) -> bool {
        self.is_in_segment
    }
    fn remove(&mut self, from: f64, to: f64) {
        self.log(format!("remove {from} {to}"));
        let there = &mut self.host.borrow_mut().buffers[self.index];
        there.retain(|at| !(from..to).contains(at));
    }
    fn make_room(&mut self, bytes: usize, now: f64) -> bool {
        let Some(most) = self.host.borrow().most else {
            return true;
        };
        self.log(format!("room for {bytes} at {now}"));
        bytes <= most
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        let there = &self.host.borrow().buffers[self.index];
        there.iter().map(|from| (*from, from + 1.0)).collect()
    }
    fn set_mode(&mut self, mode: AppendMode) {
        self.log(format!("{mode:?}"));
    }
    fn timestamp_offset(&self) -> f64 {
        self.offset
    }
    fn set_timestamp_offset(&mut self, offset: f64) {
        self.log(format!("offset {offset}"));
        self.offset = offset;
    }
    fn set_append_window(&mut self, start: f64, end: f64) {
        self.log(format!("window {start} {end}"));
    }
}

const MP4: &str = "'video/mp4; codecs=\"avc1.42E01E\"'";

fn page() -> (Page, Shared) {
    let mut page = Page::new("https://example.test/dir/page.html");
    let host = Shared::default();
    host.borrow_mut().room = 2;
    page.engine.set_load_sink(Box::new(Sink(host.clone())));
    // As its host has them, whatever this process has.
    let both = dom::MediaDecoders {
        aac: true,
        h264: true,
    };
    let dom = page.engine.dom_mut();
    dom.set_media_decoders(Box::new(move || both));
    page.exec(
        "var log = [];
         function watch(target, name, types) {
           for (const type of types.split(' ')) {
             target.addEventListener(type, e => {
               log.push(name + ' ' + type);
               if (e.target !== target || e.bubbles || e.cancelable || !e.isTrusted) {
                 log.push('of another kind');
               }
             });
           }
           return target;
         }
         const BUFFER = 'updatestart update updateend error abort';
         function source() {
           const source = watch(new MediaSource(), 'source', 'sourceopen sourceended sourceclose');
           watch(source.sourceBuffers, 'all', 'addsourcebuffer removesourcebuffer');
           watch(source.activeSourceBuffers, 'active', 'addsourcebuffer removesourcebuffer');
           return source;
         }
         function bytes(text) { return new TextEncoder().encode(text); }
         function ranges(of) {
           return Array.from(of, (_, i) => of.start(i) + '-' + of.end(i)).join(' ');
         }
         function buffered(buffer) {
           const of = buffer.buffered;
           let all = [];
           for (let i = 0; i < of.length; i++) all.push(of.start(i) + '-' + of.end(i));
           return all.join(' ');
         }
         function thrown(f) {
           try { f(); return 'nothing'; } catch (e) { return e.name + ': ' + e.message; }
         }",
    );
    (page, host)
}

/// The same, with `media`, an element that plays `mine`, which is open; and `first`, its
/// buffer.
fn open_page() -> (Page, Shared) {
    let (mut page, host) = page();
    page.exec(
        "var mine = source();
         var media = document.createElement('video');
         watch(media, 'media', 'loadstart durationchange loadedmetadata seeking emptied error');
         media.src = URL.createObjectURL(mine);",
    );
    page.engine.run_all_due_tasks();
    page.exec(&format!(
        "var first = watch(mine.addSourceBuffer({MP4}), 'first', BUFFER);"
    ));
    assert_eq!(
        log(&mut page),
        "media loadstart,source sourceopen,all addsourcebuffer"
    );
    asked(&host);
    (page, host)
}

/// What was logged, as script has done all that it has to.
fn log(page: &mut Page) -> String {
    page.engine.run_all_due_tasks();
    logged(page)
}

fn logged(page: &mut Page) -> String {
    page.value("log.splice(0).join()")
}

fn asked(host: &Shared) -> Vec<String> {
    std::mem::take(&mut host.borrow_mut().log)
}

/// The media's last player says `events`.
fn tell(page: &mut Page, host: &Shared, events: &[MediaPlayerEvent]) {
    let load = host.borrow().loads.last().unwrap().clone();
    page.engine.dom_mut().mutate(|cx| {
        let element = cx.node_by_id(load.element).expect("the element");
        for event in events {
            cx.media_player_event(element, load.player, event);
        }
    });
}

fn metadata(duration: f64) -> MediaPlayerEvent {
    MediaPlayerEvent::Metadata {
        duration,
        video: None,
        has_sound: true,
    }
}

/// `expressions`, each with its value.
fn check(page: &mut Page, expressions: &[(&str, &str)]) {
    for (expression, expected) in expressions {
        assert_eq!(page.value(expression), *expected, "{expression}");
    }
}

#[test]
fn one_that_nothing_plays() {
    let (mut page, host) = page();
    page.exec("var mine = source();");
    let add = format!("mine.addSourceBuffer({MP4})");
    let not_open = "InvalidStateError: The MediaSource's readyState is not 'open'.";
    check(
        &mut page,
        &[
            ("[mine.readyState, mine.duration].join()", "closed,NaN"),
            (
                "[mine.sourceBuffers, mine.activeSourceBuffers].join()",
                "[object SourceBufferList],[object SourceBufferList]",
            ),
            (
                "[mine.sourceBuffers.length, mine.sourceBuffers[0], mine.activeSourceBuffers.length].join()",
                "0,,0",
            ),
            (
                "mine.sourceBuffers === mine.sourceBuffers && mine.sourceBuffers !== mine.activeSourceBuffers",
                "true",
            ),
            (
                "mine instanceof EventTarget && String(mine)",
                "[object MediaSource]",
            ),
            ("MediaSource()", "!TypeError"),
            ("new SourceBuffer()", "!TypeError"),
            ("new SourceBufferList()", "!TypeError"),
            (
                "thrown(() => mine.addSourceBuffer(''))",
                "TypeError: The type provided is empty",
            ),
            (
                "thrown(() => mine.addSourceBuffer('video/nothing'))",
                "NotSupportedError: The type provided ('video/nothing') is unsupported.",
            ),
            (&format!("thrown(() => {add})"), not_open),
            ("thrown(() => mine.endOfStream())", not_open),
            (
                "thrown(() => mine.endOfStream('what'))",
                "TypeError: The provided value 'what' is not a valid enum value of type EndOfStreamError.",
            ),
            ("thrown(() => { mine.duration = 1; })", not_open),
            (
                "thrown(() => { mine.duration = -1; }).split(':')[0]",
                "TypeError",
            ),
            (
                "thrown(() => { mine.duration = NaN; }).split(':')[0]",
                "TypeError",
            ),
            ("mine.removeSourceBuffer(new EventTarget())", "!TypeError"),
            ("mine.removeSourceBuffer({})", "!TypeError"),
        ],
    );
    assert_eq!(log(&mut page), "");
    assert!(host.borrow().loads.is_empty());
}

#[test]
fn what_can_be_appended() {
    let (mut page, _) = page();
    let supported = |of_type: &str| format!("MediaSource.isTypeSupported({of_type})");
    for (of_type, expected) in [
        (MP4, "true"),
        ("'AUDIO/MP4; codecs=mp4a.40.2'", "true"),
        ("'video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"'", "true"),
        // It says too little, or what can't be played.
        ("'video/mp4'", "false"),
        ("'video/mp4; codecs=what'", "false"),
        ("'audio/wav'", "false"),
        ("''", "false"),
        ("'what'", "false"),
    ] {
        assert_eq!(page.value(&supported(of_type)), expected, "{of_type}");
    }
}

/// A URL stands for what is played by an element that has it then, whatever becomes of the
/// URL after that.
#[test]
fn an_element_plays_what_its_url_stands_for() {
    let (mut page, host) = page();
    page.exec(
        "var mine = source();
         var url = URL.createObjectURL(mine);
         function play(url) {
           const media = document.createElement('video');
           watch(media, 'media', 'loadstart error emptied');
           media.src = url;
           return media;
         }
         var error = media => media.error && media.error.code + media.error.message;",
    );
    check(
        &mut page,
        &[
            (
                "/^blob:https:\\/\\/example.test\\/[-0-9a-f]{36}$/.test(url)",
                "true",
            ),
            ("URL.createObjectURL({})", "!TypeError"),
            ("URL.createObjectURL(new EventTarget())", "!TypeError"),
            (
                "thrown(() => URL.createObjectURL(1))",
                "TypeError: parameter 1 is not of type '(Blob or MediaSource)'.",
            ),
        ],
    );
    page.exec("var one = play(url + '#t=1'); URL.revokeObjectURL(url);");
    assert_eq!(log(&mut page), "media loadstart,source sourceopen");
    check(
        &mut page,
        &[(
            "[mine.readyState, one.networkState, one.currentSrc === url + '#t=1'].join()",
            "open,2,true",
        )],
    );
    assert!(host.borrow().loads[0].of_source);

    // It is nothing's any more.
    page.exec("var other = play(url);");
    assert_eq!(log(&mut page), "media loadstart");
    assert!(!host.borrow().loads[1].of_source);

    // Another may not have it while one does.
    page.exec("url = URL.createObjectURL(mine); other = play(url);");
    assert_eq!(log(&mut page), "media loadstart,media error");
    check(
        &mut page,
        &[
            (
                "error(other)",
                "4MEDIA_ELEMENT_ERROR: Unable to attach MediaSource",
            ),
            ("[mine.readyState, error(one)].join()", "open,"),
        ],
    );
    assert_eq!(host.borrow().loads.len(), 2);

    // Nor the same again, before it is let go of.
    page.exec("other.src = 'a.wav'; one.src = url;");
    assert_eq!(
        log(&mut page),
        "media emptied,active removesourcebuffer,all removesourcebuffer,source sourceclose,media emptied,media loadstart,media loadstart,source sourceopen"
    );
    // Once it isn't played, another may.
    page.exec("one.removeAttribute('src'); one.load(); other.src = url;");
    assert_eq!(
        log(&mut page),
        "active removesourcebuffer,all removesourcebuffer,source sourceclose,media emptied,media emptied,media loadstart,source sourceopen"
    );
    check(&mut page, &[("mine.readyState", "open")]);
}

/// What it was given to play is taken as the element is told, not as it loads: only a
/// `<source>`'s is what the URL stands for then.
#[test]
fn a_url_that_is_revoked_before_it_is_loaded() {
    let (mut page, host) = page();
    page.exec(
        "var mine = source();
         var url = URL.createObjectURL(mine);
         var media = document.createElement('video');
         media.append(document.createElement('source'));
         media.firstChild.src = url;
         URL.revokeObjectURL(url);",
    );
    assert_eq!(log(&mut page), "");
    assert!(
        !host.borrow().loads[0].of_source,
        "the host knows none such"
    );
    // What `src` was before it was another is of no matter.
    page.exec(
        "url = URL.createObjectURL(mine);
         media = document.createElement('video');
         media.src = url;
         media.src = 'a.wav';",
    );
    assert_eq!(log(&mut page), "");
    assert!(!host.borrow().loads[1].of_source);
    check(&mut page, &[("mine.readyState", "closed")]);
}

/// A host that makes no player: it was never open, and may be played by another.
#[test]
fn an_element_without_a_player() {
    let (mut page, host) = page();
    host.borrow_mut().refuses = true;
    page.exec(
        "var mine = source();
         var url = URL.createObjectURL(mine);
         var media = watch(document.createElement('video'), 'media', 'error');
         media.src = url;",
    );
    assert_eq!(log(&mut page), "media error");
    host.borrow_mut().refuses = false;
    page.exec("media = document.createElement('video'); media.src = url;");
    assert_eq!(log(&mut page), "source sourceopen");
}

/// The page's `load` doesn't wait for what the page itself may give only then.
#[test]
fn the_pages_load_doesnt_wait_for_it() {
    let (mut page, host) = page();
    let mut waits = |src: &str| {
        page.exec(&format!(
            "var media = document.createElement('video');
             media.src = {src};"
        ));
        page.engine.run_all_due_tasks();
        let document = host.borrow().loads.last().unwrap().document;
        let waits = page.engine.dom_mut().mutate(|cx| {
            let document = cx.node_by_id(document).expect("the page's");
            cx.load_event_delayed(document)
        });
        page.exec("media.removeAttribute('src'); media.load();");
        page.engine.run_all_due_tasks();
        waits
    };
    assert!(!waits("URL.createObjectURL(new MediaSource())"));
    assert!(waits("'a.wav'"));
}

/// A bit of it in each task, between which others have their turn.
#[test]
fn what_is_appended_is_taken_apart_in_tasks() {
    let (mut page, host) = open_page();
    check(
        &mut page,
        &[
            (
                "[mine.sourceBuffers.length, mine.sourceBuffers[0] === first, mine.sourceBuffers[1], mine.activeSourceBuffers.length].join()",
                "1,true,,0",
            ),
            (
                "[first.updating, first.mode, buffered(first), first.timestampOffset, first.appendWindowStart, first.appendWindowEnd].join()",
                "false,segments,,0,0,Infinity",
            ),
            ("String(first)", "[object SourceBuffer]"),
            ("mine.sourceBuffers[4294967295]", "undefined"),
        ],
    );
    page.exec(&format!(
        "var second = watch(mine.addSourceBuffer({MP4}), 'second', BUFFER);
         second.appendBuffer(bytes('i01'));
         first.appendBuffer(bytes('i2').buffer);
         log.push(first.updating, second.updating, buffered(first));"
    ));
    assert_eq!(asked(&host), ["add video/mp4 avc1.42E01E"]);
    assert_eq!(
        log(&mut page),
        "true,true,,all addsourcebuffer,second updatestart,first updatestart,\
         active addsourcebuffer,active addsourcebuffer,\
         first update,first updateend,second update,second updateend"
    );
    assert_eq!(asked(&host), ["1: i", "0: i", "1: 0", "0: 2", "1: 1"]);
    // In the order in which they were added, not in which it was known what they have.
    check(
        &mut page,
        &[
            (
                "[first.updating, buffered(first), buffered(second), mine.duration].join()",
                "false,2-3,0-1 1-2,4",
            ),
            (
                "[mine.activeSourceBuffers.length, mine.activeSourceBuffers[0] === first, mine.activeSourceBuffers[1] === second].join()",
                "2,true,true",
            ),
        ],
    );
    page.exec("var before = first.buffered; first.appendBuffer(bytes('3'));");
    let is_same = |page: &mut Page| page.value("first.buffered === before");
    assert_eq!(is_same(&mut page), "true");
    log(&mut page);
    assert_eq!(is_same(&mut page), "false");
    // Nothing is something, too.
    page.exec("first.appendBuffer(new Uint8Array()); first.appendBuffer;");
    assert_eq!(
        log(&mut page),
        "first updatestart,first update,first updateend"
    );
    // A third has no room.
    let add = format!("thrown(() => mine.addSourceBuffer({MP4}))");
    check(
        &mut page,
        &[
            (
                &add,
                "QuotaExceededError: This MediaSource has reached the limit of SourceBuffer objects it can handle. No additional SourceBuffer objects may be added.",
            ),
            ("mine.sourceBuffers.length", "2"),
            ("first.appendBuffer('i')", "!TypeError"),
            ("first.appendBuffer(null)", "!TypeError"),
        ],
    );
    assert_eq!(log(&mut page), "");
}

/// Before anything is appended.
#[test]
fn a_buffer_that_is_full() {
    let (mut page, host) = open_page();
    host.borrow_mut().most = Some(3);
    page.exec("first.appendBuffer(bytes('i01'));");
    tell(&mut page, &host, &[metadata(4.0)]);
    log(&mut page);
    page.exec("mine.endOfStream(); media.currentTime = 1.5;");
    log(&mut page);
    assert_eq!(asked(&host)[0], "0: room for 3 at 0");
    page.exec(
        "var full;
         try { first.appendBuffer(bytes('2345')); } catch (e) { full = e; }",
    );
    check(
        &mut page,
        &[
            (
                "String(full)",
                "QuotaExceededError: The SourceBuffer is full, and cannot free space to append additional buffers.",
            ),
            (
                "[full.constructor === QuotaExceededError, full.quota, full.requested].join()",
                "true,,",
            ),
            ("[first.updating, mine.readyState].join()", "false,open"),
        ],
    );
    assert_eq!(asked(&host), ["reopen", "0: room for 4 at 1.5"]);
    assert_eq!(log(&mut page), "source sourceopen");
    page.exec("first.appendBuffer(bytes('2'));");
    assert_eq!(
        log(&mut page),
        "first updatestart,media durationchange,first update,first updateend"
    );
    assert_eq!(asked(&host), ["0: room for 1 at 1.5", "0: 2"]);
}

const REMOVED: &str =
    "InvalidStateError: This SourceBuffer has been removed from the parent media source.";
const BUSY: &str = "InvalidStateError: This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.";

/// All that a `SourceBuffer` can be asked for, by its member.
const ASKED: [(&str, &str); 7] = [
    ("buffered", "() => first.buffered"),
    ("mode", "() => { first.mode = 'sequence'; }"),
    ("timestampOffset", "() => { first.timestampOffset = 1; }"),
    (
        "appendWindowStart",
        "() => { first.appendWindowStart = 1; }",
    ),
    ("appendWindowEnd", "() => { first.appendWindowEnd = 1; }"),
    ("appendBuffer", "() => first.appendBuffer(bytes('i'))"),
    ("remove", "() => first.remove(0, 1)"),
];

/// It isn't played before it is known what it has.
#[test]
fn a_buffer_becomes_active() {
    let (mut page, _host) = open_page();
    page.exec("first.appendBuffer(bytes('['));");
    assert_eq!(
        log(&mut page),
        "first updatestart,first update,first updateend"
    );
    check(&mut page, &[("mine.activeSourceBuffers.length", "0")]);
    page.exec("first.appendBuffer(bytes('i'));");
    assert_eq!(
        log(&mut page),
        "first updatestart,active addsourcebuffer,first update,first updateend"
    );
}

#[test]
fn a_buffer_that_is_busy() {
    let (mut page, host) = open_page();
    page.exec("first.appendBuffer(bytes('i0123'));");
    log(&mut page);
    asked(&host);
    let of_source = "InvalidStateError: The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.";
    for update in ["first.appendBuffer(bytes('4'))", "first.remove(0, 2)"] {
        page.exec(&format!("{update};"));
        for (member, ask) in ASKED {
            let expected = if member == "buffered" {
                "nothing"
            } else {
                BUSY
            };
            let ask = format!("thrown({ask})");
            assert_eq!(page.value(&ask), expected, "{update}, {member}");
        }
        check(
            &mut page,
            &[
                ("thrown(() => mine.endOfStream())", of_source),
                ("thrown(() => { mine.duration = 9; })", of_source),
                ("[first.updating, mine.readyState].join()", "true,open"),
            ],
        );
        assert_eq!(
            log(&mut page),
            "first updatestart,first update,first updateend"
        );
    }
    assert_eq!(asked(&host), ["0: 4", "0: remove 0 2"]);
    check(&mut page, &[("buffered(first)", "2-3 3-4 4-5")]);
}

/// What `abort()` leaves of what is under way: only what is there already.
#[test]
fn a_buffer_that_is_aborted() {
    let (mut page, host) = open_page();
    page.exec(
        "first.appendWindowStart = 1; first.appendWindowEnd = 5;
         first.appendBuffer(bytes('i1['));",
    );
    log(&mut page);
    assert_eq!(
        asked(&host),
        ["0: window 1 inf", "0: window 1 5", "0: i", "0: 1", "0: ["]
    );
    page.exec("first.appendBuffer(bytes('2')); first.abort(); log.push(first.updating);");
    assert_eq!(
        log(&mut page),
        "false,first updatestart,first abort,first updateend"
    );
    assert_eq!(asked(&host), ["0: reset with '2'", "0: window 0 inf"]);
    // It is all as if nothing had been under way; what was set of it stays so.
    page.exec("first.timestampOffset = 2; first.mode = 'sequence'; first.abort();");
    assert_eq!(log(&mut page), "");
    check(
        &mut page,
        &[(
            "[first.appendWindowStart, first.appendWindowEnd, first.timestampOffset, first.mode, buffered(first)].join()",
            "0,Infinity,2,sequence,1-2",
        )],
    );
    // The step that was to come has nothing to do with what is appended next.
    page.exec(
        "first.appendBuffer(bytes('3')); first.abort(); first.appendBuffer(bytes('45'));
         first.onabort = () => log.push(first.updating + ' ' + buffered(first));",
    );
    asked(&host);
    assert_eq!(
        log(&mut page),
        "first updatestart,first abort,true 1-2,first updateend,\
         first updatestart,first update,first updateend"
    );
    assert_eq!(asked(&host), ["0: 4", "0: 5"]);
    // What is removed isn't interrupted.
    page.exec("first.remove(0, 9);");
    let aborting = "thrown(() => first.abort())";
    check(
        &mut page,
        &[(
            aborting,
            "InvalidStateError: Aborting asynchronous remove() operation is disallowed.",
        )],
    );
    log(&mut page);
    page.exec("mine.endOfStream();");
    check(
        &mut page,
        &[(
            aborting,
            "InvalidStateError: The parent media source's readyState is not 'open'.",
        )],
    );
}

/// What is given next is of another type; where it goes stays as it was set.
#[test]
fn a_buffer_of_another_type() {
    let (mut page, host) = open_page();
    let change = |of_type: &str| format!("thrown(() => first.changeType({of_type}))");
    let other = "'VIDEO/MP4; codecs=\"vp09.00.10.08, opus\"'";
    page.exec(
        "first.mode = 'sequence'; first.timestampOffset = 1; first.appendWindowEnd = 9;
         first.appendBuffer(bytes('i['));",
    );
    // While it is updating; and that there is none is said first.
    check(
        &mut page,
        &[
            (&change("''"), "TypeError: The type provided is empty"),
            (&change("'no'"), BUSY),
            (&change(other), BUSY),
        ],
    );
    log(&mut page);
    asked(&host);
    page.exec("mine.endOfStream();");
    log(&mut page);
    asked(&host);
    // Of one that can't be played nothing changes.
    for of_type in ["null", "'video/mp4'", "'video/mp4; codecs=\"vp8\"'"] {
        let said = of_type.trim_matches('\'');
        let expected = format!(
            "NotSupportedError: Changing to the type provided ('{said}') is not supported."
        );
        check(&mut page, &[(&change(of_type), &expected)]);
    }
    check(&mut page, &[("mine.readyState", "ended")]);
    assert_eq!(asked(&host), Vec::<String>::new());

    check(
        &mut page,
        &[(&change(other), "nothing"), ("mine.readyState", "open")],
    );
    assert_eq!(
        asked(&host),
        ["reopen", "0: now video/mp4 vp09.00.10.08, opus"]
    );
    assert_eq!(log(&mut page), "source sourceopen");
    let kept = "[first.mode, first.timestampOffset, first.appendWindowEnd].join()";
    check(&mut page, &[(kept, "sequence,1,9")]);
    // It isn't in the middle of anything.
    page.exec("first.mode = 'segments'; first.appendBuffer(bytes('i2'));");
    assert_eq!(
        log(&mut page),
        "first updatestart,first update,first updateend"
    );
    page.exec("mine.removeSourceBuffer(first);");
    check(&mut page, &[(&change(other), REMOVED)]);
}

#[test]
fn how_what_follows_is_placed() {
    let (mut page, host) = open_page();
    page.exec("first.appendBuffer(bytes('i['));");
    log(&mut page);
    asked(&host);
    check(
        &mut page,
        &[
            (
                "thrown(() => { first.mode = 'sequence'; })",
                "InvalidStateError: The mode may not be set while the SourceBuffer's append state is 'PARSING_MEDIA_SEGMENT'.",
            ),
            (
                "thrown(() => { first.timestampOffset = 1; })",
                "InvalidStateError: The timestamp offset may not be set while the SourceBuffer's append state is 'PARSING_MEDIA_SEGMENT'.",
            ),
            ("[first.mode, first.timestampOffset].join()", "segments,0"),
        ],
    );
    page.exec("first.appendBuffer(bytes(']'));");
    log(&mut page);
    asked(&host);
    check(
        &mut page,
        &[
            ("first.mode = 'what', first.mode", "segments"),
            ("first.mode = 'sequence', first.mode", "sequence"),
            ("first.mode = 'segments', first.mode", "segments"),
            (
                "first.timestampOffset = -1.5, first.timestampOffset",
                "-1.5",
            ),
            ("first.timestampOffset = NaN", "!TypeError"),
            ("first.timestampOffset = Infinity", "!TypeError"),
            ("first.appendWindowStart = 2, first.appendWindowStart", "2"),
            ("first.appendWindowEnd = 3, first.appendWindowEnd", "3"),
            ("first.appendWindowStart = 3", "!TypeError"),
            ("first.appendWindowStart = -0.5", "!TypeError"),
            ("first.appendWindowStart = NaN", "!TypeError"),
            ("first.appendWindowEnd = 2", "!TypeError"),
            ("first.appendWindowEnd = NaN", "!TypeError"),
            (
                "[first.appendWindowStart, first.appendWindowEnd].join()",
                "2,3",
            ),
            ("first.appendWindowStart = 0, first.appendWindowStart", "0"),
            (
                "first.appendWindowEnd = Infinity, first.appendWindowEnd",
                "Infinity",
            ),
        ],
    );
    assert_eq!(
        asked(&host),
        [
            "0: Sequence",
            "0: Segments",
            "0: offset -1.5",
            "0: window 2 inf",
            "0: window 2 3",
            "0: window 0 3",
            "0: window 0 inf"
        ]
    );
    // What is appended may say where the next is to be.
    page.exec("first.appendBuffer(bytes('>'));");
    log(&mut page);
    check(&mut page, &[("first.timestampOffset", "-0.5")]);
}

#[test]
fn what_can_be_removed() {
    let (mut page, host) = open_page();
    // It isn't known how long it is.
    check(&mut page, &[("first.remove(0, 1)", "!TypeError")]);
    page.exec("first.appendBuffer(bytes('i0123'));");
    log(&mut page);
    asked(&host);
    check(
        &mut page,
        &[
            ("first.remove(-1, 1)", "!TypeError"),
            ("first.remove(4.5, 5)", "!TypeError"),
            ("first.remove(1, 1)", "!TypeError"),
            ("first.remove(1, NaN)", "!TypeError"),
            ("first.remove(NaN, 1)", "!TypeError"),
            ("first.remove(1)", "!TypeError"),
        ],
    );
    assert_eq!(log(&mut page), "");
    page.exec("first.remove(4, Infinity);");
    log(&mut page);
    page.exec("first.remove(1, 3); log.push(buffered(first));");
    assert_eq!(
        log(&mut page),
        "0-1 1-2 2-3 3-4,first updatestart,first update,first updateend"
    );
    check(&mut page, &[("buffered(first)", "0-1 3-4")]);
    assert_eq!(asked(&host), ["0: remove 4 inf", "0: remove 1 3"]);
}

/// A buffer that is no more its source's, and one that another has.
#[test]
fn a_buffer_that_is_removed() {
    let (mut page, host) = open_page();
    let not_found =
        "NotFoundError: The SourceBuffer provided is not contained in this MediaSource.";
    page.exec(&format!(
        "var second = watch(mine.addSourceBuffer({MP4}), 'second', BUFFER);
         first.appendBuffer(bytes('i01'));"
    ));
    log(&mut page);
    asked(&host);
    check(
        &mut page,
        &[(
            "thrown(() => new MediaSource().removeSourceBuffer(first))",
            not_found,
        )],
    );
    page.exec(
        "first.mode = 'sequence';
         first.timestampOffset = 1;
         first.appendBuffer(bytes('2'));
         mine.removeSourceBuffer(first);
         log.push(first.updating);",
    );
    assert_eq!(
        log(&mut page),
        "false,first updatestart,first abort,first updateend,active removesourcebuffer,all removesourcebuffer"
    );
    assert_eq!(asked(&host), ["0: Sequence", "0: offset 1", "0: gone"]);
    check(
        &mut page,
        &[
            (
                "[mine.sourceBuffers.length, mine.sourceBuffers[0] === second, mine.activeSourceBuffers.length].join()",
                "1,true,0",
            ),
            ("[first.mode, first.timestampOffset].join()", "sequence,1"),
            ("thrown(() => mine.removeSourceBuffer(first))", not_found),
            ("thrown(() => first.abort())", REMOVED),
        ],
    );
    for (member, ask) in ASKED {
        assert_eq!(page.value(&format!("thrown({ask})")), REMOVED, "{member}");
    }
    // One of which nothing was known; that it goes on removing is told to nobody.
    page.exec("second.remove(0, 1); mine.removeSourceBuffer(second);");
    assert_eq!(log(&mut page), "second updatestart,all removesourcebuffer");
    assert_eq!(asked(&host), ["1: gone"]);
}

/// It is as long as the page says, or as what is there.
#[test]
fn how_long_it_is() {
    // As the page says, though there is nothing.
    let (mut page, _host) = open_page();
    page.exec("mine.duration = 7; log.push(media.duration);");
    assert_eq!(log(&mut page), "7,media durationchange");

    let (mut page, host) = open_page();
    page.exec("log.push(media.duration); first.appendBuffer(bytes('i'));");
    assert_eq!(
        log(&mut page),
        "NaN,first updatestart,active addsourcebuffer,first update,first updateend"
    );
    // Only after it has heard what there is.
    check(
        &mut page,
        &[("[mine.duration, media.duration].join()", "4,NaN")],
    );
    tell(&mut page, &host, &[metadata(4.0)]);
    assert_eq!(log(&mut page), "media durationchange,media loadedmetadata");
    asked(&host);

    page.exec("mine.duration = 9; log.push(media.duration); mine.duration = 9;");
    assert_eq!(log(&mut page), "9,media durationchange");
    assert_eq!(asked(&host), ["duration 9"]);
    // More of it.
    page.exec("first.appendBuffer(bytes('09>')); mine.duration;");
    assert_eq!(
        log(&mut page),
        "first updatestart,media durationchange,first update,first updateend"
    );
    check(
        &mut page,
        &[
            ("[mine.duration, media.duration].join()", "10,10"),
            (
                "thrown(() => { mine.duration = 5; })",
                "InvalidStateError: Setting duration below highest presentation timestamp of any buffered coded frames is disallowed. Instead, first do asynchronous remove(newDuration, oldDuration) on all sourceBuffers, where newDuration < oldDuration.",
            ),
            ("[mine.duration, media.duration].join()", "10,10"),
        ],
    );
    page.exec("first.remove(5, 10);");
    log(&mut page);
    asked(&host);
    // It is played at 3 seconds.
    page.exec("mine.duration = 3;");
    assert_eq!(log(&mut page), "media durationchange");
    page.exec("mine.duration = 2; log.push(media.currentTime);");
    assert_eq!(log(&mut page), "2,media durationchange,media seeking");
    assert_eq!(asked(&host), ["duration 3", "duration 2", "seek 2"]);
    page.exec("mine.duration = Infinity;");
    check(&mut page, &[("media.duration", "Infinity")]);
}

/// Where it can be sent, of one that goes on for ever, is what the page says; and what is
/// there, which its player knows.
#[test]
fn a_range_that_is_live() {
    let (mut page, host) = open_page();
    let not_open = "InvalidStateError: The MediaSource's readyState is not 'open'.";
    check(
        &mut page,
        &[
            (
                "thrown(() => new MediaSource().setLiveSeekableRange(2, 1))",
                not_open,
            ),
            (
                "thrown(() => new MediaSource().clearLiveSeekableRange())",
                not_open,
            ),
            (
                "thrown(() => mine.setLiveSeekableRange(-1, 1))",
                "TypeError: The start value provided (-1) is outside the range [0, 1].",
            ),
            (
                "thrown(() => mine.setLiveSeekableRange(2, 1.5))",
                "TypeError: The start value provided (2) is outside the range [0, 1.5].",
            ),
            ("mine.setLiveSeekableRange(0, Infinity)", "!TypeError"),
            ("mine.setLiveSeekableRange(0)", "!TypeError"),
        ],
    );
    assert_eq!(asked(&host), [""; 0]);
    page.exec("mine.setLiveSeekableRange(0, 0); mine.setLiveSeekableRange(40, 42);");
    assert_eq!(
        asked(&host),
        ["live Some((0.0, 0.0))", "live Some((40.0, 42.0))"]
    );
    // Whatever goes on.
    page.exec(
        "first.appendBuffer(bytes('i'));
         mine.clearLiveSeekableRange();
         mine.setLiveSeekableRange(1, 2);",
    );
    assert_eq!(asked(&host), ["live None", "live Some((1.0, 2.0))"]);
    log(&mut page);
    asked(&host);

    // Another player hears of it, too.
    page.exec("media.src = URL.createObjectURL(mine);");
    log(&mut page);
    let asked = asked(&host);
    assert!(asked.contains(&"live Some((1.0, 2.0))".into()), "{asked:?}");
    // Nor does its end change it.
    page.exec("mine.endOfStream();");
    check(
        &mut page,
        &[
            ("thrown(() => mine.setLiveSeekableRange(1, 2))", not_open),
            ("thrown(() => mine.clearLiveSeekableRange())", not_open),
        ],
    );
}

/// It is known before anything is there.
#[test]
fn where_it_can_be_sent_is_what_its_player_says() {
    let (mut page, _host) = open_page();
    check(
        &mut page,
        &[(
            "[media.readyState, ranges(media.seekable)].join()",
            "0,0-100",
        )],
    );
}

/// There is no more, till there is again.
#[test]
fn the_end_and_after() {
    let (mut page, host) = open_page();
    page.exec("first.appendBuffer(bytes('i01'));");
    tell(&mut page, &host, &[metadata(4.0)]);
    log(&mut page);
    asked(&host);
    let ends = |page: &mut Page| {
        page.exec("mine.endOfStream(); log.push(mine.readyState);");
    };
    ends(&mut page);
    assert_eq!(
        log(&mut page),
        "ended,source sourceended,media durationchange,media seeking"
    );
    assert_eq!(asked(&host), ["end", "seek 2"]);
    let not_open = "InvalidStateError: The MediaSource's readyState is not 'open'.";
    check(
        &mut page,
        &[
            ("[mine.duration, media.duration].join()", "2,2"),
            ("thrown(() => mine.endOfStream())", not_open),
            ("thrown(() => { mine.duration = 9; })", not_open),
            (
                &format!("thrown(() => mine.addSourceBuffer({MP4}))"),
                not_open,
            ),
            // They have nothing to do with what there is.
            (
                "first.appendWindowStart = 0, first.appendWindowEnd = 9, mine.readyState",
                "ended",
            ),
        ],
    );
    asked(&host);
    // Its element isn't at the end any more, either, once there is something after it.
    let is_over = |page: &mut Page| page.value("media.ended");
    tell(&mut page, &host, &[MediaPlayerEvent::Ended]);
    assert_eq!(is_over(&mut page), "true");
    page.exec("first.appendBuffer(bytes('2'));");
    log(&mut page);
    assert_eq!(is_over(&mut page), "false");
    ends(&mut page);
    log(&mut page);
    asked(&host);
    for again in [
        "first.appendBuffer(bytes('1'))",
        "first.remove(0, 1)",
        "first.mode = 'segments'",
        "first.timestampOffset = 0",
    ] {
        page.exec(&format!("{again}; log.push(mine.readyState);"));
        let events = log(&mut page);
        assert!(
            events.starts_with("open,source sourceopen"),
            "{again}: {events}"
        );
        assert_eq!(asked(&host)[0], "reopen", "{again}");
        ends(&mut page);
        log(&mut page);
        asked(&host);
    }
}

/// What the page says of why there is no more, and what is broken, is the element's error.
#[test]
fn what_cant_be_played() {
    let ended = "source sourceended";
    let error = "media.error.code + ' ' + media.error.message";
    for (known, what, events, expected) in [
        (
            true,
            "mine.endOfStream('network')",
            format!("{ended},media error"),
            "2 CHUNK_DEMUXER_ERROR_EOS_STATUS_NETWORK_ERROR",
        ),
        (
            true,
            "mine.endOfStream('decode')",
            format!("{ended},media error"),
            "3 CHUNK_DEMUXER_ERROR_EOS_STATUS_DECODE_ERROR",
        ),
        (
            true,
            "first.appendBuffer(bytes('!1'))",
            format!("first updatestart,first error,first updateend,{ended},media error"),
            "3 CHUNK_DEMUXER_ERROR_APPEND_FAILED",
        ),
        // It has come to nothing then: nobody plays it any more.
        (
            false,
            "mine.endOfStream('decode')",
            format!("{ended},all removesourcebuffer,source sourceclose,media error"),
            "4 CHUNK_DEMUXER_ERROR_EOS_STATUS_DECODE_ERROR",
        ),
    ] {
        let (mut page, host) = open_page();
        if known {
            page.exec("first.appendBuffer(bytes('i0'));");
            log(&mut page);
            tell(&mut page, &host, &[metadata(4.0)]);
            log(&mut page);
        }
        asked(&host);
        page.exec(&format!("{what}; log.push(media.error);"));
        let told = log(&mut page);
        let told = told.strip_prefix(',').expect("not at once");
        if known {
            assert_eq!(told, events, "{what}");
        } else {
            // It closes in the order that the standard has it.
            assert_eq!(
                told,
                "source sourceended,active removesourcebuffer,all removesourcebuffer,source sourceclose,media error",
                "{what}"
            );
        }
        let state = if known { "ended" } else { "closed" };
        check(&mut page, &[(error, expected), ("mine.readyState", state)]);
        if known {
            // Nothing is of any use now.
            check(
                &mut page,
                &[(
                    "thrown(() => first.appendBuffer(bytes('1')))",
                    "InvalidStateError: The HTMLMediaElement.error attribute is not null.",
                )],
            );
            if what.contains('!') {
                assert_eq!(asked(&host), ["0: !", "0: reset with '1'"]);
            }
        }
        // The player says it, too, as it can't read on.
        let broken = dom::MediaFailure {
            network: false,
            message: "PIPELINE_ERROR_DECODE".into(),
            opaque: false,
        };
        tell(&mut page, &host, &[MediaPlayerEvent::Failed(broken)]);
        assert_eq!(log(&mut page), "", "{what}");
        check(&mut page, &[(error, expected)]);
    }
}

/// Before its element hears of it, that has something else to play.
#[test]
fn an_error_that_comes_too_late() {
    let (mut page, host) = open_page();
    page.exec("first.appendBuffer(bytes('i0'));");
    log(&mut page);
    tell(&mut page, &host, &[metadata(4.0)]);
    log(&mut page);
    page.exec("mine.endOfStream('decode'); media.src = 'a.wav';");
    assert_eq!(
        log(&mut page),
        "source sourceended,active removesourcebuffer,all removesourcebuffer,\
         source sourceclose,media emptied,media loadstart"
    );
    check(&mut page, &[("media.error", "null")]);
    assert!(!host.borrow().loads.last().unwrap().of_source);
}

/// Of a frame that is taken off the page nobody hears any more, not even who holds it.
#[test]
fn a_source_of_a_frame_that_goes() {
    let (mut page, host) = page();
    page.exec(
        "var frame = document.body.appendChild(document.createElement('iframe'));
         var w = frame.contentWindow;
         var theirs = watch(new w.MediaSource(), 'theirs', 'sourceopen sourceclose');
         watch(theirs.sourceBuffers, 'all', 'addsourcebuffer removesourcebuffer');
         var film = w.document.createElement('video');
         film.src = w.URL.createObjectURL(theirs);",
    );
    assert_eq!(log(&mut page), "theirs sourceopen");
    page.exec(&format!(
        "var buffer = watch(theirs.addSourceBuffer({MP4}), 'buffer', BUFFER);
         buffer.appendBuffer(bytes('i0'));"
    ));
    assert_eq!(
        log(&mut page),
        "all addsourcebuffer,buffer updatestart,buffer update,buffer updateend"
    );
    page.exec("buffer.appendBuffer(bytes('1')); frame.remove();");
    assert_eq!(log(&mut page), "");
    check(&mut page, &[("theirs.readyState", "closed")]);
    let gone = asked(&host);
    for what in ["player gone", "source gone", "0: gone"] {
        assert!(gone.iter().any(|one| one == what), "{gone:?}");
    }
}

/// What is left as its element plays something else.
#[test]
fn a_source_that_is_let_go_of() {
    let (mut page, host) = open_page();
    page.exec(&format!(
        "var second = watch(mine.addSourceBuffer({MP4}), 'second', BUFFER);
         first.appendBuffer(bytes('i0'));"
    ));
    log(&mut page);
    page.exec("first.appendBuffer(bytes('1')); second.appendBuffer(bytes('i')); second.abort();");
    log(&mut page);
    asked(&host);
    page.exec("second.appendBuffer(bytes('i')); first.remove(0, 1);");
    page.exec("media.src = 'a.wav'; log.push(mine.readyState);");
    assert_eq!(logged(&mut page), "closed");
    assert_eq!(
        asked(&host),
        ["player gone", "0: gone", "1: gone", "source gone"]
    );
    assert_eq!(
        log(&mut page),
        "second updatestart,first updatestart,active removesourcebuffer,\
         second abort,second updateend,all removesourcebuffer,source sourceclose,\
         media emptied,media loadstart"
    );
    check(
        &mut page,
        &[
            (
                "[mine.sourceBuffers.length, mine.activeSourceBuffers.length, mine.duration, first.updating, second.updating].join()",
                "0,0,NaN,false,false",
            ),
            ("thrown(() => first.appendBuffer(bytes('1')))", REMOVED),
        ],
    );
    // It is as new for whoever plays it next.
    page.exec(
        "var other = document.createElement('video');
         other.src = URL.createObjectURL(mine);",
    );
    assert_eq!(log(&mut page), "source sourceopen");
    check(
        &mut page,
        &[("[mine.readyState, mine.duration].join()", "open,NaN")],
    );
}

/// A frame that goes takes what it has with it, and nobody is told.
#[test]
fn a_source_of_a_document_that_goes() {
    let (mut page, host) = open_page();
    page.exec("first.appendBuffer(bytes('i01'));");
    log(&mut page);
    page.exec("first.appendBuffer(bytes('2'));");
    asked(&host);
    let top = page.engine.top_frame();
    page.engine
        .create_window(top, "https://example.test/other", std::time::Instant::now())
        .expect("a window");
    page.engine.run_all_due_tasks();
    let mut gone = asked(&host);
    gone.sort_unstable();
    assert_eq!(gone, ["0: gone", "player gone", "source gone"]);
}
