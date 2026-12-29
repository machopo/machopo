//! An IndexedDB request that failed (the browser said so, or it wasn't
//! sent) is found by its number in its context's table and fails there as
//! its kind's answer would, with `UnknownError`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use dom_api::{
    AdoptedIdbEvent, AdoptedIdbEventKind, ClassicScript, EngineSettings, OutboundIdbRequest,
    ScriptEngine,
};
use protocol::indexed_db::{
    BoundedIdbMetadata, IdbClientEvent, IdbDatabaseMetadata, IdbHostRequest,
    IdbObjectStoreMetadata, IdbString, IdbWireError,
};

/// The first number the page's requests take: the renderer's count, from
/// outside the engine.
const FIRST_ID: u64 = 100;

struct Recorder(Rc<RefCell<Vec<IdbHostRequest>>>);

impl dom_api::IndexedDbSink for Recorder {
    fn send(&self, request: OutboundIdbRequest) {
        self.0
            .borrow_mut()
            .push(request.into_wire().expect("bounded wire request"));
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
                nonce: "",
                parser_inserted: false,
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
            metadata: BoundedIdbMetadata::try_encode(&IdbDatabaseMetadata {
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
            })
            .unwrap(),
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
            metadata: BoundedIdbMetadata::try_encode(&IdbDatabaseMetadata {
                name: IdbString::from_utf8("db"),
                version: 1,
                next_store_id: 1,
                next_index_id: 1,
                object_stores: Vec::new(),
            })
            .unwrap(),
        }),
    );
    let ended = Rc::new(RefCell::new(Vec::new()));
    let version_change = |page: &mut Page, connection_id| {
        page.engine.indexed_db_event(
            1,
            AdoptedIdbEvent {
                event: AdoptedIdbEventKind::Wire(IdbClientEvent::VersionChange {
                    connection_id,
                    request_id: 50,
                    old_version: 1,
                    new_version: Some(2),
                    browser_request_id: 9,
                }),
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

/// Oversized names, key paths, key ranges, and combined `key + value + inline_blobs`
/// payloads are rejected synchronously on the sender with `QuotaExceededError`
/// without transmitting any IPC message to the browser.
#[test]
fn sender_prechecks_reject_oversized_idb_inputs_locally() {
    let mut page = Page::new();
    page.eval(
        r#"
        var tooLongName = 'a'.repeat(65537);
        try {
            indexedDB.open(tooLongName, 1);
            log.push('open-ok');
        } catch (e) {
            log.push('open:' + e.name);
        }
        try {
            indexedDB.deleteDatabase(tooLongName);
            log.push('del-ok');
        } catch (e) {
            log.push('del:' + e.name);
        }
        "#,
    );
    assert_eq!(
        page.log(),
        "open:QuotaExceededError | del:QuotaExceededError"
    );
    assert!(page.take_sent().is_empty());

    // Open an upgrade transaction and verify createObjectStore / createIndex / rename
    // reject oversized names and key paths locally without mutating or sending.
    page.eval(
        r#"
        var upDb, upTx, upStore;
        var open = indexedDB.open('bounds', 1);
        open.onupgradeneeded = () => {
            upDb = open.result;
            upTx = open.transaction;
            var longName = 'x'.repeat(65537);
            try {
                upDb.createObjectStore(longName);
                log.push('store-name-ok');
            } catch (e) {
                log.push('store-name:' + e.name);
            }
            var tooManyPaths = [];
            for (var i = 0; i < 1025; i++) tooManyPaths.push('p');
            try {
                upDb.createObjectStore('bad_kp', { keyPath: tooManyPaths });
                log.push('store-kp-ok');
            } catch (e) {
                log.push('store-kp:' + e.name);
            }
            upStore = upDb.createObjectStore('s');
            try {
                upStore.name = longName;
                log.push('rename-store-ok');
            } catch (e) {
                log.push('rename-store:' + e.name);
            }
            try {
                upStore.createIndex(longName, 'a');
                log.push('idx-name-ok');
            } catch (e) {
                log.push('idx-name:' + e.name);
            }
            try {
                upStore.createIndex('bad_idx', tooManyPaths);
                log.push('idx-kp-ok');
            } catch (e) {
                log.push('idx-kp:' + e.name);
            }
            var idx = upStore.createIndex('i', 'a');
            try {
                idx.name = longName;
                log.push('rename-idx-ok');
            } catch (e) {
                log.push('rename-idx:' + e.name);
            }
            // Combined value (40 MiB) + key (30 MiB) exceeds 64 MiB -> sync QuotaExceededError.
            var bigVal = new Uint8Array(40 * 1024 * 1024);
            var bigKey = new Uint8Array(30 * 1024 * 1024);
            try {
                upStore.put(bigVal, bigKey);
                log.push('put-key-val-ok');
            } catch (e) {
                log.push('put-key-val:' + e.name);
            }
            // Combined value (40 MiB) + inline Blob (30 MiB) exceeds 64 MiB -> sync QuotaExceededError.
            var bigBlob = new Blob([new Uint8Array(30 * 1024 * 1024)]);
            try {
                upStore.put({ buf: bigVal, blob: bigBlob }, 1);
                log.push('put-blob-val-ok');
            } catch (e) {
                log.push('put-blob-val:' + e.name);
            }
            // Oversized IDBKeyRange (lower 40 MiB + upper 30 MiB > 64 MiB) rejected on query.
            var k1 = new Uint8Array(35 * 1024 * 1024);
            var k2 = new Uint8Array(35 * 1024 * 1024);
            k2[0] = 1;
            var hugeRange = IDBKeyRange.bound(k1, k2);
            try {
                upStore.get(hugeRange);
                log.push('get-range-ok');
            } catch (e) {
                log.push('get-range:' + e.name);
            }
        };
        "#,
    );
    let sent = page.take_sent();
    let [IdbHostRequest::Open { request_id, .. }] = sent.as_slice() else {
        panic!("expected Open, got {sent:?}");
    };
    page.engine.indexed_db_event(
        1,
        AdoptedIdbEvent::plain(IdbClientEvent::UpgradeNeeded {
            request_id: *request_id,
            connection_id: 1,
            transaction_id: 200,
            old_version: 0,
            new_version: 1,
            metadata: BoundedIdbMetadata::try_encode(&IdbDatabaseMetadata {
                name: IdbString::from_utf8("bounds"),
                version: 1,
                next_store_id: 1,
                next_index_id: 1,
                object_stores: Vec::new(),
            })
            .unwrap(),
        }),
    );
    assert_eq!(
        page.log(),
        "store-name:QuotaExceededError | store-kp:QuotaExceededError | rename-store:QuotaExceededError | idx-name:QuotaExceededError | idx-kp:QuotaExceededError | rename-idx:QuotaExceededError | put-key-val:QuotaExceededError | put-blob-val:QuotaExceededError | get-range:QuotaExceededError"
    );
    // Only the valid CreateObjectStore('s'), CreateIndex('i'), and CommitTransaction were sent.
    let upgrade_sent = page.take_sent();
    assert_eq!(upgrade_sent.len(), 3, "{upgrade_sent:?}");
}

/// A disk with no room is the page's to know of, as it asks what to do when
/// it has stored too much.
#[test]
fn a_full_disk_is_a_quota_exceeded() {
    let mut page = Page::new();
    page.eval(
        "var open = indexedDB.open('db', 1); \
         open.onerror = () => log.push(open.error.name + ' ' + open.error.message);",
    );
    page.engine.indexed_db_event(
        1,
        AdoptedIdbEvent::plain(IdbClientEvent::OpenError {
            request_id: FIRST_ID,
            error: IdbWireError::DiskFull,
        }),
    );
    assert_eq!(
        page.log(),
        "QuotaExceededError There is no room left on the disk."
    );
}
