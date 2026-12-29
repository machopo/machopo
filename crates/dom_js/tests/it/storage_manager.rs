//! `navigator.storage`: what a window's and a worker's have, and what an
//! `estimate()` is told by the browser's answer, or without one.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use dom_api::{EngineSettings, SandboxFlags, ScriptEngine, WorkerEngine};
use protocol::StorageEstimate;

use crate::history::Page;
use crate::worker;

/// The loaders an estimate was asked of, in order: the requests are
/// numbered from [`FIRST`].
type Asked = Rc<RefCell<Vec<Option<u64>>>>;

const FIRST: u64 = 100;

fn sink(asked: &Asked) -> dom_api::StorageEstimateSink {
    let asked = Rc::clone(asked);
    Box::new(move |loader| {
        let mut asked = asked.borrow_mut();
        asked.push(loader);
        Some(FIRST + asked.len() as u64 - 1)
    })
}

/// A page of `url` whose document's loader is 7, `log` and `estimate`, which
/// logs what an estimate comes to, and what the browser is asked.
fn asking_page() -> (Page, Asked) {
    let mut page = Page::with_loader("https://a.test/", Some(7));
    let asked = Asked::default();
    page.engine
        .bind_thread_hosts(dom_api::MainThreadHostBundle {
            common: dom_api::CommonThreadHosts {
                storage_estimate_sink: Some(sink(&asked)),
                ..Default::default()
            },
            ..Default::default()
        });
    page.eval(HELPERS);
    (page, asked)
}

const HELPERS: &str = "globalThis.log = []; \
    globalThis.told = promise => promise.then(v => log.push(JSON.stringify(v)), e => log.push(e.name + ': ' + e.message)); 0";

const NOT_TOLD: &str = "TypeError: Internal error when calculating storage usage.";

#[test]
fn a_secure_window_has_it() {
    let mut page = Page::new("https://a.test/");
    assert_eq!(
        page.eval(
            "[navigator.storage === navigator.storage, String(navigator.storage), \
              Object.getOwnPropertyNames(StorageManager.prototype).join('/'), \
              navigator.storage.estimate.length].join()"
        ),
        "true,[object StorageManager],estimate/persisted/persist/constructor,0"
    );
    let mut insecure = Page::new("http://a.test/");
    assert_eq!(
        insecure.eval("['storage' in navigator, typeof StorageManager].join()"),
        "false,undefined"
    );
}

#[test]
fn an_estimate_is_what_the_browser_says_of_the_documents_loader() {
    let (mut page, asked) = asking_page();
    page.eval("told(navigator.storage.estimate()); told(navigator.storage.estimate()); 0");
    assert_eq!(*asked.borrow(), [Some(7), Some(7)]);
    assert!(page.engine.awaits_storage_estimate(FIRST));
    assert!(!page.engine.awaits_storage_estimate(FIRST + 2));
    // Answered by its number, whichever comes first.
    page.engine.storage_estimate(
        FIRST + 1,
        Some(StorageEstimate {
            indexed_db: 300,
            quota: 1000,
        }),
    );
    assert_eq!(
        page.eval("log.join(' ')"),
        r#"{"quota":1000,"usage":300,"usageDetails":{"indexedDB":300}}"#
    );
    assert!(page.engine.awaits_storage_estimate(FIRST));
    assert!(!page.engine.awaits_storage_estimate(FIRST + 1));
    // What a site doesn't use isn't in the details.
    page.eval("log.length = 0; 0");
    page.engine.storage_estimate(
        FIRST,
        Some(StorageEstimate {
            indexed_db: 0,
            quota: 700,
        }),
    );
    assert_eq!(
        page.eval("log.join(' ')"),
        r#"{"quota":700,"usage":0,"usageDetails":{}}"#
    );
    // Once.
    page.engine.storage_estimate(FIRST, None);
    assert_eq!(page.eval("log.length"), "1");
}

