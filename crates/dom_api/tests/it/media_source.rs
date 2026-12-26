//! What a page gives piece by piece, as its host runs it: `MediaSource`'s members through
//! their typed paths, its URL loaded by an element whose player its document's frame's
//! sink makes, and the tasks and timers its events come in. What the members throw is told
//! in `dom_js`'s tests, where there are buffers to append.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dom::{
    AppendMode, MediaPlayerEvent, MediaPlayerSource, MediaPlayerSourceBuffer, MediaReadyState,
    ObjectRef, ObjectRoot, ParseStatus,
};
use dom_api::{ApiError, DomException, ExceptionName, MemberKind};

use crate::media::{Page, media_page, with_decoders};
use crate::{Arg, Ret, This, call_on};

/// The host's side of what one `MediaSource` is given: where what was appended is, one
/// second for each byte, and how long it says it is.
#[derive(Clone, Default)]
pub(crate) struct Given(Rc<GivenData>);

#[derive(Default)]
struct GivenData {
    seconds: RefCell<Vec<u8>>,
    duration: Cell<f64>,
    is_over: Cell<bool>,
}

impl MediaPlayerSource for Given {
    fn add_buffer(&self, _: &str, _: &str) -> Option<Box<dyn MediaPlayerSourceBuffer>> {
        Some(Box::new(Buffer(self.clone(), Vec::new(), 0.0)))
    }
    fn duration(&self) -> f64 {
        self.0.duration.get()
    }
    fn set_duration(&self, duration: f64) -> bool {
        self.0.duration.set(duration);
        true
    }
    fn set_live_seekable_range(&self, range: Option<(f64, f64)>) {
        let (start, end) = range.unwrap_or_default();
        self.0.duration.set(end - start);
    }
    fn end_of_stream(&self) {
        self.0.is_over.set(true);
    }
    fn reopen(&self) {
        self.0.is_over.set(false);
    }
}

struct Buffer(Given, Vec<u8>, f64);

impl MediaPlayerSourceBuffer for Buffer {
    fn push(&mut self, mut data: Vec<u8>) {
        self.1.append(&mut data);
    }
    fn parse(&mut self) -> ParseStatus {
        self.0.0.seconds.borrow_mut().append(&mut self.1);
        ParseStatus::Done
    }
    fn reset(&mut self) {}
    fn change_type(&mut self, essence: &str, _: &str) {
        self.0.0.duration.set(essence.len() as f64);
    }
    fn is_known(&self) -> bool {
        !self.0.0.seconds.borrow().is_empty()
    }
    fn is_in_segment(&self) -> bool {
        false
    }
    fn remove(&mut self, _: f64, _: f64) {
        self.0.0.seconds.borrow_mut().clear();
    }
    fn make_room(&mut self, _: usize, _: f64) -> bool {
        true
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        let seconds = self.0.0.seconds.borrow();
        let seconds = seconds.iter().map(|at| f64::from(*at));
        seconds.map(|at| (at, at + 1.0)).collect()
    }
    fn set_mode(&mut self, _: AppendMode) {}
    fn timestamp_offset(&self) -> f64 {
        self.2
    }
    fn set_timestamp_offset(&mut self, offset: f64) {
        self.2 = offset;
    }
    fn set_append_window(&mut self, _: f64, _: f64) {}
}

