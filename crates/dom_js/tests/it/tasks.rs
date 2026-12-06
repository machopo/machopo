//! The page's tasks as the host's scheduler runs them (`crate::TestEngine`,
//! by their tokens): timers, element tasks and messages in the order they
//! were queued, a message's message a task of its own after them; the load sink a `fetch()`
//! and the blob URLs go through as script calls them; the user agent every
//! frame's `navigator` answers, the DOM's.

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::{FrameId, FrameRequest, LoadSink, ScriptEngine};

use crate::history::Page;

/// A timer of 0 ms set before a message runs before it, and one set after
/// after it: one order across their task sources, not each source's tasks
/// in a batch.
#[test]
fn timers_and_messages_run_in_the_order_queued() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "var log = [];
         onmessage = () => log.push('message');
         setTimeout(() => log.push('first timer'));
         postMessage('', '*');
         setTimeout(() => log.push('second timer'));
         ''",
    );
    // A little time, so that the timers of 0 ms are due.
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(page.engine.run_due_tasks());
    assert_eq!(page.eval("log.join()"), "first timer,message,second timer");
    assert!(!page.engine.run_due_tasks());
}

/// A message a message's listener posts is a task of its own, after what
/// was queued before it: windows posting to each other forever give the
/// thread back between their tasks.
#[test]
fn a_message_s_message_is_a_task_of_its_own() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "var count = 0;
         onmessage = () => { count++; postMessage('', '*'); };
         postMessage('', '*');
         ''",
    );
    assert!(page.engine.run_due_tasks());
    assert_eq!(page.eval("String(count)"), "1");
    assert!(page.engine.has_dom_task_due_for(0.0));
    assert!(page.engine.run_due_tasks());
    assert_eq!(page.eval("String(count)"), "2");
}

/// What the test's load sink was asked, in order.
#[derive(Default)]
struct Sink {
    calls: Rc<RefCell<Vec<String>>>,
}

impl LoadSink for Sink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        request: &dom::FetchRequest,
        origin: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.calls.borrow_mut().push(format!(
            "fetch {} from {}",
            request.url,
            origin.document_url.as_deref().unwrap_or("nowhere")
        ));
        (!request.url.ends_with("nowhere")).then_some(7)
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {
        self.calls.borrow_mut().push("register".to_owned());
    }

    fn revoke_blob_url(&self, _: u64, _: &str) {
        self.calls.borrow_mut().push("revoke".to_owned());
    }

    fn cancel_fetch(&mut self, request_id: u64) {
        self.calls.borrow_mut().push(format!("cancel {request_id}"));
    }

    fn frame_gone(&self, _: FrameId) {
        self.calls.borrow_mut().push("frame gone".to_owned());
    }
}

/// With a load sink, a `fetch()` is sent as it is called, in order with the
/// blob URLs registered and revoked around it, its document's URL with
/// it; the DOM records the one sent by its request's number, which its
/// response comes by, and not the one the sink sent nowhere; none waits
/// for the host's look.
#[test]
fn a_fetch_goes_to_the_load_sink_as_it_is_called() {
    let mut page = Page::with_loader("https://example.test/", Some(7));
    let calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_load_sink(Box::new(Sink {
        calls: calls.clone(),
    }));
    page.eval(
        "var url = URL.createObjectURL(new Blob(['x']));
         fetch('/data');
         URL.revokeObjectURL(url);
         fetch('/nowhere');
         ''",
    );
    assert_eq!(
        *calls.borrow(),
        [
            "register",
            "fetch https://example.test/data from https://example.test/",
            "revoke",
            "fetch https://example.test/nowhere from https://example.test/"
        ]
    );
    assert!(
        page.engine
            .take_frame_requests()
            .iter()
            .all(|request| !matches!(
                request,
                FrameRequest::RegisterBlobUrl { .. } | FrameRequest::RevokeBlobUrl { .. }
            )),
        "the sink's"
    );
    let sent: Vec<(u64, String)> = page
        .engine
        .dom_mut()
        .sent_fetches()
        .into_iter()
        .map(|(request_id, sent)| (request_id, sent.url))
        .collect();
    assert_eq!(sent, [(7, "https://example.test/data".to_owned())]);
}

/// The user agent and the webdriver flag are the DOM's: a new iframe's
/// `about:blank` answers them too, before its host has heard of its frame.
#[test]
fn every_frames_navigator_answers_the_doms_user_agent() {
    let mut page = Page::new("https://example.test/");
    page.engine.dom_mut().set_agent("Machopo/1", true);
    assert_eq!(
        page.eval(
            "var f = document.createElement('iframe');
             document.documentElement.append(f);
             [navigator.userAgent, navigator.webdriver,
              f.contentWindow.navigator.userAgent, f.contentWindow.navigator.webdriver].join()"
        ),
        "Machopo/1,true,Machopo/1,true"
    );
}
