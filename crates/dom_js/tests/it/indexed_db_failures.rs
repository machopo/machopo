//! An IndexedDB request that failed (the browser said so, or it wasn't
//! sent) is found by its number in its context's table and fails there as
//! its kind's answer would, with `UnknownError`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use dom_api::{AdoptedIdbEvent, ClassicScript, EngineSettings, ScriptEngine};
use protocol::indexed_db::{
    IdbClientEvent, IdbDatabaseMetadata, IdbHostRequest, IdbObjectStoreMetadata, IdbString,
};

/// The first number the page's requests take: the renderer's count, from
/// outside the engine.
const FIRST_ID: u64 = 100;

struct Recorder(Rc<RefCell<Vec<IdbHostRequest>>>);

impl dom_api::IndexedDbSink for Recorder {
    fn send(&self, request: IdbHostRequest, _: Vec<dom::BlobData>) {
        self.0.borrow_mut().push(request);
    }
}

struct Page {
    engine: crate::TestEngine,
    sent: Rc<RefCell<Vec<IdbHostRequest>>>,
}

impl Page {
    fn new() -> Self {
        let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
        let document = engine
            .create_window(engine.top_frame(), "https://example.test/", Instant::now())
            .expect("a window");
        // A document the browser gave a loader: its requests are sent.
        engine.dom_mut().mutate(|cx| {
            cx.set_document_loader(
                document.get(cx.gc),
                dom::DocumentLoader {
                    loader: 7,
                    navigation: None,
                },
            );
        });
        drop(document);
        let sent = Rc::default();
        engine.set_indexed_db_sink(Box::new(Recorder(Rc::clone(&sent))));
        let next = Cell::new(FIRST_ID);
        engine.set_indexed_db_ids(Box::new(move || {
            let id = next.get();
            next.set(id + 1);
            id
        }));
        let mut page = Self { engine, sent };
        page.eval("var log = [];");
        page
    }

    fn eval(&mut self, source: &str) {
        let frame = self.engine.top_frame();
        self.engine.run_classic_script(
            frame,
            &ClassicScript {
                source,
                url: "https://example.test/page.html",
                base_url: None,
                line: 1,
                muted: false,
                use_credentials: false,
                referrer_policy: dom::ReferrerPolicy::Default,
            },
        );
    }

    fn log(&mut self) -> String {
        self.eval("testRunner.reportHarnessResults(log.join(' | ')); log = [];");
        self.engine
            .take_harness_results()
            .unwrap_or_else(|| "<no harness result>".to_owned())
    }

    fn take_sent(&self) -> Vec<IdbHostRequest> {
        std::mem::take(&mut *self.sent.borrow_mut())
    }

    /// What tells the page request `id` failed, delivered as the browser's
    /// answer would be.
    fn fail(&mut self, id: u64) -> IdbClientEvent {
        let (scope_id, event) = self
            .engine
            .indexed_db_request_failure(id)
            .unwrap_or_else(|| panic!("no context waits on {id}"));
        self.engine
            .indexed_db_event(scope_id, AdoptedIdbEvent::plain(event.clone()));
        event
    }
}