/// An object, and the interface whose members it has.
pub(crate) type Object = (&'static str, Rc<ObjectRoot>);

fn call(
    page: &mut Page,
    on: &Object,
    name: &str,
    kind: MemberKind,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call_on(
        &mut page.dom,
        This::Object(on.1.clone()),
        on.0,
        name,
        kind,
        args,
    )
    .0
}

pub(crate) fn get(page: &mut Page, on: &Object, name: &str) -> Ret {
    call(page, on, name, MemberKind::Getter, &[]).unwrap()
}

pub(crate) fn string(page: &mut Page, on: &Object, name: &str) -> String {
    get(page, on, name).string().to_string()
}

pub(crate) fn number(page: &mut Page, on: &Object, name: &str) -> f64 {
    match get(page, on, name) {
        Ret::F64(number) => number,
        Ret::U32(number) => f64::from(number),
        other => panic!("{other:?}"),
    }
}

pub(crate) fn set(page: &mut Page, on: &Object, name: &str, value: Arg) {
    call(page, on, name, MemberKind::Setter, &[value]).unwrap();
}

pub(crate) fn method(
    page: &mut Page,
    on: &Object,
    name: &str,
    args: &[Arg],
) -> Result<Ret, ApiError> {
    call(page, on, name, MemberKind::Method, args)
}

pub(crate) fn object(interface: &'static str, ret: Ret) -> Object {
    match ret {
        Ret::Object(object) => (interface, Rc::new(object)),
        other => panic!("{other:?}"),
    }
}

/// A static member's or a constructor's.
fn of_interface(
    page: &mut Page,
    interface: &str,
    name: &str,
    kind: MemberKind,
    args: &[Arg],
) -> Ret {
    call_on(&mut page.dom, This::None, interface, name, kind, args)
        .0
        .unwrap()
}

/// A page whose element plays a `MediaSource` of it, which is open, with a buffer.
fn open_page() -> (Page, Object, Object) {
    let mut page = media_page();
    *page.dom.1.current_window.borrow_mut() = Some(page.window.clone());
    let kind = MemberKind::Constructor;
    let made = of_interface(&mut page, "MediaSource", "constructor", kind, &[]);
    let source = object("MediaSource", made);
    for event in ["sourceopen", "sourceended", "sourceclose"] {
        listen(&mut page, &source, event);
    }
    assert_eq!(string(&mut page, &source, "readyState"), "closed");
    let url = of_interface(
        &mut page,
        "URL",
        "createObjectURL",
        MemberKind::Method,
        &[Arg::Object(source.1.clone())],
    );
    let url = url.string().to_string();
    assert!(url.starts_with("blob:https://example.test/"), "{url}");
    page.attribute("src", &url);
    assert_eq!(page.update(), [url]);
    assert_eq!(page.run(0.0), ["loadstart", "sourceopen at #target"]);
    assert_eq!(string(&mut page, &source, "readyState"), "open");

    let of_type = Arg::Str("audio/mp4; codecs=\"mp4a.40.2\"");
    let buffer = method(&mut page, &source, "addSourceBuffer", &[of_type]);
    let buffer = object("SourceBuffer", buffer.unwrap());
    for event in ["updatestart", "update", "updateend"] {
        listen(&mut page, &buffer, event);
    }
    (page, source, buffer)
}

pub(crate) fn listen(page: &mut Page, target: &Object, event: &'static str) {
    let target = ("EventTarget", target.1.clone());
    let listener = [Arg::Str(event), Arg::Callback(1), Arg::Undefined];
    method(page, &target, "addEventListener", &listener).unwrap();
}

/// What `appendBuffer()` does once it has the bytes.
fn append(page: &mut Page, buffer: &Object, data: &[u8]) {
    page.dom.mutate(|cx| {
        let ObjectRef::EventTarget(buffer) = buffer.1.get(cx.gc) else {
            panic!("a target");
        };
        cx.append_to_source_buffer(buffer, data.to_vec());
    });
}

const UPDATED: [&str; 3] = [
    "updatestart at #target",
    "update at #target",
    "updateend at #target",
];

#[test]
fn members() {
    let (mut page, source, buffer) = open_page();
    let kind = MemberKind::Method;
    for (of_type, can_be) in [
        ("audio/mp4; codecs=\"mp4a.40.2\"", true),
        ("audio/mp4", false),
    ] {
        let args = [Arg::Str(of_type)];
        let said = of_interface(&mut page, "MediaSource", "isTypeSupported", kind, &args);
        assert!(matches!(said, Ret::Bool(is) if is == can_be), "{of_type}");
    }
    for (name, len) in [("sourceBuffers", 1.0), ("activeSourceBuffers", 0.0)] {
        let list = object("SourceBufferList", get(&mut page, &source, name));
        assert_eq!(number(&mut page, &list, "length"), len);
        // Of no name: `list[index]`.
        let at = |page: &mut Page, index| method(page, &list, "", &[Arg::Number(index)]).unwrap();
        assert_eq!(matches!(at(&mut page, 0.0), Ret::Object(_)), len > 0.0);
        assert!(matches!(at(&mut page, 1.0), Ret::Null));
    }
    set(&mut page, &source, "duration", Arg::Number(9.0));
    assert_eq!(number(&mut page, &source, "duration"), 9.0);

    assert_eq!(string(&mut page, &buffer, "mode"), "segments");
    set(&mut page, &buffer, "mode", Arg::Str("sequence"));
    assert_eq!(string(&mut page, &buffer, "mode"), "sequence");
    for (name, is, new) in [
        ("timestampOffset", 0.0, 2.0),
        ("appendWindowStart", 0.0, 1.0),
        ("appendWindowEnd", f64::INFINITY, 8.0),
    ] {
        assert_eq!(number(&mut page, &buffer, name), is, "{name}");
        set(&mut page, &buffer, name, Arg::Number(new));
        assert_eq!(number(&mut page, &buffer, name), new, "{name}");
    }

    let opus = [Arg::Str("audio/mp4; codecs=\"opus\"")];
    method(&mut page, &buffer, "changeType", &opus).unwrap();
    assert_eq!(number(&mut page, &source, "duration"), 9.0);
    set(&mut page, &source, "duration", Arg::Number(8.0));
    assert!(method(&mut page, &buffer, "changeType", &[Arg::Str("")]).is_err());

    append(&mut page, &buffer, &[1, 5]);
    assert!(matches!(
        get(&mut page, &buffer, "updating"),
        Ret::Bool(true)
    ));
    assert_eq!(page.run(0.0), UPDATED);
    let ranges = object("TimeRanges", get(&mut page, &buffer, "buffered"));
    assert_eq!(number(&mut page, &ranges, "length"), 2.0);
    let active = object(
        "SourceBufferList",
        get(&mut page, &source, "activeSourceBuffers"),
    );
    assert_eq!(number(&mut page, &active, "length"), 1.0);
    let all = [Arg::Number(0.0), Arg::Number(f64::INFINITY)];
    method(&mut page, &buffer, "remove", &all).unwrap();
    assert!(method(&mut page, &buffer, "abort", &[]).is_err());
    assert_eq!(page.run(0.0), UPDATED);
    method(&mut page, &buffer, "abort", &[]).unwrap();

    let range = [Arg::Number(2.0), Arg::Number(3.0)];
    method(&mut page, &source, "setLiveSeekableRange", &range).unwrap();
    assert_eq!(number(&mut page, &source, "duration"), 1.0);
    let range = [Arg::Number(2.0), Arg::Number(1.0)];
    assert!(method(&mut page, &source, "setLiveSeekableRange", &range).is_err());
    method(&mut page, &source, "clearLiveSeekableRange", &[]).unwrap();
    assert_eq!(number(&mut page, &source, "duration"), 0.0);

    method(&mut page, &source, "endOfStream", &[]).unwrap();
    assert_eq!(string(&mut page, &source, "readyState"), "ended");
    assert!(method(&mut page, &source, "clearLiveSeekableRange", &[]).is_err());
    assert_eq!(page.run(0.0), ["sourceended at #target"]);
    let gone = [Arg::Object(buffer.1.clone())];
    method(&mut page, &source, "removeSourceBuffer", &gone).unwrap();
    assert!(method(&mut page, &source, "removeSourceBuffer", &gone).is_err());
    assert!(call(&mut page, &buffer, "buffered", MemberKind::Getter, &[]).is_err());

    page.attribute("src", "");
    page.update();
    assert_eq!(string(&mut page, &source, "readyState"), "closed");
}

/// Without a decoder of it, H.264 or AAC can't be given: neither a new buffer nor one that
/// there is takes it.
#[test]
fn what_is_given_goes_by_the_decoders() {
    let (mut page, source, buffer) = open_page();
    let has = with_decoders(&page);
    for (aac, h264) in [(false, false), (true, false), (false, true)] {
        has.set(dom::MediaDecoders { aac, h264 });
        for (of_type, can_be) in [
            ("audio/mp4; codecs=\"mp4a.40.2\"", aac),
            ("video/mp4; codecs=\"avc1.42E01E\"", h264),
            ("audio/mp4; codecs=\"opus\"", true),
        ] {
            let args = [Arg::Str(of_type)];
            let kind = MemberKind::Method;
            let said = of_interface(&mut page, "MediaSource", "isTypeSupported", kind, &args);
            assert!(matches!(said, Ret::Bool(is) if is == can_be), "{of_type}");
            let changed = method(&mut page, &buffer, "changeType", &args);
            let added = method(&mut page, &source, "addSourceBuffer", &args);
            for done in [changed, added] {
                let is_refused = matches!(
                    done,
                    Err(ApiError::Dom(DomException {
                        name: ExceptionName::NotSupported,
                        ..
                    }))
                );
                assert_eq!(is_refused, !can_be, "{of_type}");
            }
        }
    }
}

/// `progress` comes once after what was appended, however much that was, and there is no
/// `stalled`: that nothing comes is the page's own doing.
#[test]
fn progress_as_it_is_appended_to() {
    let (mut page, _source, buffer) = open_page();
    let begun = page.now();
    assert_eq!(page.run(begun + 10_000.0), [""; 0]);
    page.tell(&MediaPlayerEvent::Metadata {
        duration: 9.0,
        video: None,
        has_sound: true,
    });
    page.tell(&MediaPlayerEvent::Ready(MediaReadyState::CurrentData));
    page.run(begun + 10_000.0);
    append(&mut page, &buffer, &[1]);
    // The timer counts from its own time.
    let appended = page.now();
    assert_eq!(page.run(appended), UPDATED);
    append(&mut page, &buffer, &[2]);
    assert_eq!(page.run(appended + 300.0), UPDATED);
    assert_eq!(page.run(appended + 1_000.0), ["progress"]);
    assert_eq!(page.run(appended + 60_000.0), [""; 0]);
    append(&mut page, &buffer, &[3]);
    let told = page.run(appended + 70_000.0);
    assert_eq!(told, [&UPDATED[..], &["progress"]].concat());

    // From when the first of it came, not the last.
    append(&mut page, &buffer, &[4]);
    assert_eq!(page.run(0.0), UPDATED);
    let appended = page.now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    append(&mut page, &buffer, &[5]);
    assert_eq!(page.run(0.0), UPDATED);
    assert_eq!(page.run(appended + 360.0), ["progress"]);

    let all = [Arg::Number(0.0), Arg::Number(9.0)];
    method(&mut page, &buffer, "remove", &all).unwrap();
    assert_eq!(page.run(appended + 80_000.0), UPDATED, "nothing came");
}
