//! What keeps a media element, its `MediaSource` and that one's buffers from being
//! collected, once nobody holds any of them; and that nothing of it is left once an
//! element or its document is done with it. What they do is told in `dom_js`'s tests.

use std::cell::Cell;
use std::rc::Rc;

use dom::{
    AppendMode, ElementTaskKind, EventTargetImpl, MediaPlayerEvent, MediaPlayerSource,
    MediaPlayerSourceBuffer, MediaReadyState, MediaSourceReadyState, ParseStatus,
};
use elise::Persistent;

use crate::media::{Page, page, stays};

/// How many of a host's source and its buffers there are.
#[derive(Clone, Default)]
pub(crate) struct Host(Rc<Cell<u32>>);

/// One of them.
struct One(Host);

impl One {
    fn new(host: &Host) -> Self {
        host.0.set(host.0.get() + 1);
        Self(host.clone())
    }
}

impl Drop for One {
    fn drop(&mut self) {
        self.0.0.set(self.0.0.get() - 1);
    }
}

impl Host {
    pub(crate) fn source(&self) -> Box<dyn MediaPlayerSource> {
        Box::new(One::new(self))
    }
}

impl MediaPlayerSource for One {
    fn add_buffer(&self, _: &str, _: &str) -> Option<Box<dyn MediaPlayerSourceBuffer>> {
        Some(Box::new(Self::new(&self.0)))
    }
    fn duration(&self) -> f64 {
        4.0
    }
    fn set_duration(&self, _: f64) -> bool {
        true
    }
    fn set_live_seekable_range(&self, _: Option<(f64, f64)>) {}
    fn end_of_stream(&self) {}
    fn reopen(&self) {}
}

impl MediaPlayerSourceBuffer for One {
    fn push(&mut self, _: Vec<u8>) {}
    fn parse(&mut self) -> ParseStatus {
        ParseStatus::Done
    }
    fn reset(&mut self) {}
    fn change_type(&mut self, _: &str, _: &str) {}
    fn is_known(&self) -> bool {
        true
    }
    fn is_in_segment(&self) -> bool {
        false
    }
    fn remove(&mut self, _: f64, _: f64) {}
    fn make_room(&mut self, _: usize, _: f64) -> bool {
        true
    }
    fn buffered(&self) -> Vec<(f64, f64)> {
        vec![(0.0, 4.0)]
    }
    fn set_mode(&mut self, _: AppendMode) {}
    fn timestamp_offset(&self) -> f64 {
        0.0
    }
    fn set_timestamp_offset(&mut self, _: f64) {}
    fn set_append_window(&mut self, _: f64, _: f64) {}
}

const URL: &str = "blob:https://example.test/1";

/// A page whose element plays a `MediaSource` with a buffer, all that it was told of
/// heard; it, held; and what there is of its host.
fn playing_one() -> (Page, Persistent<EventTargetImpl>, Host) {
    let mut page = page(&[("src", URL)]);
    let document = page.document.clone();
    let source = page.on(|cx, _| {
        let context = cx.window_context(cx.window_of(document.get(cx.gc)).unwrap());
        let source = cx.create_media_source(context);
        cx.register_media_source_url(context, source, URL.to_owned());
        Persistent::new(cx.gc, source)
    });
    let loads = page.update();
    assert!(loads[0].of_source);
    let (player, told) = page.make(&loads[0]);
    let host = told.host.clone();
    page.on(|cx, _| {
        let source = source.get(cx.gc);
        let state = cx.media_source_ready_state(source);
        assert_eq!(state, MediaSourceReadyState::Open);
        cx.add_source_buffer(source, "audio/mp4", "opus").unwrap();
    });
    page.tell(
        player,
        MediaPlayerEvent::Metadata {
            duration: 4.0,
            video: None,
            has_sound: true,
        },
    );
    page.ready(player, MediaReadyState::EnoughData);
    run(&mut page);
    page.update();
    assert!(!page.delays_load());
    assert_eq!(host.0.get(), 2);
    (page, source, host)
}

/// The tasks there are, till there is none.
fn run(page: &mut Page) {
    let document = page.document.clone();
    while page.on(|cx, element| {
        let context = cx.window_context(cx.window_of(document.get(cx.gc)).unwrap());
        let tasks = crate::run::take_element_tasks(cx, &[context]);
        for (_, kind, target) in &tasks {
            match kind {
                ElementTaskKind::Media(number) => drop(cx.take_media_task(element, *number)),
                ElementTaskKind::SourceBufferStep(step) => {
                    cx.run_source_buffer_step(target.unwrap(), *step);
                }
                ElementTaskKind::Fire(_) => {}
                kind => panic!("{kind:?}"),
            }
        }
        !tasks.is_empty()
    }) {}
}

fn revoke(page: &mut Page) {
    let document = page.document.clone();
    page.on(|cx, _| {
        let context = cx.window_context(cx.window_of(document.get(cx.gc)).unwrap());
        assert!(cx.revoke_media_source_url(context, URL));
        assert!(!cx.revoke_media_source_url(context, URL));
    });
}

#[test]
fn what_keeps_one_that_no_one_holds() {
    // Its element is loading for as long as it is open, but by nothing that would come of
    // itself.
    let (mut page, source, _) = playing_one();
    drop(source);
    revoke(&mut page);
    assert!(!stays(page));

    // Its URL could be asked for.
    let (page, source, _) = playing_one();
    drop(source);
    assert!(stays(page));

    // Something is appended, and there are events to come of it.
    let (mut page, source, _) = playing_one();
    page.on(|cx, _| {
        let buffers = cx.media_source_buffers(source.get(cx.gc));
        let buffer = cx.source_buffer_at(buffers, 0);
        cx.append_to_source_buffer(buffer.unwrap(), vec![1]);
    });
    drop(source);
    revoke(&mut page);
    assert!(stays(page));

    // It plays.
    let (mut page, source, _) = playing_one();
    drop(source);
    revoke(&mut page);
    page.play(1).unwrap();
    run(&mut page);
    page.update();
    assert!(stays(page));
}

/// Its element has something else to play, or its document is over: the host's side goes
/// at once, not as they are collected.
#[test]
fn a_host_is_done_with_at_once() {
    let done = |do_it: &dyn Fn(&mut Page)| {
        let (mut page, source, host) = playing_one();
        do_it(&mut page);
        assert_eq!(host.0.get(), 0);
        page.on(|cx, _| {
            let source = source.get(cx.gc);
            let state = cx.media_source_ready_state(source);
            assert_eq!(state, MediaSourceReadyState::Closed);
        });
    };
    done(&|page| page.on(|cx, element| cx.set_attribute(element, "src", "a.wav")));
    done(&|page| {
        let document = page.document.clone();
        page.on(|cx, _| {
            let window = cx.window_of(document.get(cx.gc)).unwrap();
            cx.abort_context_transports(cx.window_context(window));
        });
    });
}