#[test]
fn a_failed_factory_request_fails_as_its_kind_answers() {
    let mut page = Page::new();
    page.eval(
        r#"
        indexedDB.databases().then(
            () => log.push('databases resolved'),
            e => log.push('databases ' + e.name));
        var open = indexedDB.open('db', 1);
        open.onerror = () => log.push('open ' + open.error.name);
        var del = indexedDB.deleteDatabase('other');
        del.onerror = () => log.push('delete ' + del.error.name);
        "#,
    );
    let ids: Vec<u64> = page
        .take_sent()
        .into_iter()
        .map(|request| match request {
            IdbHostRequest::Databases { request_id, .. }
            | IdbHostRequest::Open { request_id, .. }
            | IdbHostRequest::DeleteDatabase { request_id, .. } => request_id,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids, [FIRST_ID, FIRST_ID + 1, FIRST_ID + 2]);
    for id in &ids {
        page.fail(*id);
    }
    assert_eq!(
        page.log(),
        "databases UnknownError | open UnknownError | delete UnknownError"
    );
    // Failed, they are no longer waited on.
    for id in ids {
        assert!(page.engine.indexed_db_request_failure(id).is_none(), "{id}");
    }
}

#[test]
fn a_failed_operation_fires_error_and_a_failed_transaction_aborts() {
    let mut page = Page::new();
    page.eval(
        r#"
        var db;
        var open = indexedDB.open('db', 1);
        open.onsuccess = () => { db = open.result; log.push('opened'); };
        "#,
    );
    let sent = page.take_sent();
    let [IdbHostRequest::Open { request_id, .. }] = sent.as_slice() else {
        panic!("expected the open, got {sent:?}");
    };
    page.engine.indexed_db_event(
        1,
        AdoptedIdbEvent::plain(IdbClientEvent::OpenSuccess {
            request_id: *request_id,
            connection_id: 1,
            metadata: IdbDatabaseMetadata {
                name: IdbString::from_utf8("db"),
                version: 1,
                next_store_id: 2,
                next_index_id: 1,
                object_stores: vec![IdbObjectStoreMetadata {
                    id: 1,
                    name: IdbString::from_utf8("s"),
                    key_path: None,
                    auto_increment: false,
                    indexes: Vec::new(),
                }],
            },
        }),
    );
    assert_eq!(page.log(), "opened");

    page.eval(
        r#"
        var tx = db.transaction('s', 'readwrite');
        tx.onabort = () => log.push('abort ' + tx.error.name);
        var put = tx.objectStore('s').put('v', 1);
        put.onerror = e => { log.push('put ' + put.error.name); e.preventDefault(); };
        "#,
    );
    let sent = page.take_sent();
    let Some((transaction, operation)) = sent.iter().find_map(|request| match request {
        IdbHostRequest::SubmitOp {
            transaction_id,
            request_id,
            ..
        } => Some((*transaction_id, *request_id)),
        _ => None,
    }) else {
        panic!("{sent:?}");
    };
    assert!(
        sent.iter().any(|request| matches!(
            request,
            IdbHostRequest::BeginTransaction { transaction_id, .. } if *transaction_id == transaction
        )),
        "{sent:?}"
    );
    assert!(matches!(
        page.fail(operation),
        IdbClientEvent::OpResult { transaction_id, result: Err(_), .. } if transaction_id == transaction
    ));
    assert_eq!(page.log(), "put UnknownError");
    assert!(matches!(
        page.fail(transaction),
        IdbClientEvent::TransactionAbort { .. }
    ));
    assert_eq!(page.log(), "abort UnknownError");
    assert!(
        page.engine
            .indexed_db_request_failure(transaction)
            .is_none()
    );
}

/// What answers a `versionchange` (the browser's request) in the test:
/// how each ended, in order.
#[derive(Debug)]
struct Answer {
    ended: Rc<RefCell<Vec<&'static str>>>,
    answered: bool,
}

impl dom_api::IdbEventAnswer for Answer {
    fn answered(mut self: Box<Self>) {
        self.answered = true;
        self.ended.borrow_mut().push("answered");
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if !self.answered {
            self.ended.borrow_mut().push("dropped");
        }
    }
}

/// A `versionchange` is answered once its event was dispatched, with
/// the connection's ack: one of a connection closed, or of none here,
/// isn't, and is let go (the browser hears it failed, and takes the
/// connection as closed).
#[test]
fn a_versionchange_is_answered_with_its_ack() {
    let mut page = Page::new();
    page.eval(
        r#"
        var db;
        var open = indexedDB.open('db', 1);
        open.onsuccess = () => {
            db = open.result;
            db.onversionchange = e => log.push('versionchange ' + e.newVersion);
        };
        "#,
    );
    let sent = page.take_sent();
    let [IdbHostRequest::Open { request_id, .. }] = sent.as_slice() else {
        panic!("expected the open, got {sent:?}");
    };
    page.engine.indexed_db_event(
        1,
        AdoptedIdbEvent::plain(IdbClientEvent::OpenSuccess {
            request_id: *request_id,
            connection_id: 1,
            metadata: IdbDatabaseMetadata {
                name: IdbString::from_utf8("db"),
                version: 1,
                next_store_id: 1,
                next_index_id: 1,
                object_stores: Vec::new(),
            },
        }),
    );
    let ended = Rc::new(RefCell::new(Vec::new()));
    let version_change = |page: &mut Page, connection_id| {
        page.engine.indexed_db_event(
            1,
            AdoptedIdbEvent {
                event: IdbClientEvent::VersionChange {
                    connection_id,
                    request_id: 50,
                    old_version: 1,
                    new_version: Some(2),
                    browser_request_id: 9,
                },
                record_blobs: Vec::new(),
                answer: Some(Box::new(Answer {
                    ended: Rc::clone(&ended),
                    answered: false,
                })),
            },
        );
    };

    version_change(&mut page, 1);
    assert_eq!(page.log(), "versionchange 2");
    let sent = page.take_sent();
    assert!(
        matches!(
            sent.as_slice(),
            [IdbHostRequest::AckVersionChange {
                connection_id: 1,
                request_id: 50,
                ..
            }]
        ),
        "{sent:?}"
    );
    assert_eq!(*ended.borrow(), ["answered"]);

    version_change(&mut page, 2);
    page.eval("db.close();");
    let _ = page.take_sent();
    version_change(&mut page, 1);
    assert_eq!(page.log(), "");
    assert!(page.take_sent().is_empty());
    assert_eq!(*ended.borrow(), ["answered", "dropped", "dropped"]);
}