#[test]
fn an_estimate_the_browser_cannot_tell_is_refused() {
    let (mut page, _) = asking_page();
    page.eval("told(navigator.storage.estimate()); 0");
    page.engine.storage_estimate(FIRST, None);
    assert_eq!(page.eval("log.join()"), NOT_TOLD);
    // With no browser to ask.
    let mut page = Page::with_loader("https://a.test/", Some(7));
    page.eval(HELPERS);
    page.eval("told(navigator.storage.estimate()); 0");
    assert_eq!(page.eval("log.join()"), NOT_TOLD);
}

#[test]
fn a_removed_frames_estimate_is_never_told() {
    let (mut page, _) = asking_page();
    page.eval(
        "globalThis.frame = document.body.appendChild(document.createElement('iframe')); \
         told(frame.contentWindow.navigator.storage.estimate()); frame.remove(); 0",
    );
    assert!(!page.engine.awaits_storage_estimate(FIRST));
    page.engine.storage_estimate(FIRST, None);
    assert_eq!(page.eval("log.length"), "0");
}

#[test]
fn nothing_is_persistent() {
    let mut page = Page::new("https://a.test/");
    page.eval(HELPERS);
    page.eval("told(navigator.storage.persist()); told(navigator.storage.persisted()); 0");
    assert_eq!(page.eval("log.join()"), "false,false");
}

#[test]
fn an_opaque_origin_stores_nothing() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            "https://a.test/",
            Instant::now(),
            SandboxFlags::ORIGIN,
            false,
            true,
            true,
            None,
        )
        .expect("a window");
    let asked = Asked::default();
    engine.bind_thread_hosts(dom_api::MainThreadHostBundle {
        common: dom_api::CommonThreadHosts {
            storage_estimate_sink: Some(sink(&asked)),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut page = Page::of(engine);
    page.eval(HELPERS);
    page.eval(
        "for (const method of ['estimate', 'persist', 'persisted']) told(navigator.storage[method]()); 0",
    );
    let refused = ["estimate", "persist", "persisted"].map(|method| {
        format!(
            "TypeError: Failed to execute '{method}' on 'StorageManager': \
             The operation is not supported in this context."
        )
    });
    assert_eq!(page.eval("log.join('\\n')"), refused.join("\n"));
    assert!(asked.borrow().is_empty());
}

#[test]
fn a_workers() {
    let (mut engine, _) = worker::worker_of("https://a.test/w.js", Instant::now());
    let asked = Asked::default();
    engine.bind_hosts(dom_api::WorkerHostBundle {
        common: dom_api::CommonThreadHosts {
            storage_estimate_sink: Some(sink(&asked)),
            ..Default::default()
        },
        ..Default::default()
    });
    worker::run(&mut engine, HELPERS);
    worker::run(
        &mut engine,
        "told(navigator.storage.persisted()); told(navigator.storage.estimate()); told(navigator.storage.estimate());",
    );
    // The worker is the browser's to know.
    assert_eq!(*asked.borrow(), [None, None]);
    assert!(engine.awaits_storage_estimate(FIRST));
    engine.storage_estimate(
        FIRST,
        Some(StorageEstimate {
            indexed_db: 3,
            quota: 10,
        }),
    );
    assert!(!engine.awaits_storage_estimate(FIRST));
    engine.storage_estimate(FIRST + 1, None);
    assert_eq!(
        worker::result(&mut engine, "log.join(' ')"),
        format!(r#"false {{"quota":10,"usage":3,"usageDetails":{{"indexedDB":3}}}} {NOT_TOLD}"#)
    );
    assert_eq!(
        worker::result(&mut engine, "'persist' in navigator.storage"),
        "false"
    );
    let (mut insecure, _) = worker::worker_of("http://a.test/w.js", Instant::now());
    assert_eq!(
        worker::result(&mut insecure, "'storage' in navigator"),
        "false"
    );
}
