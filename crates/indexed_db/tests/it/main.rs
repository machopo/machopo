#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable,
    reason = "tests"
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexed_db::{
    BlobInput, ClientId, ConnectionId, CursorEntry, CursorId, DEFAULT_MAX_IDLE_DBS, DbInstanceId,
    IdbError, IdbEvent, IndexBackfillEntry, IndexKeys, IndexedDbContext, IndexedDbEngine,
    IndexedDbLimits, MAX_CURSORS_PER_TRANSACTION, QuerySource, RecordEntry, RecordInput, RequestId,
    StoredBlobRef, StoredValue, TargetedEvent, TransactionId, TxOp, TxOpResult,
};
use protocol::indexed_db::{
    EncodedIdbKey, IdbCursorDirection, IdbDatabaseInfo, IdbDatabaseMetadata, IdbKey, IdbKeyPath,
    IdbKeyRange, IdbString, IdbTransactionMode, IdbWireIndexKey, IdbWireIndexKeys, MAX_DB_VERSION,
    MAX_IDB_KEY_PATH_ITEMS, MAX_IDB_NAME_UTF16_UNITS, MAX_IPC_PAYLOAD_BYTES,
    MAX_KEY_GENERATOR_VALUE,
};
use site::StorageKey;
use url::Url;

mod replies;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        #[expect(
            clippy::disallowed_methods,
            reason = "monotonic test temp-dir suffix cannot wrap"
        )]
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "machopo-idb-test-{}-{}-{seq}",
            std::process::id(),
            label
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn origin_key(url: &str) -> StorageKey {
    StorageKey::first_party(&Url::parse(url).unwrap().origin())
}

fn s(text: &str) -> IdbString {
    IdbString::from_utf8(text)
}

fn k_num(n: f64) -> EncodedIdbKey {
    IdbKey::number(n).unwrap().encode().unwrap()
}

fn k_str(text: &str) -> EncodedIdbKey {
    IdbKey::from_utf8(text).encode().unwrap()
}

fn open_and_upgrade(
    engine: &mut IndexedDbEngine,
    client: ClientId,
    sk: &StorageKey,
    name: IdbString,
    version: Option<u64>,
    req_id: u64,
    on_upgrade: impl FnOnce(&mut IndexedDbEngine, TransactionId, &mut Vec<TargetedEvent>),
) -> (ConnectionId, IdbDatabaseMetadata) {
    let mut events = Vec::new();
    engine.open_database(client, req_id, sk, name, version, &mut events);
    assert_eq!(events.len(), 1, "expected UpgradeNeeded, got {events:?}");
    let (conn_id, tx_id) = match &events[0].event {
        IdbEvent::UpgradeNeeded {
            connection_id,
            transaction_id,
            ..
        } => (*connection_id, *transaction_id),
        other => panic!("expected UpgradeNeeded, got {other:?}"),
    };
    events.clear();
    on_upgrade(engine, tx_id, &mut events);
    events.clear();
    engine.commit_transaction(client, tx_id, &mut events);
    assert_eq!(
        events.len(),
        2,
        "expected complete + open success, got {events:?}"
    );
    assert_eq!(
        events[0].event,
        IdbEvent::TransactionComplete {
            transaction_id: tx_id
        }
    );
    match &events[1].event {
        IdbEvent::OpenSuccess {
            connection_id,
            metadata,
            ..
        } => {
            assert_eq!(*connection_id, conn_id);
            (*connection_id, metadata.clone())
        }
        other => panic!("expected OpenSuccess, got {other:?}"),
    }
}

fn run_op(
    engine: &mut IndexedDbEngine,
    client: ClientId,
    tx_id: TransactionId,
    req_id: u64,
    op: TxOp,
) -> Result<TxOpResult, IdbError> {
    let mut events = Vec::new();
    engine.submit_op(client, tx_id, req_id, op, &mut events);
    assert_eq!(events.len(), 1, "expected single OpResult, got {events:?}");
    match events.pop().unwrap().event {
        IdbEvent::OpResult {
            transaction_id,
            request_id,
            result,
        } => {
            assert_eq!(transaction_id, tx_id);
            assert_eq!(request_id, RequestId(req_id));
            result
        }
        other => panic!("expected OpResult, got {other:?}"),
    }
}

fn db_file_names(dir: &PathBuf) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("db-") && name.ends_with(".sqlite"))
        .collect();
    out.sort();
    out
}

#[test]
fn opaque_storage_key_rejected_with_security_error() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let opaque = origin_key("data:text/html,hi");
    let client = ClientId(1);
    let mut events = Vec::new();

    engine.databases(client, 1, &opaque, &mut events);
    engine.open_database(client, 2, &opaque, s("app"), Some(1), &mut events);
    engine.delete_database(client, 3, &opaque, s("app"), &mut events);

    assert_eq!(
        events,
        vec![
            TargetedEvent {
                client,
                reply: Some(1),
                event: IdbEvent::DatabasesResult {
                    request_id: RequestId(1),
                    result: Err(IdbError::Security),
                },
            },
            TargetedEvent {
                client,
                reply: Some(2),
                event: IdbEvent::OpenError {
                    request_id: RequestId(2),
                    error: IdbError::Security,
                },
            },
            TargetedEvent {
                client,
                reply: Some(3),
                event: IdbEvent::DeleteError {
                    request_id: RequestId(3),
                    error: IdbError::Security,
                },
            },
        ]
    );
}

#[test]
fn version_validation_and_mismatch() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);
    let mut events = Vec::new();

    engine.open_database(client, 1, &sk, s("db"), Some(0), &mut events);
    engine.open_database(
        client,
        2,
        &sk,
        s("db"),
        Some(MAX_DB_VERSION + 1),
        &mut events,
    );
    assert_eq!(
        events[0].event,
        IdbEvent::OpenError {
            request_id: RequestId(1),
            error: IdbError::Data,
        }
    );
    assert_eq!(
        events[1].event,
        IdbEvent::OpenError {
            request_id: RequestId(2),
            error: IdbError::Data,
        }
    );

    let (_c1, meta) = open_and_upgrade(&mut engine, client, &sk, s("db"), Some(3), 3, |_, _, _| {});
    assert_eq!(meta.version, 3);

    events.clear();
    engine.open_database(client, 4, &sk, s("db"), Some(2), &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::OpenError {
            request_id: RequestId(4),
            error: IdbError::Version,
        }
    );

    events.clear();
    engine.open_database(client, 5, &sk, s("db"), None, &mut events);
    engine.open_database(client, 6, &sk, s("db"), Some(3), &mut events);
    assert!(matches!(events[0].event, IdbEvent::OpenSuccess { .. }));
    assert!(matches!(events[1].event, IdbEvent::OpenSuccess { .. }));
}

#[test]
fn schema_lifecycle_and_utf16_name_ordering() {
    let tmp = TempDir::new("utf16-names");
    let mut engine = IndexedDbEngine::new(Some(tmp.path()), DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);

    let names_unsorted = vec![
        s("\u{FFFD}"),
        IdbString(vec![0xDC00]),
        s("\u{1D11E}"), // 0xD834 0xDD1E sorts before 0xDC00 and 0xFFFD
        IdbString(vec![0xD800]),
        IdbString(vec![0x0000]),
        s(""),
    ];
    let mut expected_order = names_unsorted.clone();
    expected_order.sort();

    let (_conn, meta) =
        open_and_upgrade(&mut engine, client, &sk, s("main"), None, 1, |e, tx, _| {
            let mut first_id = 0;
            for (idx, name) in names_unsorted.iter().enumerate() {
                let res = run_op(
                    e,
                    client,
                    tx,
                    10 + idx as u64,
                    TxOp::CreateObjectStore {
                        store_id: (idx + 1) as i64,
                        name: name.clone(),
                        key_path: None,
                        auto_increment: false,
                    },
                )
                .unwrap();
                if let TxOpResult::ObjectStoreCreated(store_meta) = res
                    && idx == 0
                {
                    first_id = store_meta.id;
                }
            }
            // Validation failures and rename rules.
            let next_store_id = (names_unsorted.len() + 1) as i64;
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    50,
                    TxOp::CreateObjectStore {
                        store_id: next_store_id,
                        name: s(""),
                        key_path: None,
                        auto_increment: false,
                    },
                ),
                Err(IdbError::Constraint)
            );
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    51,
                    TxOp::CreateObjectStore {
                        store_id: next_store_id,
                        name: s("bad"),
                        key_path: Some(IdbKeyPath::Single(s("3invalid"))),
                        auto_increment: false,
                    },
                ),
                Err(IdbError::Syntax)
            );
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    52,
                    TxOp::CreateObjectStore {
                        store_id: next_store_id,
                        name: s("bad-auto-empty"),
                        key_path: Some(IdbKeyPath::Single(s(""))),
                        auto_increment: true,
                    },
                ),
                Err(IdbError::InvalidAccess)
            );
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    53,
                    TxOp::CreateObjectStore {
                        store_id: next_store_id,
                        name: s("bad-auto-seq"),
                        key_path: Some(IdbKeyPath::Sequence(vec![s("a")])),
                        auto_increment: true,
                    },
                ),
                Err(IdbError::InvalidAccess)
            );
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    54,
                    TxOp::CreateIndex {
                        store_id: first_id,
                        index_id: 1,
                        name: s("bad-multi"),
                        key_path: IdbKeyPath::Sequence(vec![s("a"), s("b")]),
                        unique: false,
                        multi_entry: true,
                        backfill: Vec::new(),
                    },
                ),
                Err(IdbError::InvalidAccess)
            );
            // Same-name rename is a no-op; colliding rename returns Constraint.
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    55,
                    TxOp::RenameObjectStore {
                        store_id: first_id,
                        new_name: s("\u{FFFD}"),
                    },
                ),
                Ok(TxOpResult::Unit)
            );
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    56,
                    TxOp::RenameObjectStore {
                        store_id: first_id,
                        new_name: s(""),
                    },
                ),
                Err(IdbError::Constraint)
            );
            // Delete and recreate assigns a strictly larger id (never reused).
            run_op(
                e,
                client,
                tx,
                57,
                TxOp::DeleteObjectStore { store_id: first_id },
            )
            .unwrap();
            // Reject reusing a deleted store_id below next_store_id.
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    49,
                    TxOp::CreateObjectStore {
                        store_id: first_id,
                        name: s("stale-deleted-id"),
                        key_path: None,
                        auto_increment: false,
                    },
                ),
                Err(IdbError::Data)
            );
            let recreated = run_op(
                e,
                client,
                tx,
                58,
                TxOp::CreateObjectStore {
                    store_id: next_store_id,
                    name: s("temp"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap();
            let TxOpResult::ObjectStoreCreated(temp_meta) = recreated else {
                panic!("expected ObjectStoreCreated");
            };
            assert!(temp_meta.id > 6);
            run_op(
                e,
                client,
                tx,
                59,
                TxOp::RenameObjectStore {
                    store_id: temp_meta.id,
                    new_name: s("\u{FFFD}"),
                },
            )
            .unwrap();
        });
    assert_eq!(meta.version, 1);
    let actual_names: Vec<IdbString> = meta.object_stores.into_iter().map(|st| st.name).collect();
    assert_eq!(actual_names, expected_order);

    // Check `databases()` UTF-16 ordering across surrogate names.
    for (i, db_name) in [
        s("\u{FFFD}"),
        s("\u{1D11E}"),
        IdbString(vec![0xDC00, 0xD800]),
    ]
    .into_iter()
    .enumerate()
    {
        let (c, _) = open_and_upgrade(
            &mut engine,
            client,
            &sk,
            db_name,
            Some(1),
            100 + i as u64,
            |_, _, _| {},
        );
        let mut ev = Vec::new();
        engine.close_connection(client, c, &mut ev);
    }
    let mut ev = Vec::new();
    engine.databases(client, 200, &sk, &mut ev);
    let IdbEvent::DatabasesResult {
        result: Ok(list), ..
    } = &ev[0].event
    else {
        panic!("expected DatabasesResult Ok, got {ev:?}");
    };
    let listed_names: Vec<IdbString> = list.iter().map(|d| d.name.clone()).collect();
    assert_eq!(
        listed_names,
        vec![
            s("main"),
            s("\u{1D11E}"),
            IdbString(vec![0xDC00, 0xD800]),
            s("\u{FFFD}"),
        ]
    );
}

#[test]
fn versionchange_abort_and_close_during_upgrade() {
    let tmp = TempDir::new("upgrade-abort");
    let mut engine = IndexedDbEngine::new(Some(tmp.path()), DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);
    let mut events = Vec::new();

    // Abort initial open (old_version == 0): file must be deleted and absent from databases().
    engine.open_database(client, 1, &sk, s("ephemeral"), Some(2), &mut events);
    let IdbEvent::UpgradeNeeded {
        transaction_id: tx1,
        ..
    } = events[0].event
    else {
        panic!("expected UpgradeNeeded");
    };
    run_op(
        &mut engine,
        client,
        tx1,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
    )
    .unwrap();
    // Uncommitted new DB must not appear in `databases()`.
    events.clear();
    engine.databases(client, 3, &sk, &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::DatabasesResult {
            request_id: RequestId(3),
            result: Ok(vec![]),
        }
    );
    events.clear();
    engine.abort_transaction(client, tx1, IdbError::Abort, &mut events);
    assert_eq!(
        events,
        vec![
            TargetedEvent {
                client,
                reply: None,
                event: IdbEvent::TransactionAbort {
                    transaction_id: tx1,
                    error: IdbError::Abort,
                },
            },
            TargetedEvent {
                client,
                reply: Some(1),
                event: IdbEvent::OpenError {
                    request_id: RequestId(1),
                    error: IdbError::Abort,
                },
            },
        ]
    );
    assert!(db_file_names(&tmp.path()).is_empty());

    // Create committed v1, then abort upgrade 1 -> 2 and verify full rollback.
    let mut store_id = 0;
    let (c1, _) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("keep"),
        Some(1),
        10,
        |e, tx, _| {
            let TxOpResult::ObjectStoreCreated(meta) = run_op(
                e,
                client,
                tx,
                11,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("items"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap() else {
                panic!("expected store");
            };
            store_id = meta.id;
            run_op(
                e,
                client,
                tx,
                12,
                TxOp::Put {
                    store_id,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"v1".to_vec(),
                        blobs: vec![],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();
        },
    );
    events.clear();
    engine.close_connection(client, c1, &mut events);

    events.clear();
    engine.open_database(client, 20, &sk, s("keep"), Some(2), &mut events);
    let IdbEvent::UpgradeNeeded {
        transaction_id: tx2,
        ..
    } = events[0].event
    else {
        panic!("expected UpgradeNeeded");
    };
    run_op(
        &mut engine,
        client,
        tx2,
        21,
        TxOp::RenameObjectStore {
            store_id,
            new_name: s("renamed"),
        },
    )
    .unwrap();
    run_op(&mut engine, client, tx2, 22, TxOp::Clear { store_id }).unwrap();
    events.clear();
    engine.abort_transaction(client, tx2, IdbError::Constraint, &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::TransactionAbort {
            transaction_id: tx2,
            error: IdbError::Constraint,
        }
    );
    assert_eq!(
        events[1].event,
        IdbEvent::OpenError {
            request_id: RequestId(20),
            error: IdbError::Abort,
        }
    );

    events.clear();
    engine.open_database(client, 30, &sk, s("keep"), None, &mut events);
    let IdbEvent::OpenSuccess {
        connection_id: c2,
        metadata,
        ..
    } = &events[0].event
    else {
        panic!("expected OpenSuccess, got {events:?}");
    };
    assert_eq!(metadata.version, 1);
    assert_eq!(metadata.object_stores[0].name, s("items"));
    let c2 = *c2;
    events.clear();
    engine.begin_transaction(
        client,
        c2,
        1,
        IdbTransactionMode::ReadOnly,
        vec![store_id],
        &mut events,
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            TransactionId(1),
            31,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        ),
        Ok(TxOpResult::OptionalValue(Some(StoredValue::inline(
            b"v1".to_vec()
        ))))
    );
    engine.commit_transaction(client, TransactionId(1), &mut events);
    engine.close_connection(client, c2, &mut events);

    // Closing the connection inside onupgradeneeded still commits v3, then returns OpenError(Abort).
    events.clear();
    engine.open_database(client, 40, &sk, s("keep"), Some(3), &mut events);
    let IdbEvent::UpgradeNeeded {
        connection_id: c3,
        transaction_id: tx3,
        ..
    } = events[0].event
    else {
        panic!("expected UpgradeNeeded");
    };
    events.clear();
    engine.close_connection(client, c3, &mut events);
    assert!(events.is_empty());
    engine.commit_transaction(client, tx3, &mut events);
    assert_eq!(
        events,
        vec![
            TargetedEvent {
                client,
                reply: None,
                event: IdbEvent::TransactionComplete {
                    transaction_id: tx3,
                },
            },
            TargetedEvent {
                client,
                reply: Some(40),
                event: IdbEvent::OpenError {
                    request_id: RequestId(40),
                    error: IdbError::Abort,
                },
            },
        ]
    );
    events.clear();
    engine.databases(client, 41, &sk, &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::DatabasesResult {
            request_id: RequestId(41),
            result: Ok(vec![IdbDatabaseInfo {
                name: s("keep"),
                version: 3,
            }]),
        }
    );
}

#[test]
fn crud_autoincrement_and_savepoint_rollback() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);
    let mut auto_store = 0;
    let mut manual_store = 0;
    let (conn, _) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("crud"),
        Some(1),
        1,
        |e, tx, _| {
            if let TxOpResult::ObjectStoreCreated(m) = run_op(
                e,
                client,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("auto"),
                    key_path: None,
                    auto_increment: true,
                },
            )
            .unwrap()
            {
                auto_store = m.id;
            }
            if let TxOpResult::ObjectStoreCreated(m) = run_op(
                e,
                client,
                tx,
                3,
                TxOp::CreateObjectStore {
                    store_id: 2,
                    name: s("manual"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap()
            {
                manual_store = m.id;
            }
        },
    );

    let mut ev = Vec::new();
    let tx = TransactionId(1);
    engine.begin_transaction(
        client,
        conn,
        tx.0,
        IdbTransactionMode::ReadWrite,
        vec![auto_store, manual_store],
        &mut ev,
    );

    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            10,
            TxOp::Put {
                store_id: manual_store,
                record: RecordInput {
                    key: None,
                    value: b"nope".to_vec(),
                    blobs: vec![],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::Data)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            11,
            TxOp::Put {
                store_id: manual_store,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: vec![0_u8; MAX_IPC_PAYLOAD_BYTES + 1],
                    blobs: vec![],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::PayloadTooLarge)
    );

    let g1 = run_op(
        &mut engine,
        client,
        tx,
        12,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: None,
                value: b"one".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: true,
            },
        },
    )
    .unwrap();
    assert_eq!(g1, TxOpResult::Key(k_num(1.0)));

    // Failed `add` at explicit key 5.8 must roll back `next_key` via SAVEPOINT.
    run_op(
        &mut engine,
        client,
        tx,
        13,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: b"dup".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: true,
            },
        },
    )
    .unwrap_err();
    let g2 = run_op(
        &mut engine,
        client,
        tx,
        14,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: None,
                value: b"two".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    assert_eq!(g2, TxOpResult::Key(k_num(2.0)));

    // Explicit fractional key 5.8 advances generator to 6; smaller key 3 does not rewind it.
    run_op(
        &mut engine,
        client,
        tx,
        15,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: Some(k_num(5.8)),
                value: b"five-eight".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    run_op(
        &mut engine,
        client,
        tx,
        16,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: Some(k_num(3.0)),
                value: b"three".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    let g6 = run_op(
        &mut engine,
        client,
        tx,
        17,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: None,
                value: b"six".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    assert_eq!(g6, TxOpResult::Key(k_num(6.0)));

    let src = QuerySource::ObjectStore {
        store_id: auto_store,
    };
    // `count = Some(0)` means unlimited per W3C IndexedDB 3.0.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            18,
            TxOp::GetAllKeys {
                source: src,
                range: IdbKeyRange::unbounded(),
                count: Some(0),
            },
        ),
        Ok(TxOpResult::Keys(vec![
            k_num(1.0),
            k_num(2.0),
            k_num(3.0),
            k_num(5.8),
            k_num(6.0),
        ]))
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            19,
            TxOp::GetAll {
                source: src,
                range: IdbKeyRange::bound(k_num(2.0), k_num(6.0), true, false).unwrap(),
                count: Some(2),
            },
        ),
        Ok(TxOpResult::Values(vec![
            StoredValue::inline(b"three".to_vec()),
            StoredValue::inline(b"five-eight".to_vec()),
        ]))
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            20,
            TxOp::GetKey {
                source: src,
                range: IdbKeyRange::lower_bound(k_num(3.0), true),
            },
        ),
        Ok(TxOpResult::OptionalKey(Some(k_num(5.8))))
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            21,
            TxOp::Count {
                source: src,
                range: IdbKeyRange::unbounded(),
            },
        ),
        Ok(TxOpResult::Count(5))
    );

    // Exhaustion boundary at 2^53.
    let near_max = (MAX_KEY_GENERATOR_VALUE - 1) as f64;
    run_op(
        &mut engine,
        client,
        tx,
        22,
        TxOp::Put {
            store_id: auto_store,
            record: RecordInput {
                key: Some(k_num(near_max)),
                value: b"near".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            23,
            TxOp::Put {
                store_id: auto_store,
                record: RecordInput {
                    key: None,
                    value: b"at-max".to_vec(),
                    blobs: vec![],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        ),
        Ok(TxOpResult::Key(k_num(MAX_KEY_GENERATOR_VALUE as f64)))
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            24,
            TxOp::Put {
                store_id: auto_store,
                record: RecordInput {
                    key: None,
                    value: b"overflow".to_vec(),
                    blobs: vec![],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::Constraint)
    );

    // Range delete, scan_store_records, and clear.
    run_op(
        &mut engine,
        client,
        tx,
        25,
        TxOp::Delete {
            store_id: auto_store,
            range: IdbKeyRange::lower_bound(k_num(3.0), false),
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            26,
            TxOp::ScanStoreRecords {
                store_id: auto_store
            }
        ),
        Ok(TxOpResult::Records(vec![
            RecordEntry {
                key: k_num(1.0),
                value: b"one".to_vec(),
                blobs: vec![],
            },
            RecordEntry {
                key: k_num(2.0),
                value: b"two".to_vec(),
                blobs: vec![],
            },
        ]))
    );
    run_op(
        &mut engine,
        client,
        tx,
        27,
        TxOp::Clear {
            store_id: auto_store,
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            28,
            TxOp::Count {
                source: src,
                range: IdbKeyRange::unbounded(),
            },
        ),
        Ok(TxOpResult::Count(0))
    );
}

#[test]
fn indexes_unique_multientry_backfill_and_savepoint() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);
    let mut store_id = 0;
    let mut uniq_idx = 0;
    let mut tag_idx = 0;

    let (conn, meta) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("idx"),
        Some(1),
        1,
        |e, tx, _| {
            let TxOpResult::ObjectStoreCreated(st) = run_op(
                e,
                client,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("users"),
                    key_path: None,
                    auto_increment: true,
                },
            )
            .unwrap() else {
                panic!();
            };
            store_id = st.id;
            run_op(
                e,
                client,
                tx,
                3,
                TxOp::Put {
                    store_id,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"alice".to_vec(),
                        blobs: vec![],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();
            run_op(
                e,
                client,
                tx,
                4,
                TxOp::Put {
                    store_id,
                    record: RecordInput {
                        key: Some(k_num(2.0)),
                        value: b"bob".to_vec(),
                        blobs: vec![],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();

            // Conflicting unique backfill rolls back index creation atomically.
            assert_eq!(
                run_op(
                    e,
                    client,
                    tx,
                    5,
                    TxOp::CreateIndex {
                        store_id,
                        index_id: 1,
                        name: s("email"),
                        key_path: IdbKeyPath::Single(s("email")),
                        unique: true,
                        multi_entry: false,
                        backfill: vec![
                            IndexBackfillEntry {
                                primary_key: k_num(1.0),
                                keys: vec![k_str("same@example.test")],
                            },
                            IndexBackfillEntry {
                                primary_key: k_num(2.0),
                                keys: vec![k_str("same@example.test")],
                            },
                        ],
                    },
                ),
                Err(IdbError::Constraint)
            );
            // Same index name is still free because the failed CreateIndex rolled back.
            let TxOpResult::IndexCreated(u) = run_op(
                e,
                client,
                tx,
                6,
                TxOp::CreateIndex {
                    store_id,
                    index_id: 1,
                    name: s("email"),
                    key_path: IdbKeyPath::Single(s("email")),
                    unique: true,
                    multi_entry: false,
                    backfill: vec![
                        IndexBackfillEntry {
                            primary_key: k_num(1.0),
                            keys: vec![k_str("a@example.test")],
                        },
                        IndexBackfillEntry {
                            primary_key: k_num(2.0),
                            keys: vec![k_str("b@example.test")],
                        },
                    ],
                },
            )
            .unwrap() else {
                panic!();
            };
            uniq_idx = u.id;

            let TxOpResult::IndexCreated(t) = run_op(
                e,
                client,
                tx,
                7,
                TxOp::CreateIndex {
                    store_id,
                    index_id: 2,
                    name: s("tags_old"),
                    key_path: IdbKeyPath::Single(s("tags")),
                    unique: false,
                    multi_entry: true,
                    backfill: vec![],
                },
            )
            .unwrap() else {
                panic!();
            };
            tag_idx = t.id;
            run_op(
                e,
                client,
                tx,
                8,
                TxOp::PopulateIndex {
                    store_id,
                    index_id: tag_idx,
                    entries: vec![IndexBackfillEntry {
                        primary_key: k_num(1.0),
                        keys: vec![k_str("rust"), k_str("rust"), k_str("db")],
                    }],
                },
            )
            .unwrap();
            run_op(
                e,
                client,
                tx,
                9,
                TxOp::RenameIndex {
                    store_id,
                    index_id: tag_idx,
                    new_name: s("tags"),
                },
            )
            .unwrap();
        },
    );
    assert_eq!(meta.object_stores[0].indexes.len(), 2);
    assert_eq!(meta.object_stores[0].indexes[1].name, s("tags"));

    let mut ev = Vec::new();
    let tx = TransactionId(1);
    engine.begin_transaction(
        client,
        conn,
        tx.0,
        IdbTransactionMode::ReadWrite,
        vec![store_id],
        &mut ev,
    );

    // Overwriting pk=2 with pk=1's unique email must fail AND keep pk=2's old value & index entry
    // AND not advance `next_key` when inserting an explicit key fails.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            10,
            TxOp::Put {
                store_id,
                record: RecordInput {
                    key: Some(k_num(2.0)),
                    value: b"bob-corrupted".to_vec(),
                    blobs: vec![],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: uniq_idx,
                        keys: vec![IdbWireIndexKey::Exact(k_str("a@example.test"))],
                    }],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::Constraint)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            11,
            TxOp::Get {
                source: QuerySource::Index {
                    store_id,
                    index_id: uniq_idx,
                },
                range: IdbKeyRange::only(k_str("b@example.test")),
            },
        ),
        Ok(TxOpResult::OptionalValue(Some(StoredValue::inline(
            b"bob".to_vec()
        ))))
    );

    // Failed autoIncrement insert at unique index collision must roll back `next_key`.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            12,
            TxOp::Put {
                store_id,
                record: RecordInput {
                    key: None,
                    value: b"dup".to_vec(),
                    blobs: vec![],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: uniq_idx,
                        keys: vec![IdbWireIndexKey::Exact(k_str("a@example.test"))],
                    }],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::Constraint)
    );
    // Next successful autoIncrement still gets 3 (not 4), and duplicate keys inside one record
    // collapse without self-conflicting on the unique index.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            13,
            TxOp::Put {
                store_id,
                record: RecordInput {
                    key: None,
                    value: b"carol".to_vec(),
                    blobs: vec![],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: uniq_idx,
                        keys: vec![
                            IdbWireIndexKey::Exact(k_str("c@example.test")),
                            IdbWireIndexKey::Exact(k_str("c@example.test")),
                        ],
                    }],
                    no_overwrite: false,
                },
            },
        ),
        Ok(TxOpResult::Key(k_num(3.0)))
    );

    // Deduplicated multiEntry produced exactly 2 entries for pk=1 ("db", "rust").
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            14,
            TxOp::Count {
                source: QuerySource::Index {
                    store_id,
                    index_id: tag_idx,
                },
                range: IdbKeyRange::unbounded(),
            },
        ),
        Ok(TxOpResult::Count(2))
    );

    // Range-deleting pk 1..=2 clears their index entries while keeping pk=3.
    run_op(
        &mut engine,
        client,
        tx,
        15,
        TxOp::Delete {
            store_id,
            range: IdbKeyRange::bound(k_num(1.0), k_num(2.0), false, false).unwrap(),
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            16,
            TxOp::GetAllKeys {
                source: QuerySource::Index {
                    store_id,
                    index_id: uniq_idx,
                },
                range: IdbKeyRange::unbounded(),
                count: None,
            },
        ),
        Ok(TxOpResult::Keys(vec![k_num(3.0)]))
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            17,
            TxOp::Count {
                source: QuerySource::Index {
                    store_id,
                    index_id: tag_idx,
                },
                range: IdbKeyRange::unbounded(),
            },
        ),
        Ok(TxOpResult::Count(0))
    );
}

fn collect_index_cursor(
    engine: &mut IndexedDbEngine,
    client: ClientId,
    tx: TransactionId,
    cursor_id: u64,
    source: QuerySource,
    direction: IdbCursorDirection,
) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut req = cursor_id * 100;
    let first = run_op(
        engine,
        client,
        tx,
        req,
        TxOp::OpenCursor {
            cursor_id: CursorId(cursor_id),
            source,
            range: IdbKeyRange::unbounded(),
            direction,
            key_only: false,
        },
    )
    .unwrap();
    let TxOpResult::Cursor(mut current) = first else {
        panic!();
    };
    while let Some(CursorEntry {
        key, primary_key, ..
    }) = current
    {
        let decoded = key.decode().unwrap();
        let IdbKey::String(ref label) = decoded else {
            panic!();
        };
        out.push((label.to_string_lossy(), primary_key.as_number().unwrap()));
        req += 1;
        let TxOpResult::Cursor(next) = run_op(
            engine,
            client,
            tx,
            req,
            TxOp::CursorContinue {
                cursor_id: CursorId(cursor_id),
                key: None,
                primary_key: None,
            },
        )
        .unwrap() else {
            panic!();
        };
        current = next;
    }
    out
}

#[test]
fn cursors_four_directions_continue_primary_key_and_live_mutation() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let client = ClientId(1);
    let mut store_id = 0;
    let mut idx_id = 0;

    let (conn, _) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("cur"),
        Some(1),
        1,
        |e, tx, _| {
            let TxOpResult::ObjectStoreCreated(st) = run_op(
                e,
                client,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("items"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap() else {
                panic!();
            };
            store_id = st.id;
            let TxOpResult::IndexCreated(ix) = run_op(
                e,
                client,
                tx,
                3,
                TxOp::CreateIndex {
                    store_id,
                    index_id: 1,
                    name: s("by_group"),
                    key_path: IdbKeyPath::Single(s("g")),
                    unique: false,
                    multi_entry: false,
                    backfill: vec![],
                },
            )
            .unwrap() else {
                panic!();
            };
            idx_id = ix.id;
            for (req, (pk, group)) in [(1.0, "a"), (2.0, "a"), (1.5, "b"), (3.0, "b"), (2.5, "c")]
                .into_iter()
                .enumerate()
            {
                run_op(
                    e,
                    client,
                    tx,
                    10 + req as u64,
                    TxOp::Put {
                        store_id,
                        record: RecordInput {
                            key: Some(k_num(pk)),
                            value: format!("{group}-{pk}").into_bytes(),
                            blobs: vec![],
                            index_keys: vec![IdbWireIndexKeys {
                                index_id: idx_id,
                                keys: vec![IdbWireIndexKey::Exact(k_str(group))],
                            }],
                            no_overwrite: false,
                        },
                    },
                )
                .unwrap();
            }
        },
    );

    let mut ev = Vec::new();
    let tx = TransactionId(1);
    engine.begin_transaction(
        client,
        conn,
        tx.0,
        IdbTransactionMode::ReadWrite,
        vec![store_id],
        &mut ev,
    );
    let idx_src = QuerySource::Index {
        store_id,
        index_id: idx_id,
    };

    assert_eq!(
        collect_index_cursor(
            &mut engine,
            client,
            tx,
            1,
            idx_src,
            IdbCursorDirection::Next
        ),
        vec![
            ("a".into(), 1.0),
            ("a".into(), 2.0),
            ("b".into(), 1.5),
            ("b".into(), 3.0),
            ("c".into(), 2.5),
        ]
    );
    assert_eq!(
        collect_index_cursor(
            &mut engine,
            client,
            tx,
            2,
            idx_src,
            IdbCursorDirection::NextUnique
        ),
        vec![("a".into(), 1.0), ("b".into(), 1.5), ("c".into(), 2.5)]
    );
    assert_eq!(
        collect_index_cursor(
            &mut engine,
            client,
            tx,
            3,
            idx_src,
            IdbCursorDirection::Prev
        ),
        vec![
            ("c".into(), 2.5),
            ("b".into(), 3.0),
            ("b".into(), 1.5),
            ("a".into(), 2.0),
            ("a".into(), 1.0),
        ]
    );
    // W3C IndexedDB 3.0 §5.7: `prevunique` picks the smallest primary_key per group.
    assert_eq!(
        collect_index_cursor(
            &mut engine,
            client,
            tx,
            4,
            idx_src,
            IdbCursorDirection::PrevUnique
        ),
        vec![("c".into(), 2.5), ("b".into(), 1.5), ("a".into(), 1.0)]
    );

    // `continuePrimaryKey`, validation errors preserve cursor position, and `advance`.
    let cid = CursorId(10);
    run_op(
        &mut engine,
        client,
        tx,
        1000,
        TxOp::OpenCursor {
            cursor_id: cid,
            source: idx_src,
            range: IdbKeyRange::unbounded(),
            direction: IdbCursorDirection::Next,
            key_only: false,
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1001,
            TxOp::CursorAdvance {
                cursor_id: cid,
                count: 0
            }
        ),
        Err(IdbError::Data)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1002,
            TxOp::CursorContinue {
                cursor_id: cid,
                key: None,
                primary_key: Some(k_num(2.0)),
            },
        ),
        Err(IdbError::Data)
    );
    // Non-advancing target rejected without discarding the cursor.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1003,
            TxOp::CursorContinue {
                cursor_id: cid,
                key: Some(k_str("a")),
                primary_key: Some(k_num(1.0)),
            },
        ),
        Err(IdbError::Data)
    );
    let TxOpResult::Cursor(Some(stepped)) = run_op(
        &mut engine,
        client,
        tx,
        1004,
        TxOp::CursorContinue {
            cursor_id: cid,
            key: Some(k_str("b")),
            primary_key: Some(k_num(2.0)),
        },
    )
    .unwrap() else {
        panic!();
    };
    assert_eq!(stepped.key, k_str("b"));
    assert_eq!(stepped.primary_key, k_num(3.0));

    // Update current record via cursor and delete current record via cursor.
    run_op(
        &mut engine,
        client,
        tx,
        1005,
        TxOp::CursorUpdate {
            cursor_id: cid,
            value: b"updated".to_vec(),
            blobs: vec![],
            index_keys: vec![IndexKeys {
                index_id: idx_id,
                keys: vec![k_str("b")],
            }],
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1006,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id },
                range: IdbKeyRange::only(k_num(3.0)),
            },
        ),
        Ok(TxOpResult::OptionalValue(Some(StoredValue::inline(
            b"updated".to_vec()
        ))))
    );
    run_op(
        &mut engine,
        client,
        tx,
        1007,
        TxOp::CursorDelete { cursor_id: cid },
    )
    .unwrap();
    let TxOpResult::Cursor(Some(after_delete)) = run_op(
        &mut engine,
        client,
        tx,
        1008,
        TxOp::CursorContinue {
            cursor_id: cid,
            key: None,
            primary_key: None,
        },
    )
    .unwrap() else {
        panic!();
    };
    assert_eq!(after_delete.key, k_str("c"));

    // Key-only unique cursor forbids continuePrimaryKey, update, and delete.
    let key_cid = CursorId(11);
    let TxOpResult::Cursor(Some(first_key_only)) = run_op(
        &mut engine,
        client,
        tx,
        1009,
        TxOp::OpenCursor {
            cursor_id: key_cid,
            source: idx_src,
            range: IdbKeyRange::unbounded(),
            direction: IdbCursorDirection::NextUnique,
            key_only: true,
        },
    )
    .unwrap() else {
        panic!();
    };
    assert_eq!(first_key_only.value, None);
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1010,
            TxOp::CursorContinue {
                cursor_id: key_cid,
                key: Some(k_str("b")),
                primary_key: Some(k_num(1.5)),
            },
        ),
        Err(IdbError::InvalidAccess)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1011,
            TxOp::CursorUpdate {
                cursor_id: key_cid,
                value: b"x".to_vec(),
                blobs: vec![],
                index_keys: vec![],
            },
        ),
        Err(IdbError::InvalidState)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            1012,
            TxOp::CursorDelete { cursor_id: key_cid }
        ),
        Err(IdbError::InvalidState)
    );
    let TxOpResult::Cursor(Some(jumped)) = run_op(
        &mut engine,
        client,
        tx,
        1013,
        TxOp::CursorAdvance {
            cursor_id: key_cid,
            count: 2,
        },
    )
    .unwrap() else {
        panic!();
    };
    assert_eq!(jumped.key, k_str("c"));
}

#[test]
fn transaction_scheduling_parallel_readonly_and_fifo_write() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let c1_client = ClientId(1);
    let c2_client = ClientId(2);
    let mut store_a = 0;
    let mut store_b = 0;

    let (conn, _) = open_and_upgrade(
        &mut engine,
        c1_client,
        &sk,
        s("sched"),
        Some(1),
        1,
        |e, tx, _| {
            let TxOpResult::ObjectStoreCreated(a) = run_op(
                e,
                c1_client,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("a"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap() else {
                panic!();
            };
            let TxOpResult::ObjectStoreCreated(b) = run_op(
                e,
                c1_client,
                tx,
                3,
                TxOp::CreateObjectStore {
                    store_id: 2,
                    name: s("b"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap() else {
                panic!();
            };
            store_a = a.id;
            store_b = b.id;
            run_op(
                e,
                c1_client,
                tx,
                4,
                TxOp::Put {
                    store_id: store_a,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"init".to_vec(),
                        blobs: vec![],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();
        },
    );

    // Two concurrent readonly transactions interleave before either commits.
    let mut ev = Vec::new();
    let ro1 = TransactionId(1);
    let ro2 = TransactionId(2);
    let rw3 = TransactionId(3);
    let ro4 = TransactionId(4);
    engine.begin_transaction(
        c1_client,
        conn,
        ro1.0,
        IdbTransactionMode::ReadOnly,
        vec![store_a],
        &mut ev,
    );
    engine.begin_transaction(
        c1_client,
        conn,
        ro2.0,
        IdbTransactionMode::ReadOnly,
        vec![store_a],
        &mut ev,
    );
    assert!(ev.is_empty());

    assert!(
        run_op(
            &mut engine,
            c1_client,
            ro2,
            10,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: store_a },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .is_ok()
    );
    assert!(
        run_op(
            &mut engine,
            c1_client,
            ro1,
            11,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: store_a },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .is_ok()
    );

    // Queue rw3 and ro4 while ro1/ro2 are active: neither rw3 nor ro4 may execute yet.
    engine.begin_transaction(
        c1_client,
        conn,
        rw3.0,
        IdbTransactionMode::ReadWrite,
        vec![store_a],
        &mut ev,
    );
    engine.begin_transaction(
        c1_client,
        conn,
        ro4.0,
        IdbTransactionMode::ReadOnly,
        vec![store_a],
        &mut ev,
    );
    engine.submit_op(
        c1_client,
        ro4,
        13,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: store_a },
            range: IdbKeyRange::only(k_num(1.0)),
        },
        &mut ev,
    );
    engine.submit_op(
        c1_client,
        rw3,
        12,
        TxOp::Put {
            store_id: store_a,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: b"updated".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
        &mut ev,
    );
    assert!(ev.is_empty());

    // Authorization checks on ro1 and rogue client c2.
    assert_eq!(
        run_op(
            &mut engine,
            c1_client,
            ro1,
            14,
            TxOp::Clear { store_id: store_a }
        ),
        Err(IdbError::ReadOnly)
    );
    assert_eq!(
        run_op(
            &mut engine,
            c1_client,
            ro1,
            15,
            TxOp::Count {
                source: QuerySource::ObjectStore { store_id: store_b },
                range: IdbKeyRange::unbounded(),
            },
        ),
        Err(IdbError::NotFound)
    );
    assert_eq!(
        run_op(
            &mut engine,
            c2_client,
            ro1,
            16,
            TxOp::Count {
                source: QuerySource::ObjectStore { store_id: store_a },
                range: IdbKeyRange::unbounded(),
            }
        ),
        Err(IdbError::TransactionInactive)
    );

    // Committing only ro1 still holds the shared snapshot because ro2 is open.
    engine.commit_transaction(c1_client, ro1, &mut ev);
    assert_eq!(
        ev,
        vec![TargetedEvent {
            client: c1_client,
            reply: Some(ro1.0),
            event: IdbEvent::TransactionComplete {
                transaction_id: ro1
            },
        }]
    );
    // Committing ro2 releases rw3 (not ro4, even though ro4 submitted its op earlier).
    ev.clear();
    engine.commit_transaction(c1_client, ro2, &mut ev);
    assert_eq!(ev.len(), 2);
    assert_eq!(
        ev[0].event,
        IdbEvent::TransactionComplete {
            transaction_id: ro2
        }
    );
    assert_eq!(
        ev[1].event,
        IdbEvent::OpResult {
            transaction_id: rw3,
            request_id: RequestId(12),
            result: Ok(TxOpResult::Key(k_num(1.0))),
        }
    );
    // Committing rw3 releases ro4, which reads "updated".
    ev.clear();
    engine.commit_transaction(c1_client, rw3, &mut ev);
    assert_eq!(ev.len(), 2);
    assert_eq!(
        ev[0].event,
        IdbEvent::TransactionComplete {
            transaction_id: rw3
        }
    );
    assert_eq!(
        ev[1].event,
        IdbEvent::OpResult {
            transaction_id: ro4,
            request_id: RequestId(13),
            result: Ok(TxOpResult::OptionalValue(Some(StoredValue::inline(
                b"updated".to_vec()
            )))),
        }
    );
    ev.clear();
    engine.commit_transaction(c1_client, ro4, &mut ev);

    // Two readwrite transactions execute strictly in creation order regardless of op submission order.
    let w1 = TransactionId(20);
    let w2 = TransactionId(21);
    ev.clear();
    engine.begin_transaction(
        c1_client,
        conn,
        w1.0,
        IdbTransactionMode::ReadWrite,
        vec![store_a],
        &mut ev,
    );
    engine.begin_transaction(
        c1_client,
        conn,
        w2.0,
        IdbTransactionMode::ReadWrite,
        vec![store_a],
        &mut ev,
    );
    engine.submit_op(
        c1_client,
        w2,
        22,
        TxOp::Count {
            source: QuerySource::ObjectStore { store_id: store_a },
            range: IdbKeyRange::unbounded(),
        },
        &mut ev,
    );
    assert!(ev.is_empty(), "w2 must wait behind earlier-created w1");
    engine.abort_transaction(c1_client, w2, IdbError::Abort, &mut ev);
    assert_eq!(
        ev,
        vec![
            TargetedEvent {
                client: c1_client,
                reply: Some(22),
                event: IdbEvent::OpResult {
                    transaction_id: w2,
                    request_id: RequestId(22),
                    result: Err(IdbError::Abort),
                },
            },
            TargetedEvent {
                client: c1_client,
                reply: Some(w2.0),
                event: IdbEvent::TransactionAbort {
                    transaction_id: w2,
                    error: IdbError::Abort,
                },
            },
        ]
    );
    engine.commit_transaction(c1_client, w1, &mut ev);
    // Op submitted after commit fails with TransactionInactive.
    assert_eq!(
        run_op(
            &mut engine,
            c1_client,
            w1,
            23,
            TxOp::Clear { store_id: store_a }
        ),
        Err(IdbError::TransactionInactive)
    );
}

#[test]
fn connection_queue_versionchange_ack_blocked_and_delete() {
    let tmp = TempDir::new("conn-queue");
    let mut engine = IndexedDbEngine::new(Some(tmp.path()), DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let mut ev = Vec::new();

    // Deleting a non-existent database succeeds with old_version 0 and touches nothing on disk.
    engine.delete_database(c1, 1, &sk, s("missing"), &mut ev);
    assert_eq!(
        ev[0].event,
        IdbEvent::DeleteSuccess {
            request_id: RequestId(1),
            old_version: 0,
        }
    );
    assert!(!tmp.path().exists());

    // Case A: closing in response to VersionChange before ack avoids firing Blocked.
    let (conn1, _) = open_and_upgrade(&mut engine, c1, &sk, s("shared"), Some(1), 2, |_, _, _| {});
    ev.clear();
    engine.open_database(c2, 3, &sk, s("shared"), Some(2), &mut ev);
    assert_eq!(
        ev,
        vec![TargetedEvent {
            client: c1,
            reply: None,
            event: IdbEvent::VersionChange {
                connection_id: conn1,
                request_id: RequestId(3),
                old_version: 1,
                new_version: Some(2),
            },
        }]
    );
    ev.clear();
    engine.close_connection(c1, conn1, &mut ev);
    assert_eq!(ev.len(), 1);
    let IdbEvent::UpgradeNeeded {
        connection_id: conn2,
        transaction_id: tx2,
        old_version: 1,
        new_version: 2,
        ..
    } = ev[0].event
    else {
        panic!("expected immediate UpgradeNeeded without Blocked, got {ev:?}");
    };
    ev.clear();
    engine.commit_transaction(c2, tx2, &mut ev);

    // Case B: ack without closing emits Blocked once; queued open(v2) fails with Version after v3.
    ev.clear();
    engine.open_database(c1, 4, &sk, s("shared"), Some(3), &mut ev);
    engine.open_database(c1, 5, &sk, s("shared"), Some(2), &mut ev);
    assert!(
        matches!(ev[0].event, IdbEvent::VersionChange { connection_id, .. } if connection_id == conn2)
    );
    ev.clear();
    engine.ack_version_change(c2, conn2, RequestId(4), &mut ev);
    assert_eq!(
        ev,
        vec![TargetedEvent {
            client: c1,
            reply: None,
            event: IdbEvent::Blocked {
                request_id: RequestId(4),
                old_version: 2,
                new_version: Some(3),
            },
        }]
    );
    // Duplicate ack must not emit a second Blocked event.
    ev.clear();
    engine.ack_version_change(c2, conn2, RequestId(4), &mut ev);
    assert!(ev.is_empty());

    engine.close_connection(c2, conn2, &mut ev);
    let IdbEvent::UpgradeNeeded {
        connection_id: conn3,
        transaction_id: tx3,
        new_version: 3,
        ..
    } = ev[0].event
    else {
        panic!("expected UpgradeNeeded v3, got {ev:?}");
    };
    ev.clear();
    engine.commit_transaction(c1, tx3, &mut ev);
    assert_eq!(ev.len(), 3);
    assert_eq!(
        ev[2].event,
        IdbEvent::OpenError {
            request_id: RequestId(5),
            error: IdbError::Version,
        }
    );

    // delete_database waits for conn3, emits VersionChange(3 -> None), Blocked, then deletes file.
    ev.clear();
    engine.delete_database(c2, 6, &sk, s("shared"), &mut ev);
    assert_eq!(
        ev[0].event,
        IdbEvent::VersionChange {
            connection_id: conn3,
            request_id: RequestId(6),
            old_version: 3,
            new_version: None,
        }
    );
    ev.clear();
    engine.ack_version_change(c1, conn3, RequestId(6), &mut ev);
    assert_eq!(
        ev[0].event,
        IdbEvent::Blocked {
            request_id: RequestId(6),
            old_version: 3,
            new_version: None,
        }
    );
    ev.clear();
    engine.close_connection(c1, conn3, &mut ev);
    assert_eq!(
        ev[0].event,
        IdbEvent::DeleteSuccess {
            request_id: RequestId(6),
            old_version: 3,
        }
    );
    assert!(db_file_names(&tmp.path()).is_empty());
}

#[test]
fn forget_client_aborts_uncommitted_write_and_unblocks_waiter() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://example.test");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let mut store_id = 0;

    let (conn1, _) = open_and_upgrade(&mut engine, c1, &sk, s("live"), Some(1), 1, |e, tx, _| {
        let TxOpResult::ObjectStoreCreated(st) = run_op(
            e,
            c1,
            tx,
            2,
            TxOp::CreateObjectStore {
                store_id: 1,
                name: s("s"),
                key_path: None,
                auto_increment: false,
            },
        )
        .unwrap() else {
            panic!();
        };
        store_id = st.id;
    });

    let mut ev = Vec::new();
    engine.begin_transaction(
        c1,
        conn1,
        1,
        IdbTransactionMode::ReadWrite,
        vec![store_id],
        &mut ev,
    );
    run_op(
        &mut engine,
        c1,
        TransactionId(1),
        3,
        TxOp::Put {
            store_id,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: b"uncommitted".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    engine.open_database(c2, 4, &sk, s("live"), Some(2), &mut ev);
    ev.clear();

    engine.forget_client(c1, &mut ev);
    assert!(ev.iter().all(|e| e.client != c1));
    let IdbEvent::UpgradeNeeded {
        transaction_id: tx2,
        new_version: 2,
        ..
    } = ev[0].event
    else {
        panic!("expected c2 UpgradeNeeded, got {ev:?}");
    };
    assert_eq!(
        run_op(
            &mut engine,
            c2,
            tx2,
            5,
            TxOp::Count {
                source: QuerySource::ObjectStore { store_id },
                range: IdbKeyRange::unbounded(),
            },
        ),
        Ok(TxOpResult::Count(0))
    );
}

#[test]
fn persistence_catalog_rebuild_corrupt_recovery_newer_schema_and_lru() {
    let tmp = TempDir::new("persist-lru");
    let sk_a = origin_key("https://a.example");
    let sk_b = origin_key("https://b.example");
    let client = ClientId(1);

    {
        let mut engine = IndexedDbEngine::new(Some(tmp.path()), 2);
        for name in ["db1", "db2", "db3", "db4"] {
            let (c, _) = open_and_upgrade(
                &mut engine,
                client,
                &sk_a,
                s(name),
                Some(1),
                1,
                |e, tx, _| {
                    let TxOpResult::ObjectStoreCreated(st) = run_op(
                        e,
                        client,
                        tx,
                        2,
                        TxOp::CreateObjectStore {
                            store_id: 1,
                            name: s("s"),
                            key_path: None,
                            auto_increment: false,
                        },
                    )
                    .unwrap() else {
                        panic!();
                    };
                    run_op(
                        e,
                        client,
                        tx,
                        3,
                        TxOp::Put {
                            store_id: st.id,
                            record: RecordInput {
                                key: Some(k_str("k")),
                                value: name.as_bytes().to_vec(),
                                blobs: vec![],
                                index_keys: vec![],
                                no_overwrite: false,
                            },
                        },
                    )
                    .unwrap();
                },
            );
            let mut ev = Vec::new();
            engine.close_connection(client, c, &mut ev);
        }
        // LRU cap keeps at most 2 idle file-backed SQLite instances loaded.
        assert_eq!(engine.open_store_count(), 2);

        // Origin B with the same name is strictly isolated.
        let (cb, _) = open_and_upgrade(
            &mut engine,
            client,
            &sk_b,
            s("db1"),
            Some(5),
            4,
            |_, _, _| {},
        );
        let mut ev = Vec::new();
        engine.close_connection(client, cb, &mut ev);
    }

    // Corrupt `Catalog` with garbage and verify automatic rebuild from `db-*.sqlite`.
    std::fs::write(tmp.path().join("Catalog"), b"not a sqlite catalog").unwrap();
    {
        let mut engine = IndexedDbEngine::new(Some(tmp.path()), 2);
        let mut ev = Vec::new();
        engine.databases(client, 1, &sk_a, &mut ev);
        let IdbEvent::DatabasesResult {
            result: Ok(list), ..
        } = &ev[0].event
        else {
            panic!("expected rebuilt catalog list, got {ev:?}");
        };
        assert_eq!(list.len(), 4);
        assert!(tmp.path().join("Catalog.corrupt").exists());

        // Reopen an evicted database (`db1`) and confirm persisted row.
        ev.clear();
        engine.open_database(client, 2, &sk_a, s("db1"), None, &mut ev);
        let IdbEvent::OpenSuccess {
            connection_id: c,
            metadata,
            ..
        } = &ev[0].event
        else {
            panic!("expected OpenSuccess");
        };
        let store_id = metadata.object_stores[0].id;
        let c = *c;
        engine.begin_transaction(
            client,
            c,
            1,
            IdbTransactionMode::ReadOnly,
            vec![store_id],
            &mut ev,
        );
        assert_eq!(
            run_op(
                &mut engine,
                client,
                TransactionId(1),
                3,
                TxOp::Get {
                    source: QuerySource::ObjectStore { store_id },
                    range: IdbKeyRange::only(k_str("k")),
                },
            ),
            Ok(TxOpResult::OptionalValue(Some(StoredValue::inline(
                b"db1".to_vec()
            ))))
        );
        engine.commit_transaction(client, TransactionId(1), &mut ev);
        engine.close_connection(client, c, &mut ev);
    }

    // Corrupt one per-database file (`sk_b` / "db1"): isolated to `.corrupt`, restarts at version 0.
    let before_files = db_file_names(&tmp.path());
    assert_eq!(before_files.len(), 5);
    let target_file = {
        let conn = sql::rusqlite::Connection::open(tmp.path().join("Catalog")).unwrap();
        let sk_b_str = sk_b.serialize().unwrap();
        let fname: String = conn
            .query_row(
                "SELECT filename FROM databases WHERE storage_key = ?1",
                [sk_b_str],
                |row| row.get(0),
            )
            .unwrap();
        // Also tamper `sk_a` / "db2" version in Catalog to verify lazy reconciliation on open.
        conn.execute(
            "UPDATE databases SET version = 99 WHERE storage_key = ?1 AND name = ?2",
            sql::rusqlite::params![sk_a.serialize().unwrap(), s("db2").encode_sortable()],
        )
        .unwrap();
        fname
    };
    std::fs::write(tmp.path().join(&target_file), b"corrupt database bytes").unwrap();
    {
        let mut engine = IndexedDbEngine::new(Some(tmp.path()), 2);
        let mut ev = Vec::new();
        engine.open_database(client, 1, &sk_b, s("db1"), Some(1), &mut ev);
        assert!(matches!(
            ev[0].event,
            IdbEvent::UpgradeNeeded {
                old_version: 0,
                new_version: 1,
                ..
            }
        ));
        assert!(tmp.path().join(format!("{target_file}.corrupt")).exists());

        // Opening `db2` reconciles stale catalog version 99 back to committed version 1.
        ev.clear();
        engine.open_database(client, 2, &sk_a, s("db2"), None, &mut ev);
        assert!(matches!(
            &ev[0].event,
            IdbEvent::OpenSuccess { metadata, .. } if metadata.version == 1
        ));
        ev.clear();
        engine.databases(client, 3, &sk_a, &mut ev);
        let IdbEvent::DatabasesResult {
            result: Ok(list), ..
        } = &ev[0].event
        else {
            panic!();
        };
        assert_eq!(list.iter().find(|d| d.name == s("db2")).unwrap().version, 1);
    }

    // Newer schema version (`PRAGMA user_version = 99`) must fail with Unknown without deleting.
    let newer_file = {
        let conn = sql::rusqlite::Connection::open(tmp.path().join("Catalog")).unwrap();
        conn.query_row(
            "SELECT filename FROM databases WHERE storage_key = ?1 AND name = ?2",
            sql::rusqlite::params![sk_a.serialize().unwrap(), s("db3").encode_sortable()],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    {
        let conn = sql::rusqlite::Connection::open(tmp.path().join(&newer_file)).unwrap();
        conn.pragma_update(None, "user_version", 99_u32).unwrap();
    }
    let mut engine = IndexedDbEngine::new(Some(tmp.path()), 2);
    let mut ev = Vec::new();
    engine.open_database(client, 1, &sk_a, s("db3"), None, &mut ev);
    assert!(matches!(
        ev[0].event,
        IdbEvent::OpenError {
            error: IdbError::Unknown(_),
            ..
        }
    ));
    assert!(tmp.path().join(&newer_file).exists());
    assert!(!tmp.path().join(format!("{newer_file}.corrupt")).exists());
}

#[test]
fn in_memory_engine_never_evicts_committed_database() {
    let mut engine = IndexedDbEngine::new(None, 0);
    let sk = origin_key("https://mem.example");
    let client = ClientId(1);
    let (c, _) = open_and_upgrade(&mut engine, client, &sk, s("mem"), Some(2), 1, |_, _, _| {});
    let mut ev = Vec::new();
    engine.close_connection(client, c, &mut ev);
    assert_eq!(engine.open_store_count(), 1);
    engine.databases(client, 2, &sk, &mut ev);
    assert_eq!(
        ev[0].event,
        IdbEvent::DatabasesResult {
            request_id: RequestId(2),
            result: Ok(vec![IdbDatabaseInfo {
                name: s("mem"),
                version: 2,
            }]),
        }
    );
}

#[test]
fn context_background_thread_roundtrip_and_shutdown() {
    let log: Arc<Mutex<Vec<(ClientId, IdbEvent)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&log);
    let ctx = IndexedDbContext::new(
        None,
        Arc::new(move |client, event, _| {
            sink.lock().unwrap().push((client, event));
        }),
    );
    let sk = origin_key("https://ctx.example");
    let client = ClientId(7);

    ctx.open_database(client, 1, sk.clone(), s("bg"), Some(1));
    assert!(ctx.flush());
    let tx_id = {
        let guard = log.lock().unwrap();
        match guard[0].1 {
            IdbEvent::UpgradeNeeded { transaction_id, .. } => transaction_id,
            ref other => panic!("expected UpgradeNeeded, got {other:?}"),
        }
    };
    ctx.commit_transaction(client, tx_id);
    ctx.databases(client, 2, sk);
    assert!(ctx.flush());
    {
        let guard = log.lock().unwrap();
        assert_eq!(
            guard.last().unwrap().1,
            IdbEvent::DatabasesResult {
                request_id: RequestId(2),
                result: Ok(vec![IdbDatabaseInfo {
                    name: s("bg"),
                    version: 1,
                }]),
            }
        );
    }
    ctx.close();
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(5)));
}

#[test]
fn stale_index_id_generated_placeholders_backfill_barrier_and_cursor_cap() {
    let mut engine = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let sk = origin_key("https://stage4.example");
    let client = ClientId(1);
    let mut events = Vec::new();

    engine.open_database(client, 1, &sk, s("s4"), Some(1), &mut events);
    let IdbEvent::UpgradeNeeded {
        connection_id: conn,
        transaction_id: tx,
        ..
    } = events[0].event
    else {
        panic!("expected UpgradeNeeded");
    };
    run_op(
        &mut engine,
        client,
        tx,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("items"),
            key_path: Some(IdbKeyPath::Single(s("id"))),
            auto_increment: true,
        },
    )
    .unwrap();
    // Create and delete index_id = 1, then verify stale index_id = 1 is rejected.
    run_op(
        &mut engine,
        client,
        tx,
        3,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 1,
            name: s("temp"),
            key_path: IdbKeyPath::Single(s("id")),
            unique: false,
            multi_entry: false,
            backfill: vec![],
        },
    )
    .unwrap();
    run_op(
        &mut engine,
        client,
        tx,
        4,
        TxOp::DeleteIndex {
            store_id: 1,
            index_id: 1,
        },
    )
    .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            5,
            TxOp::CreateIndex {
                store_id: 1,
                index_id: 1,
                name: s("stale"),
                key_path: IdbKeyPath::Single(s("id")),
                unique: false,
                multi_entry: false,
                backfill: vec![],
            },
        ),
        Err(IdbError::Data)
    );
    // Single and compound generated primary-key placeholders.
    run_op(
        &mut engine,
        client,
        tx,
        6,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 2,
            name: s("by_id"),
            key_path: IdbKeyPath::Single(s("id")),
            unique: true,
            multi_entry: false,
            backfill: vec![],
        },
    )
    .unwrap();
    run_op(
        &mut engine,
        client,
        tx,
        7,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 3,
            name: s("by_id_tag"),
            key_path: IdbKeyPath::Sequence(vec![s("id"), s("tag")]),
            unique: false,
            multi_entry: false,
            backfill: vec![],
        },
    )
    .unwrap();
    let pk1 = run_op(
        &mut engine,
        client,
        tx,
        8,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: None,
                value: b"row1".to_vec(),
                blobs: vec![],
                index_keys: vec![
                    IdbWireIndexKeys {
                        index_id: 2,
                        keys: vec![IdbWireIndexKey::GeneratedPrimaryKey],
                    },
                    IdbWireIndexKeys {
                        index_id: 3,
                        keys: vec![IdbWireIndexKey::Array(vec![
                            IdbWireIndexKey::GeneratedPrimaryKey,
                            IdbWireIndexKey::Exact(k_str("alpha")),
                        ])],
                    },
                ],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    assert_eq!(pk1, TxOpResult::Key(k_num(1.0)));
    // Placeholder accompanied by an explicit key must be rejected with DataError.
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            9,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(99.0)),
                    value: b"bad".to_vec(),
                    blobs: vec![],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: 2,
                        keys: vec![IdbWireIndexKey::GeneratedPrimaryKey],
                    }],
                    no_overwrite: false,
                },
            },
        ),
        Err(IdbError::Data)
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            10,
            TxOp::GetKey {
                source: QuerySource::Index {
                    store_id: 1,
                    index_id: 2,
                },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        ),
        Ok(TxOpResult::OptionalKey(Some(k_num(1.0))))
    );
    let compound = IdbKey::Array(vec![IdbKey::Number(1.0), IdbKey::from_utf8("alpha")])
        .encode()
        .unwrap();
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            11,
            TxOp::GetKey {
                source: QuerySource::Index {
                    store_id: 1,
                    index_id: 3,
                },
                range: IdbKeyRange::only(compound),
            },
        ),
        Ok(TxOpResult::OptionalKey(Some(k_num(1.0))))
    );

    // Backfill barrier pauses subsequent ops and commit until PopulateIndex arrives.
    run_op(
        &mut engine,
        client,
        tx,
        12,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 4,
            name: s("by_tag"),
            key_path: IdbKeyPath::Single(s("tag")),
            unique: false,
            multi_entry: false,
            backfill: vec![],
        },
    )
    .unwrap();
    let scanned = run_op(
        &mut engine,
        client,
        tx,
        13,
        TxOp::ScanStoreRecords { store_id: 1 },
    )
    .unwrap();
    assert_eq!(
        scanned,
        TxOpResult::Records(vec![RecordEntry {
            key: k_num(1.0),
            value: b"row1".to_vec(),
            blobs: vec![],
        }])
    );
    events.clear();
    engine.submit_op(
        client,
        tx,
        14,
        TxOp::GetKey {
            source: QuerySource::Index {
                store_id: 1,
                index_id: 4,
            },
            range: IdbKeyRange::only(k_str("alpha")),
        },
        &mut events,
    );
    engine.commit_transaction(client, tx, &mut events);
    assert!(
        events.is_empty(),
        "ops and commit must stay paused behind the backfill barrier, got {events:?}"
    );
    engine.submit_op(
        client,
        tx,
        0,
        TxOp::PopulateIndex {
            store_id: 1,
            index_id: 4,
            entries: vec![IndexBackfillEntry {
                primary_key: k_num(1.0),
                keys: vec![k_str("alpha")],
            }],
        },
        &mut events,
    );
    assert_eq!(
        events[0].event,
        IdbEvent::OpResult {
            transaction_id: tx,
            request_id: RequestId(14),
            result: Ok(TxOpResult::OptionalKey(Some(k_num(1.0)))),
        }
    );
    assert_eq!(
        events[1].event,
        IdbEvent::TransactionComplete { transaction_id: tx }
    );
    assert!(matches!(events[2].event, IdbEvent::OpenSuccess { .. }));

    // Cursor cap rejects opening more than MAX_CURSORS_PER_TRANSACTION active cursors.
    events.clear();
    let rtx = TransactionId(1);
    engine.begin_transaction(
        client,
        conn,
        rtx.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    for i in 0..MAX_CURSORS_PER_TRANSACTION {
        let res = run_op(
            &mut engine,
            client,
            rtx,
            100 + i as u64,
            TxOp::OpenCursor {
                cursor_id: CursorId(1 + i as u64),
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::unbounded(),
                direction: IdbCursorDirection::Next,
                key_only: true,
            },
        )
        .unwrap();
        assert!(matches!(res, TxOpResult::Cursor(Some(_))));
    }
    let overflow = run_op(
        &mut engine,
        client,
        rtx,
        9_999,
        TxOp::OpenCursor {
            cursor_id: CursorId(9_999),
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::unbounded(),
            direction: IdbCursorDirection::Next,
            key_only: true,
        },
    );
    assert!(matches!(overflow, Err(IdbError::Unknown(_))));

    // Unique violation during barrier-tracked PopulateIndex aborts the upgrade tx.
    events.clear();
    engine.commit_transaction(client, rtx, &mut events);
    engine.close_connection(client, conn, &mut events);
    events.clear();
    engine.open_database(client, 50, &sk, s("s4"), Some(2), &mut events);
    let IdbEvent::UpgradeNeeded {
        transaction_id: tx2,
        ..
    } = events[0].event
    else {
        panic!("expected UpgradeNeeded v2");
    };
    run_op(
        &mut engine,
        client,
        tx2,
        51,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: None,
                value: b"row2".to_vec(),
                blobs: vec![],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    run_op(
        &mut engine,
        client,
        tx2,
        52,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 5,
            name: s("uniq_dup"),
            key_path: IdbKeyPath::Single(s("tag")),
            unique: true,
            multi_entry: false,
            backfill: vec![],
        },
    )
    .unwrap();
    run_op(
        &mut engine,
        client,
        tx2,
        53,
        TxOp::ScanStoreRecords { store_id: 1 },
    )
    .unwrap();
    events.clear();
    engine.submit_op(
        client,
        tx2,
        0,
        TxOp::PopulateIndex {
            store_id: 1,
            index_id: 5,
            entries: vec![
                IndexBackfillEntry {
                    primary_key: k_num(1.0),
                    keys: vec![k_str("dup")],
                },
                IndexBackfillEntry {
                    primary_key: k_num(2.0),
                    keys: vec![k_str("dup")],
                },
            ],
        },
        &mut events,
    );
    assert_eq!(
        events[0].event,
        IdbEvent::TransactionAbort {
            transaction_id: tx2,
            error: IdbError::Constraint,
        }
    );
}

fn read_all_blob_chunks(
    engine: &mut IndexedDbEngine,
    blob: &StoredBlobRef,
    chunk_size: usize,
) -> Result<Vec<u8>, protocol::blob::BlobError> {
    let Some(blob_number) = blob.blob_number else {
        assert_eq!(blob.size, 0);
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut offset = 0_u64;
    while offset < blob.size {
        let chunk =
            engine.read_blob_chunk(blob.instance_id, blob_number, blob.size, offset, chunk_size)?;
        assert!(!chunk.is_empty());
        offset += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn count_blob_rows(db_path: &std::path::Path) -> i64 {
    let conn = sql::rusqlite::Connection::open(db_path).unwrap();
    conn.query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))
        .unwrap()
}

fn list_all_files(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

#[test]
fn schema_v1_catalog_rebuild_and_v2_migration_preserve_existing_records() {
    use protocol::blob::WireFileInfo;
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new("v1-migrate");
    let dir = tmp.path();
    std::fs::create_dir_all(&dir).unwrap();
    let sk = origin_key("https://example.test/");
    let sk_str = sk.serialize().unwrap();
    let db_name = s("legacy");
    let encoded_name = db_name.encode_sortable();

    let mut hasher = Sha256::new();
    hasher.update((sk_str.len() as u64).to_le_bytes());
    hasher.update(sk_str.as_bytes());
    hasher.update(&encoded_name);
    let digest = hasher.finalize();
    let mut filename = String::from("db-");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut filename, "{byte:02x}");
    }
    filename.push_str(".sqlite");
    let db_path = dir.join(&filename);

    // Seed a genuine PRAGMA user_version = 1 database file without v2 blob tables.
    {
        let conn = sql::rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE db_meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                storage_key TEXT NOT NULL,
                name BLOB NOT NULL,
                version INTEGER NOT NULL,
                next_store_id INTEGER NOT NULL,
                next_index_id INTEGER NOT NULL
            );
            CREATE TABLE object_stores (
                id INTEGER PRIMARY KEY,
                name BLOB NOT NULL UNIQUE,
                key_path BLOB,
                auto_increment INTEGER NOT NULL CHECK (auto_increment IN (0, 1)),
                next_key INTEGER NOT NULL
            );
            CREATE TABLE indexes (
                id INTEGER PRIMARY KEY,
                store_id INTEGER NOT NULL,
                name BLOB NOT NULL,
                key_path BLOB NOT NULL,
                is_unique INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
                multi_entry INTEGER NOT NULL CHECK (multi_entry IN (0, 1)),
                UNIQUE (store_id, name)
            );
            CREATE TABLE records (
                row_id INTEGER PRIMARY KEY,
                store_id INTEGER NOT NULL,
                key BLOB NOT NULL,
                value BLOB NOT NULL,
                UNIQUE (store_id, key)
            );
            CREATE TABLE index_entries (
                index_id INTEGER NOT NULL,
                store_id INTEGER NOT NULL,
                is_unique INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
                index_key BLOB NOT NULL,
                primary_key BLOB NOT NULL,
                record_row_id INTEGER NOT NULL,
                PRIMARY KEY (index_id, index_key, primary_key)
            ) WITHOUT ROWID;
            PRAGMA user_version = 1;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO db_meta VALUES (1, ?1, ?2, 1, 2, 2)",
            sql::rusqlite::params![sk_str, encoded_name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO object_stores VALUES (1, ?1, NULL, 0, 1)",
            sql::rusqlite::params![s("items").encode_sortable()],
        )
        .unwrap();
        let kp = IdbKeyPath::Single(s("tag")).encode_blob().unwrap();
        conn.execute(
            "INSERT INTO indexes VALUES (1, 1, ?1, ?2, 0, 0)",
            sql::rusqlite::params![s("by_tag").encode_sortable(), kp],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO records (row_id, store_id, key, value) VALUES (1, 1, ?1, ?2)",
            sql::rusqlite::params![k_num(1.0).as_bytes(), b"old-v1".as_slice()],
        )
        .unwrap();
    }

    let client = ClientId(1);
    let mut engine = IndexedDbEngine::new(Some(dir.clone()), 0);
    let mut events = Vec::new();
    // Catalog rebuild with no Catalog file present must retain schema v1 databases.
    engine.databases(client, 1, &sk, &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::DatabasesResult {
            request_id: RequestId(1),
            result: Ok(vec![IdbDatabaseInfo {
                name: db_name.clone(),
                version: 1,
            }]),
        }
    );

    // Opening migrates v1 -> v2 in place and keeps pre-existing records intact.
    events.clear();
    engine.open_database(client, 2, &sk, db_name, Some(1), &mut events);
    let IdbEvent::OpenSuccess {
        connection_id: conn,
        ..
    } = events[0].event
    else {
        panic!("expected OpenSuccess, got {events:?}");
    };
    let tx = TransactionId(1);
    events.clear();
    engine.begin_transaction(
        client,
        conn,
        tx.0,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );
    assert_eq!(
        run_op(
            &mut engine,
            client,
            tx,
            3,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .unwrap(),
        TxOpResult::OptionalValue(Some(StoredValue::inline(b"old-v1".to_vec())))
    );

    // Store one non-empty File and one 0-byte Blob (0-byte must store blob_number = NULL).
    run_op(
        &mut engine,
        client,
        tx,
        4,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: Some(k_num(2.0)),
                value: b"with-blobs".to_vec(),
                blobs: vec![
                    BlobInput {
                        content_type: "text/plain".to_owned(),
                        file: Some(WireFileInfo {
                            name: "doc.txt".to_owned(),
                            last_modified: 1_700_000_000_000,
                        }),
                        data: b"migrated-file-body".to_vec(),
                    },
                    BlobInput {
                        content_type: "application/octet-stream".to_owned(),
                        file: None,
                        data: Vec::new(),
                    },
                ],
                index_keys: vec![IdbWireIndexKeys {
                    index_id: 1,
                    keys: vec![IdbWireIndexKey::Exact(k_str("t"))],
                }],
                no_overwrite: false,
            },
        },
    )
    .unwrap();

    // Verify Get, GetAll, ScanStoreRecords, ObjectStore cursor, and Index cursor all surface blobs.
    let TxOpResult::OptionalValue(Some(got)) = run_op(
        &mut engine,
        client,
        tx,
        5,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(2.0)),
        },
    )
    .unwrap() else {
        panic!("expected OptionalValue");
    };
    assert_eq!(got.value, b"with-blobs");
    assert_eq!(got.blobs.len(), 2);
    assert!(got.blobs[0].blob_number.is_some());
    assert_eq!(got.blobs[0].size, 18);
    assert_eq!(got.blobs[0].content_type, "text/plain");
    assert_eq!(
        got.blobs[0].file,
        Some(WireFileInfo {
            name: "doc.txt".to_owned(),
            last_modified: 1_700_000_000_000,
        })
    );
    assert_eq!(got.blobs[1].blob_number, None);
    assert_eq!(got.blobs[1].size, 0);
    assert_eq!(
        read_all_blob_chunks(&mut engine, &got.blobs[0], 5).unwrap(),
        b"migrated-file-body"
    );

    let TxOpResult::Values(all_vals) = run_op(
        &mut engine,
        client,
        tx,
        6,
        TxOp::GetAll {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::unbounded(),
            count: None,
        },
    )
    .unwrap() else {
        panic!("expected Values");
    };
    assert_eq!(all_vals.len(), 2);
    assert_eq!(all_vals[1].blobs, got.blobs);

    let TxOpResult::Records(scanned) = run_op(
        &mut engine,
        client,
        tx,
        7,
        TxOp::ScanStoreRecords { store_id: 1 },
    )
    .unwrap() else {
        panic!("expected Records");
    };
    assert_eq!(scanned[1].blobs, got.blobs);

    let TxOpResult::Cursor(Some(obj_cur)) = run_op(
        &mut engine,
        client,
        tx,
        8,
        TxOp::OpenCursor {
            cursor_id: CursorId(1),
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(2.0)),
            direction: IdbCursorDirection::Next,
            key_only: false,
        },
    )
    .unwrap() else {
        panic!("expected object store cursor");
    };
    assert_eq!(obj_cur.blobs, got.blobs);

    let TxOpResult::Cursor(Some(idx_cur)) = run_op(
        &mut engine,
        client,
        tx,
        9,
        TxOp::OpenCursor {
            cursor_id: CursorId(2),
            source: QuerySource::Index {
                store_id: 1,
                index_id: 1,
            },
            range: IdbKeyRange::only(k_str("t")),
            direction: IdbCursorDirection::Next,
            key_only: false,
        },
    )
    .unwrap() else {
        panic!("expected index cursor");
    };
    assert_eq!(idx_cur.blobs, got.blobs);

    for _ in 0..5 {
        engine.release_blob(got.blobs[0].instance_id, got.blobs[0].blob_number.unwrap());
    }
    assert_eq!(engine.active_blob_lease_count(), 0);
    events.clear();
    engine.commit_transaction(client, tx, &mut events);
    engine.close_connection(client, conn, &mut events);

    // Exactly one row exists in `blobs` (0-byte blob did not allocate a row) and version is 2.
    assert_eq!(engine.open_store_count(), 0);
    let raw = sql::rusqlite::Connection::open(&db_path).unwrap();
    let user_version: u32 = raw
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(user_version, 2);
    drop(raw);
    assert_eq!(count_blob_rows(&db_path), 1);
}

#[test]
fn schema_v2_blobs_savepoint_abort_high_water_and_deferred_gc_disk_and_memory() {
    use protocol::blob::BlobError;

    for on_disk in [true, false] {
        let tmp = on_disk.then(|| TempDir::new("blob-gc"));
        let dir = tmp.as_ref().map(TempDir::path);
        let sk = origin_key("https://gc.test/");
        let client = ClientId(1);
        let mut engine = IndexedDbEngine::new(dir.clone(), 0);
        let mut next_tx = 1_u64;
        let mut events = Vec::new();

        let (conn, _) =
            open_and_upgrade(&mut engine, client, &sk, s("db"), Some(1), 1, |e, tx, _| {
                run_op(
                    e,
                    client,
                    tx,
                    10,
                    TxOp::CreateObjectStore {
                        store_id: 1,
                        name: s("s"),
                        key_path: None,
                        auto_increment: false,
                    },
                )
                .unwrap();
                run_op(
                    e,
                    client,
                    tx,
                    11,
                    TxOp::CreateIndex {
                        store_id: 1,
                        index_id: 1,
                        name: s("uniq"),
                        key_path: IdbKeyPath::Single(s("u")),
                        unique: true,
                        multi_entry: false,
                        backfill: vec![],
                    },
                )
                .unwrap();
                run_op(
                    e,
                    client,
                    tx,
                    12,
                    TxOp::CreateObjectStore {
                        store_id: 2,
                        name: s("drop_me"),
                        key_path: None,
                        auto_increment: false,
                    },
                )
                .unwrap();
            });
        let mut next_req = 20_u64;

        let blob_in = |bytes: &[u8]| BlobInput {
            content_type: "application/octet-stream".to_owned(),
            file: None,
            data: bytes.to_vec(),
        };

        // 1. Write two records and verify payload size cap includes blob bytes.
        let tx = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx.0,
            IdbTransactionMode::ReadWrite,
            vec![1, 2],
            &mut events,
        );
        let too_big = run_op(
            &mut engine,
            client,
            tx,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(99.0)),
                    value: vec![1; 16],
                    blobs: vec![BlobInput {
                        content_type: String::new(),
                        file: None,
                        data: vec![0; MAX_IPC_PAYLOAD_BYTES],
                    }],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        );
        next_req += 1;
        assert_eq!(too_big, Err(IdbError::PayloadTooLarge));

        run_op(
            &mut engine,
            client,
            tx,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: b"r1".to_vec(),
                    blobs: vec![blob_in(b"alpha-payload")],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: 1,
                        keys: vec![IdbWireIndexKey::Exact(k_str("u1"))],
                    }],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        next_req += 1;
        run_op(
            &mut engine,
            client,
            tx,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(2.0)),
                    value: b"r2".to_vec(),
                    blobs: vec![blob_in(b"beta-payload")],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: 1,
                        keys: vec![IdbWireIndexKey::Exact(k_str("u2"))],
                    }],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        next_req += 1;

        // 2. SAVEPOINT rollback on unique-index violation while overwriting key 1 keeps alpha-payload intact.
        let conflict = run_op(
            &mut engine,
            client,
            tx,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: b"r1-bad".to_vec(),
                    blobs: vec![blob_in(b"should-rollback")],
                    index_keys: vec![IdbWireIndexKeys {
                        index_id: 1,
                        keys: vec![IdbWireIndexKey::Exact(k_str("u2"))],
                    }],
                    no_overwrite: false,
                },
            },
        );
        next_req += 1;
        assert_eq!(conflict, Err(IdbError::Constraint));
        let TxOpResult::OptionalValue(Some(v1)) = run_op(
            &mut engine,
            client,
            tx,
            next_req,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .unwrap() else {
            panic!("expected key 1");
        };
        next_req += 1;
        let b1 = v1.blobs[0].clone();
        let b1_num = b1.blob_number.unwrap();
        assert_eq!(
            read_all_blob_chunks(&mut engine, &b1, 4).unwrap(),
            b"alpha-payload"
        );
        assert_eq!(
            engine.read_blob_chunk(b1.instance_id, b1_num, b1.size, b1.size + 1, 4),
            Err(BlobError::OutOfRange)
        );
        assert_eq!(
            engine.read_blob_chunk(b1.instance_id, b1_num, b1.size + 1, 0, 4),
            Err(BlobError::NotReadable)
        );
        events.clear();
        engine.commit_transaction(client, tx, &mut events);

        // 3. Overwrite key 1 while `b1` is pinned, then abort: `b1` must survive release.
        let tx_abort = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx_abort.0,
            IdbTransactionMode::ReadWrite,
            vec![1],
            &mut events,
        );
        run_op(
            &mut engine,
            client,
            tx_abort,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: b"r1-aborted".to_vec(),
                    blobs: vec![blob_in(b"aborted-bytes")],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        next_req += 1;
        // Also test anti-aliasing: write & read uncommitted key 3, then abort `tx_abort`.
        run_op(
            &mut engine,
            client,
            tx_abort,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(3.0)),
                    value: b"r3-secret".to_vec(),
                    blobs: vec![blob_in(b"secret1234")],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        next_req += 1;
        let TxOpResult::OptionalValue(Some(v3_uncommitted)) = run_op(
            &mut engine,
            client,
            tx_abort,
            next_req,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(3.0)),
            },
        )
        .unwrap() else {
            panic!("expected uncommitted key 3");
        };
        next_req += 1;
        let stale_ref = v3_uncommitted.blobs[0].clone();
        events.clear();
        engine.abort_transaction(client, tx_abort, IdbError::Abort, &mut events);

        // Uncommitted ref retrieved before abort remains readable as a detached
        // snapshot, and a subsequent write of identical size still receives a
        // strictly larger `blob_number` (no aliasing).
        assert_eq!(
            engine.read_blob_chunk(
                stale_ref.instance_id,
                stale_ref.blob_number.unwrap(),
                stale_ref.size,
                0,
                10,
            ),
            Ok(b"secret1234".to_vec())
        );
        let tx_after = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx_after.0,
            IdbTransactionMode::ReadWrite,
            vec![1],
            &mut events,
        );
        run_op(
            &mut engine,
            client,
            tx_after,
            next_req,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(3.0)),
                    value: b"r3-fresh".to_vec(),
                    blobs: vec![blob_in(b"other56789")],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        next_req += 1;
        let TxOpResult::OptionalValue(Some(v3_fresh)) = run_op(
            &mut engine,
            client,
            tx_after,
            next_req,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(3.0)),
            },
        )
        .unwrap() else {
            panic!("expected fresh key 3");
        };
        next_req += 1;
        assert!(v3_fresh.blobs[0].blob_number.unwrap() > stale_ref.blob_number.unwrap());
        assert_eq!(
            engine.read_blob_chunk(
                stale_ref.instance_id,
                stale_ref.blob_number.unwrap(),
                stale_ref.size,
                0,
                10,
            ),
            Ok(b"secret1234".to_vec())
        );
        engine.release_blob(stale_ref.instance_id, stale_ref.blob_number.unwrap());
        assert_eq!(
            engine.read_blob_chunk(
                stale_ref.instance_id,
                stale_ref.blob_number.unwrap(),
                stale_ref.size,
                0,
                10,
            ),
            Err(BlobError::NotReadable)
        );
        engine.release_blob(
            v3_fresh.blobs[0].instance_id,
            v3_fresh.blobs[0].blob_number.unwrap(),
        );
        events.clear();
        engine.commit_transaction(client, tx_after, &mut events);

        // Release `b1` after the aborted overwrite: key 1's blob row must STILL exist and be readable.
        engine.release_blob(b1.instance_id, b1_num);
        let tx_check = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx_check.0,
            IdbTransactionMode::ReadWrite,
            vec![1],
            &mut events,
        );
        let TxOpResult::OptionalValue(Some(v1_again)) = run_op(
            &mut engine,
            client,
            tx_check,
            next_req,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .unwrap() else {
            panic!("expected key 1 intact");
        };
        next_req += 1;
        let b1_pinned = v1_again.blobs[0].clone();
        assert_eq!(
            read_all_blob_chunks(&mut engine, &b1_pinned, 6).unwrap(),
            b"alpha-payload"
        );

        // 4. Delete key 1 (pinned -> deferred GC) and key 2 + 3 (unpinned -> immediate delete in savepoint).
        run_op(
            &mut engine,
            client,
            tx_check,
            next_req,
            TxOp::Delete {
                store_id: 1,
                range: IdbKeyRange::only(k_num(1.0)),
            },
        )
        .unwrap();
        next_req += 1;
        run_op(
            &mut engine,
            client,
            tx_check,
            next_req,
            TxOp::Clear { store_id: 1 },
        )
        .unwrap();
        next_req += 1;
        events.clear();
        engine.commit_transaction(client, tx_check, &mut events);

        // Pinned `b1_pinned` remains readable after Clear + Commit.
        assert_eq!(
            read_all_blob_chunks(&mut engine, &b1_pinned, 16).unwrap(),
            b"alpha-payload"
        );

        // Release `b1_pinned` while a readonly transaction holds a snapshot; GC flushes once it completes.
        let tx_ro = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx_ro.0,
            IdbTransactionMode::ReadOnly,
            vec![1],
            &mut events,
        );
        assert_eq!(
            run_op(
                &mut engine,
                client,
                tx_ro,
                next_req,
                TxOp::Count {
                    source: QuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::unbounded(),
                },
            )
            .unwrap(),
            TxOpResult::Count(0)
        );
        next_req += 1;
        engine.release_blob(b1_pinned.instance_id, b1_pinned.blob_number.unwrap());
        assert_eq!(engine.active_blob_lease_count(), 0);
        events.clear();
        engine.commit_transaction(client, tx_ro, &mut events);

        // 5. delete_object_store cleans up inactive blobs inside store 2.
        let tx_s2 = TransactionId(next_tx);
        next_tx += 1;
        engine.begin_transaction(
            client,
            conn,
            tx_s2.0,
            IdbTransactionMode::ReadWrite,
            vec![2],
            &mut events,
        );
        run_op(
            &mut engine,
            client,
            tx_s2,
            next_req,
            TxOp::Put {
                store_id: 2,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: b"s2".to_vec(),
                    blobs: vec![blob_in(b"store2-blob")],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
        events.clear();
        engine.commit_transaction(client, tx_s2, &mut events);
        engine.close_connection(client, conn, &mut events);

        let (conn2, _) = open_and_upgrade(
            &mut engine,
            client,
            &sk,
            s("db"),
            Some(2),
            900,
            |e, tx, _| {
                run_op(e, client, tx, 901, TxOp::DeleteObjectStore { store_id: 2 }).unwrap();
            },
        );
        engine.close_connection(client, conn2, &mut events);

        if let Some(dir) = &dir {
            assert_eq!(engine.open_store_count(), 0);
            let files = db_file_names(dir);
            assert_eq!(files.len(), 1);
            assert_eq!(count_blob_rows(&dir.join(&files[0])), 0);
        }
        assert_eq!(engine.active_blob_lease_count(), 0);
        let _ = next_tx;
    }
}

#[test]
fn schema_v2_orphan_sweep_retired_delete_startup_cleanup_and_lru_lazy_reopen() {
    use protocol::blob::BlobError;

    let tmp = TempDir::new("blob-lifecycle");
    let dir = tmp.path();
    std::fs::create_dir_all(&dir).unwrap();
    // Stray retired artifacts left from a simulated crash must be swept on startup.
    let stray_db = dir.join("db-deadbeef.deleted-7.sqlite");
    let stray_journal = dir.join("db-deadbeef.deleted-7.sqlite-journal");
    std::fs::write(&stray_db, b"junk").unwrap();
    std::fs::write(&stray_journal, b"junk").unwrap();

    let sk = origin_key("https://life.test/");
    let client = ClientId(1);
    let mut engine = IndexedDbEngine::new(Some(dir.clone()), 0);
    assert!(!stray_db.exists());
    assert!(!stray_journal.exists());

    let (conn, _) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("main"),
        Some(1),
        1,
        |e, tx, _| {
            run_op(
                e,
                client,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("s"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap();
            run_op(
                e,
                client,
                tx,
                3,
                TxOp::Put {
                    store_id: 1,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"v".to_vec(),
                        blobs: vec![BlobInput {
                            content_type: "text/plain".to_owned(),
                            file: None,
                            data: b"evict-and-reopen-data".to_vec(),
                        }],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();
        },
    );
    let mut events = Vec::new();
    let tx1 = TransactionId(1);
    engine.begin_transaction(
        client,
        conn,
        tx1.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    let TxOpResult::OptionalValue(Some(val)) = run_op(
        &mut engine,
        client,
        tx1,
        4,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap() else {
        panic!("expected blob record");
    };
    let pinned = val.blobs[0].clone();
    events.clear();
    engine.commit_transaction(client, tx1, &mut events);

    // Delete the record while `pinned` stays active, then close so `max_idle_dbs = 0` evicts it.
    let tx2 = TransactionId(2);
    engine.begin_transaction(
        client,
        conn,
        tx2.0,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );
    run_op(&mut engine, client, tx2, 5, TxOp::Clear { store_id: 1 }).unwrap();
    events.clear();
    engine.commit_transaction(client, tx2, &mut events);
    engine.close_connection(client, conn, &mut events);
    assert_eq!(engine.open_store_count(), 0);

    // Lazy reopen after LRU eviction serves the unlinked pinned blob without sweeping it.
    assert_eq!(
        read_all_blob_chunks(&mut engine, &pinned, 7).unwrap(),
        b"evict-and-reopen-data"
    );
    assert_eq!(engine.open_store_count(), 0);

    // Reopening the database through `open_database` while `pinned` stays active
    // must NOT sweep the unlinked pinned row during `ensure_store_loaded`.
    events.clear();
    engine.open_database(client, 6, &sk, s("main"), Some(1), &mut events);
    let IdbEvent::OpenSuccess {
        connection_id: conn_mid,
        ..
    } = events[0].event
    else {
        panic!("expected mid-lease OpenSuccess");
    };
    events.clear();
    engine.close_connection(client, conn_mid, &mut events);
    assert_eq!(engine.open_store_count(), 0);
    assert_eq!(
        read_all_blob_chunks(&mut engine, &pinned, 7).unwrap(),
        b"evict-and-reopen-data"
    );

    // Releasing the final lease while evicted lazily reopens and removes the deferred blob row.
    let db_path = dir.join(&db_file_names(&dir)[0]);
    assert_eq!(count_blob_rows(&db_path), 1);
    engine.release_blob(pinned.instance_id, pinned.blob_number.unwrap());
    assert_eq!(count_blob_rows(&db_path), 0);

    // Inject an orphan row directly while closed; reopening with zero active leases sweeps it.
    {
        let raw = sql::rusqlite::Connection::open(&db_path).unwrap();
        raw.execute(
            "INSERT INTO blobs (blob_number, data) VALUES (999, X'DEADBEEF')",
            [],
        )
        .unwrap();
    }
    assert_eq!(count_blob_rows(&db_path), 1);

    events.clear();
    engine.open_database(client, 10, &sk, s("main"), Some(1), &mut events);
    let IdbEvent::OpenSuccess {
        connection_id: conn2,
        ..
    } = events[0].event
    else {
        panic!("expected reopen OpenSuccess");
    };
    let tx3 = TransactionId(3);
    engine.begin_transaction(
        client,
        conn2,
        tx3.0,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );
    run_op(
        &mut engine,
        client,
        tx3,
        11,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: b"survive-delete".to_vec(),
                blobs: vec![BlobInput {
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: b"retired-disk-blob".to_vec(),
                }],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    let TxOpResult::OptionalValue(Some(ret_val)) = run_op(
        &mut engine,
        client,
        tx3,
        12,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap() else {
        panic!("expected blob before delete");
    };
    let retired_ref = ret_val.blobs[0].clone();
    events.clear();
    engine.commit_transaction(client, tx3, &mut events);
    engine.close_connection(client, conn2, &mut events);
    // Orphan row 999 was swept on open, leaving only `retired-disk-blob`.
    assert_eq!(count_blob_rows(&db_path), 1);

    // deleteDatabase while `retired_ref` is active renames the file to `*.deleted-*.sqlite`.
    events.clear();
    engine.delete_database(client, 13, &sk, s("main"), &mut events);
    assert_eq!(
        events[0].event,
        IdbEvent::DeleteSuccess {
            request_id: RequestId(13),
            old_version: 1,
        }
    );
    assert_eq!(engine.retired_db_count(), 1);
    assert!(!db_path.exists());
    let retired_files: Vec<String> = list_all_files(&dir)
        .into_iter()
        .filter(|n| n.contains(".deleted-"))
        .collect();
    assert_eq!(retired_files.len(), 1);

    // Immediately recreating the same DB name yields a fresh empty DB with a distinct DbInstanceId.
    let (conn_new, meta_new) = open_and_upgrade(
        &mut engine,
        client,
        &sk,
        s("main"),
        Some(1),
        14,
        |e, tx, _| {
            run_op(
                e,
                client,
                tx,
                15,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("s"),
                    key_path: None,
                    auto_increment: false,
                },
            )
            .unwrap();
            run_op(
                e,
                client,
                tx,
                16,
                TxOp::Put {
                    store_id: 1,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"new".to_vec(),
                        blobs: vec![BlobInput {
                            content_type: "text/plain".to_owned(),
                            file: None,
                            data: b"brand-new-payload".to_vec(),
                        }],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
            )
            .unwrap();
        },
    );
    assert_eq!(meta_new.version, 1);
    let tx4 = TransactionId(4);
    engine.begin_transaction(
        client,
        conn_new,
        tx4.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    let TxOpResult::OptionalValue(Some(new_val)) = run_op(
        &mut engine,
        client,
        tx4,
        17,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap() else {
        panic!("expected new db record");
    };
    let new_ref = new_val.blobs[0].clone();
    assert_ne!(new_ref.instance_id, retired_ref.instance_id);
    assert_eq!(
        read_all_blob_chunks(&mut engine, &retired_ref, 6).unwrap(),
        b"retired-disk-blob"
    );
    assert_eq!(
        read_all_blob_chunks(&mut engine, &new_ref, 6).unwrap(),
        b"brand-new-payload"
    );
    // Dropping the final retired lease removes the `.deleted-` file from disk.
    engine.release_blob(retired_ref.instance_id, retired_ref.blob_number.unwrap());
    assert_eq!(engine.retired_db_count(), 0);
    assert!(
        list_all_files(&dir)
            .into_iter()
            .all(|n| !n.contains(".deleted-"))
    );
    assert_eq!(
        engine.read_blob_chunk(
            retired_ref.instance_id,
            retired_ref.blob_number.unwrap(),
            retired_ref.size,
            0,
            4,
        ),
        Err(BlobError::NotReadable)
    );
    engine.release_blob(new_ref.instance_id, new_ref.blob_number.unwrap());
    events.clear();
    engine.commit_transaction(client, tx4, &mut events);
    engine.close_connection(client, conn_new, &mut events);

    // Tampered SQLite blob row length after eviction fails `expected_size` check.
    let (conn3, _) = {
        events.clear();
        engine.open_database(client, 20, &sk, s("main"), Some(1), &mut events);
        match &events[0].event {
            IdbEvent::OpenSuccess {
                connection_id,
                metadata,
                ..
            } => (*connection_id, metadata.clone()),
            other => panic!("expected OpenSuccess, got {other:?}"),
        }
    };
    let tx5 = TransactionId(5);
    engine.begin_transaction(
        client,
        conn3,
        tx5.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    let TxOpResult::OptionalValue(Some(tamper_val)) = run_op(
        &mut engine,
        client,
        tx5,
        21,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap() else {
        panic!("expected blob to tamper");
    };
    let tamper_ref = tamper_val.blobs[0].clone();
    events.clear();
    engine.commit_transaction(client, tx5, &mut events);
    engine.close_connection(client, conn3, &mut events);
    {
        let raw = sql::rusqlite::Connection::open(&db_path).unwrap();
        raw.execute(
            "UPDATE blobs SET data = X'0102' WHERE blob_number = ?1",
            sql::rusqlite::params![tamper_ref.blob_number.unwrap()],
        )
        .unwrap();
    }
    assert_eq!(
        engine.read_blob_chunk(
            tamper_ref.instance_id,
            tamper_ref.blob_number.unwrap(),
            tamper_ref.size,
            0,
            2,
        ),
        Err(BlobError::NotReadable)
    );
    engine.release_blob(tamper_ref.instance_id, tamper_ref.blob_number.unwrap());

    // In-memory deleteDatabase retains DatabaseStore until the final active lease releases.
    let mut mem = IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS);
    let (mc, _) = open_and_upgrade(&mut mem, client, &sk, s("m"), Some(1), 1, |e, tx, _| {
        run_op(
            e,
            client,
            tx,
            2,
            TxOp::CreateObjectStore {
                store_id: 1,
                name: s("s"),
                key_path: None,
                auto_increment: false,
            },
        )
        .unwrap();
        run_op(
            e,
            client,
            tx,
            3,
            TxOp::Put {
                store_id: 1,
                record: RecordInput {
                    key: Some(k_num(1.0)),
                    value: b"m".to_vec(),
                    blobs: vec![BlobInput {
                        content_type: "text/plain".to_owned(),
                        file: None,
                        data: b"memory-retired".to_vec(),
                    }],
                    index_keys: vec![],
                    no_overwrite: false,
                },
            },
        )
        .unwrap();
    });
    events.clear();
    mem.begin_transaction(
        client,
        mc,
        1,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    let TxOpResult::OptionalValue(Some(mv)) = run_op(
        &mut mem,
        client,
        TransactionId(1),
        4,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap() else {
        panic!("expected mem blob");
    };
    let mref = mv.blobs[0].clone();
    events.clear();
    mem.commit_transaction(client, TransactionId(1), &mut events);
    mem.close_connection(client, mc, &mut events);
    events.clear();
    mem.delete_database(client, 5, &sk, s("m"), &mut events);
    assert_eq!(mem.retired_db_count(), 1);
    assert_eq!(
        read_all_blob_chunks(&mut mem, &mref, 5).unwrap(),
        b"memory-retired"
    );
    mem.release_blob(mref.instance_id, mref.blob_number.unwrap());
    assert_eq!(mem.retired_db_count(), 0);

    // IndexedDbContext background-thread round-trip and post-close ShuttingDown result.
    let captured: Arc<Mutex<Vec<IdbEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let ctx = IndexedDbContext::new(
        None,
        Arc::new(move |_, ev, _| sink.lock().unwrap().push(ev)),
    );
    ctx.open_database(client, 1, sk, s("ctx"), Some(1));
    assert!(ctx.flush());
    let upgrade_tx = match &captured.lock().unwrap()[0] {
        IdbEvent::UpgradeNeeded { transaction_id, .. } => *transaction_id,
        other => panic!("expected UpgradeNeeded, got {other:?}"),
    };
    ctx.submit_op(
        client,
        upgrade_tx,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
    );
    ctx.submit_op(
        client,
        upgrade_tx,
        3,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: b"c".to_vec(),
                blobs: vec![BlobInput {
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: b"context-stream".to_vec(),
                }],
                index_keys: vec![],
                no_overwrite: false,
            },
        },
    );
    ctx.submit_op(
        client,
        upgrade_tx,
        4,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    );
    ctx.commit_transaction(client, upgrade_tx);
    assert!(ctx.flush());
    let cref = captured
        .lock()
        .unwrap()
        .iter()
        .find_map(|ev| match ev {
            IdbEvent::OpResult {
                request_id: RequestId(4),
                result: Ok(TxOpResult::OptionalValue(Some(v))),
                ..
            } => Some(v.blobs[0].clone()),
            _ => None,
        })
        .expect("context Get result");
    let cnum = cref.blob_number.unwrap();
    assert_eq!(
        ctx.read_blob_chunk(cref.instance_id, cnum, cref.size, 0, 7),
        Ok(b"context".to_vec())
    );
    assert_eq!(
        ctx.read_blob_chunk(cref.instance_id, cnum, cref.size, 7, 7),
        Ok(b"-stream".to_vec())
    );
    ctx.release_blob(cref.instance_id, cnum);
    assert!(ctx.flush());
    assert_eq!(
        ctx.read_blob_chunk(cref.instance_id, cnum, cref.size, 0, 1),
        Err(BlobError::NotReadable)
    );
    ctx.close();
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
    assert_eq!(
        ctx.read_blob_chunk(DbInstanceId(1), 1, 1, 0, 1),
        Err(BlobError::ShuttingDown)
    );
}

#[test]
fn delete_for_storage_key_aborts_work_revokes_blobs_and_unlinks_disk_without_touching_others() {
    use protocol::blob::BlobError;

    // 1. Unused disk profile: clearing an unknown StorageKey must not create a directory.
    let unused = TempDir::new("csd-unused");
    {
        let mut engine: IndexedDbEngine =
            IndexedDbEngine::new(Some(unused.path()), DEFAULT_MAX_IDLE_DBS);
        let mut events = Vec::new();
        engine.delete_for_storage_key(&origin_key("https://unused.example"), &mut events);
        assert!(events.is_empty());
        assert!(!unused.path().exists());
    }

    // 2. Populated disk profile with live DB, active + queued transactions,
    //    active upgrade + queued open/delete, retired DB with blob lease, and
    //    an unrelated second StorageKey.
    let temp = TempDir::new("csd-full");
    let sk_a = origin_key("https://a.example");
    let sk_b = origin_key("https://b.example");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let mut engine = IndexedDbEngine::new(Some(temp.path()), DEFAULT_MAX_IDLE_DBS);
    let mut events = Vec::new();

    // Seed `sk_a` db1 with a blob and acquire a live blob ref.
    let (conn_a1, _) =
        open_and_upgrade(&mut engine, c1, &sk_a, s("db1"), Some(1), 1, |e, tx, ev| {
            e.submit_op(
                c1,
                tx,
                2,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("blobs"),
                    key_path: None,
                    auto_increment: false,
                },
                ev,
            );
            e.submit_op(
                c1,
                tx,
                3,
                TxOp::Put {
                    store_id: 1,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"live".to_vec(),
                        blobs: vec![BlobInput {
                            content_type: "text/plain".to_owned(),
                            file: None,
                            data: b"live-blob-bytes".to_vec(),
                        }],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
                ev,
            );
        });
    engine.begin_transaction(
        c1,
        conn_a1,
        10,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    events.clear();
    let live_blob = match run_op(
        &mut engine,
        c1,
        TransactionId(10),
        11,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap()
    {
        TxOpResult::OptionalValue(Some(v)) => v.blobs[0].clone(),
        other => panic!("expected blob record, got {other:?}"),
    };
    engine.commit_transaction(c1, TransactionId(10), &mut events);
    events.clear();
    assert_eq!(
        engine.read_blob_chunk(
            live_blob.instance_id,
            live_blob.blob_number.unwrap(),
            live_blob.size,
            0,
            4
        ),
        Ok(b"live".to_vec())
    );

    // Seed `sk_a` retired DB (`db_ret`) that is deleted while a blob lease stays alive,
    // producing a `.deleted-*.sqlite` entry in `blob_instances`.
    let (conn_ret, _) = open_and_upgrade(
        &mut engine,
        c1,
        &sk_a,
        s("db_ret"),
        Some(1),
        20,
        |e, tx, ev| {
            e.submit_op(
                c1,
                tx,
                21,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("blobs"),
                    key_path: None,
                    auto_increment: false,
                },
                ev,
            );
            e.submit_op(
                c1,
                tx,
                22,
                TxOp::Put {
                    store_id: 1,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"ret".to_vec(),
                        blobs: vec![BlobInput {
                            content_type: "text/plain".to_owned(),
                            file: None,
                            data: b"retired-blob".to_vec(),
                        }],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
                ev,
            );
        },
    );
    engine.begin_transaction(
        c1,
        conn_ret,
        23,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    events.clear();
    let retired_blob = match run_op(
        &mut engine,
        c1,
        TransactionId(23),
        24,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap()
    {
        TxOpResult::OptionalValue(Some(v)) => v.blobs[0].clone(),
        other => panic!("expected retired blob record, got {other:?}"),
    };
    engine.commit_transaction(c1, TransactionId(23), &mut events);
    engine.close_connection(c1, conn_ret, &mut events);
    engine.delete_database(c1, 25, &sk_a, s("db_ret"), &mut events);
    events.clear();
    assert_eq!(
        engine.read_blob_chunk(
            retired_blob.instance_id,
            retired_blob.blob_number.unwrap(),
            retired_blob.size,
            0,
            7
        ),
        Ok(b"retired".to_vec())
    );

    // Start an active readwrite transaction AND a queued readwrite transaction on `db1`.
    engine.begin_transaction(
        c1,
        conn_a1,
        30,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );
    engine.begin_transaction(
        c1,
        conn_a1,
        31,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );
    events.clear();

    // Open `db2` with an unfinished active upgrade plus queued open & delete behind it.
    engine.open_database(c1, 40, &sk_a, s("db2"), Some(1), &mut events);
    let upgrade_tx = match &events[0].event {
        IdbEvent::UpgradeNeeded { transaction_id, .. } => *transaction_id,
        other => panic!("expected UpgradeNeeded, got {other:?}"),
    };
    engine.open_database(c2, 41, &sk_a, s("db2"), Some(2), &mut events);
    engine.delete_database(c2, 42, &sk_a, s("db2"), &mut events);
    events.clear();

    // Seed unrelated `sk_b` with a database and blob that must survive intact.
    let (conn_b, _) = open_and_upgrade(
        &mut engine,
        c2,
        &sk_b,
        s("keep"),
        Some(1),
        50,
        |e, tx, ev| {
            e.submit_op(
                c2,
                tx,
                51,
                TxOp::CreateObjectStore {
                    store_id: 1,
                    name: s("s"),
                    key_path: None,
                    auto_increment: false,
                },
                ev,
            );
            e.submit_op(
                c2,
                tx,
                52,
                TxOp::Put {
                    store_id: 1,
                    record: RecordInput {
                        key: Some(k_num(1.0)),
                        value: b"stay".to_vec(),
                        blobs: vec![BlobInput {
                            content_type: "text/plain".to_owned(),
                            file: None,
                            data: b"b-blob".to_vec(),
                        }],
                        index_keys: vec![],
                        no_overwrite: false,
                    },
                },
                ev,
            );
        },
    );
    engine.begin_transaction(
        c2,
        conn_b,
        53,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    events.clear();
    let blob_b = match run_op(
        &mut engine,
        c2,
        TransactionId(53),
        54,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
    )
    .unwrap()
    {
        TxOpResult::OptionalValue(Some(v)) => v.blobs[0].clone(),
        other => panic!("expected sk_b blob, got {other:?}"),
    };
    engine.commit_transaction(c2, TransactionId(53), &mut events);
    events.clear();

    // Execute `delete_for_storage_key` on `sk_a`.
    engine.delete_for_storage_key(&sk_a, &mut events);

    // Every active/queued transaction, active upgrade, queued open/delete, and
    // live connection of `sk_a` was aborted/closed.
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::TransactionAbort {
            transaction_id: TransactionId(30),
            error: IdbError::Abort
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::TransactionAbort {
            transaction_id: TransactionId(31),
            error: IdbError::Abort
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::TransactionAbort {
            transaction_id,
            error: IdbError::Abort
        } if transaction_id == upgrade_tx
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::OpenError {
            request_id: RequestId(40),
            error: IdbError::Abort
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::OpenError {
            request_id: RequestId(41),
            error: IdbError::Abort
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::DeleteError {
            request_id: RequestId(42),
            error: IdbError::Abort
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::ConnectionClosed { connection_id } if connection_id == conn_a1
    )));

    // Both live and retired `sk_a` blobs are revoked immediately; release is a safe no-op.
    assert_eq!(
        engine.read_blob_chunk(
            live_blob.instance_id,
            live_blob.blob_number.unwrap(),
            live_blob.size,
            0,
            1
        ),
        Err(BlobError::NotReadable)
    );
    assert_eq!(
        engine.read_blob_chunk(
            retired_blob.instance_id,
            retired_blob.blob_number.unwrap(),
            retired_blob.size,
            0,
            1
        ),
        Err(BlobError::NotReadable)
    );
    engine.release_blob(live_blob.instance_id, live_blob.blob_number.unwrap());
    engine.release_blob(retired_blob.instance_id, retired_blob.blob_number.unwrap());

    // `sk_a` has no databases left; `sk_b`'s database and blob stay readable.
    events.clear();
    engine.databases(c1, 60, &sk_a, &mut events);
    assert!(matches!(
        events.pop().map(|e| e.event),
        Some(IdbEvent::DatabasesResult {
            request_id: RequestId(60),
            result: Ok(ref list),
        }) if list.is_empty()
    ));
    assert_eq!(
        engine.read_blob_chunk(
            blob_b.instance_id,
            blob_b.blob_number.unwrap(),
            blob_b.size,
            0,
            6
        ),
        Ok(b"b-blob".to_vec())
    );
    // Only `sk_b`'s single db file remains on disk (no `.deleted-*.sqlite` left for `sk_a`).
    assert_eq!(db_file_names(&temp.path()).len(), 1);
    let leftover_retired: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(".deleted-"))
        .collect();
    assert!(
        leftover_retired.is_empty(),
        "leftover retired files: {leftover_retired:?}"
    );

    // 3. `IndexedDbContext::delete_for_storage_key` delivers events BEFORE `done`
    //    and still invokes `done` after `close()`.
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let order_ev = Arc::clone(&order);
    let upgrade_slot = Arc::new(Mutex::new(None));
    let upgrade_capture = Arc::clone(&upgrade_slot);
    let ctx = IndexedDbContext::new(
        None,
        Arc::new(move |_, ev, _| match ev {
            IdbEvent::UpgradeNeeded { transaction_id, .. } => {
                *upgrade_capture.lock().unwrap() = Some(transaction_id);
            }
            IdbEvent::ConnectionClosed { .. } => {
                order_ev.lock().unwrap().push("closed");
            }
            _ => {}
        }),
    );
    ctx.open_database(c1, 1, sk_a.clone(), s("ctx_db"), Some(1));
    assert!(ctx.flush());
    let ctx_upgrade_tx = upgrade_slot
        .lock()
        .unwrap()
        .expect("upgrade transaction started");
    ctx.commit_transaction(c1, ctx_upgrade_tx);
    assert!(ctx.flush());
    let (done_tx, done_rx) = crossbeam_channel::bounded(1);
    let order_done = Arc::clone(&order);
    ctx.delete_for_storage_key(
        sk_a.clone(),
        Box::new(move || {
            order_done.lock().unwrap().push("done");
            let _ = done_tx.send(());
        }),
    );
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("done fired");
    assert_eq!(*order.lock().unwrap(), vec!["closed", "done"]);

    ctx.close();
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
    let (done2_tx, done2_rx) = crossbeam_channel::bounded(1);
    ctx.delete_for_storage_key(
        sk_a,
        Box::new(move || {
            let _ = done2_tx.send(());
        }),
    );
    done2_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("done fires immediately after close");
}

#[test]
fn schema_name_and_metadata_wire_limits_preserve_valid_database() {
    let sk = origin_key("https://limits.example");
    let client = ClientId(1);
    let mut engine = IndexedDbEngine::with_limits(
        None,
        IndexedDbLimits {
            max_object_stores: 3,
            max_indexes_per_store: 2,
            ..IndexedDbLimits::default()
        },
    );
    let mut events = Vec::new();

    // Oversized DB name rejected on both open and deleteDatabase.
    let huge_name = IdbString(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS + 1]);
    engine.open_database(client, 1, &sk, huge_name.clone(), Some(1), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();
    engine.delete_database(client, 2, &sk, huge_name.clone(), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::DeleteError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Open DB and test store/index count + name/keyPath caps.
    let (conn, tx) = open_and_start_upgrade(&mut engine, client, 10, &sk, s("schema_db"), Some(1));

    // Oversized store name and keyPath rejected cleanly.
    engine.submit_op(
        client,
        tx,
        11,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: huge_name.clone(),
            key_path: None,
            auto_increment: false,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    let huge_seq = IdbKeyPath::Sequence(vec![s("a"); MAX_IDB_KEY_PATH_ITEMS + 1]);
    engine.submit_op(
        client,
        tx,
        12,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s1"),
            key_path: Some(huge_seq.clone()),
            auto_increment: false,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // 3 stores succeed; 4th hits max_object_stores = 3.
    for i in 1..=3_i64 {
        engine.submit_op(
            client,
            tx,
            100 + i as u64,
            TxOp::CreateObjectStore {
                store_id: i,
                name: s(&format!("s{i}")),
                key_path: None,
                auto_increment: false,
            },
            &mut events,
        );
        assert!(matches!(
            events.as_slice(),
            [TargetedEvent {
                event: IdbEvent::OpResult { result: Ok(_), .. },
                ..
            }]
        ));
        events.clear();
    }
    engine.submit_op(
        client,
        tx,
        104,
        TxOp::CreateObjectStore {
            store_id: 4,
            name: s("s4"),
            key_path: None,
            auto_increment: false,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // 2 indexes succeed; 3rd hits max_indexes_per_store = 2.
    for i in 1..=2_i64 {
        engine.submit_op(
            client,
            tx,
            200 + i as u64,
            TxOp::CreateIndex {
                store_id: 1,
                index_id: i,
                name: s(&format!("idx{i}")),
                key_path: IdbKeyPath::Single(s("a")),
                unique: false,
                multi_entry: false,
                backfill: Vec::new(),
            },
            &mut events,
        );
        assert!(matches!(
            events.as_slice(),
            [TargetedEvent {
                event: IdbEvent::OpResult { result: Ok(_), .. },
                ..
            }]
        ));
        events.clear();
    }
    engine.submit_op(
        client,
        tx,
        203,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 3,
            name: s("idx3"),
            key_path: IdbKeyPath::Single(s("b")),
            unique: false,
            multi_entry: false,
            backfill: Vec::new(),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Oversized rename on store and index rejected.
    engine.submit_op(
        client,
        tx,
        204,
        TxOp::RenameObjectStore {
            store_id: 1,
            new_name: huge_name.clone(),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    engine.submit_op(
        client,
        tx,
        205,
        TxOp::RenameIndex {
            store_id: 1,
            index_id: 1,
            new_name: huge_name,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    engine.commit_transaction(client, tx, &mut events);
    assert!(events.iter().any(|ev| matches!(
        &ev.event,
        IdbEvent::OpenSuccess { metadata, .. }
            if metadata.object_stores.len() == 3
                && metadata.object_stores[0].indexes.len() == 2
    )));
    engine.close_connection(client, conn, &mut events);
    events.clear();

    // Tight metadata wire cap rejects store/rename/index mutations that would
    // push `IdbDatabaseMetadata` over budget while keeping DB openable.
    let mut wire_engine = IndexedDbEngine::with_limits(
        None,
        IndexedDbLimits {
            max_metadata_wire_bytes: 200,
            ..IndexedDbLimits::default()
        },
    );
    let (wconn, wtx) = open_and_start_upgrade(&mut wire_engine, client, 1, &sk, s("w"), Some(1));
    wire_engine.submit_op(
        client,
        wtx,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s1"),
            key_path: None,
            auto_increment: false,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult { result: Ok(_), .. },
            ..
        }]
    ));
    events.clear();

    // Creating a second store with a long name blows past the 200-byte wire cap.
    wire_engine.submit_op(
        client,
        wtx,
        3,
        TxOp::CreateObjectStore {
            store_id: 2,
            name: s(&"x".repeat(220)),
            key_path: None,
            auto_increment: false,
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Renaming store 1 to a long name also hits the 200-byte wire cap.
    wire_engine.submit_op(
        client,
        wtx,
        4,
        TxOp::RenameObjectStore {
            store_id: 1,
            new_name: s(&"y".repeat(220)),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Creating an index with a long name hits the 200-byte wire cap.
    wire_engine.submit_op(
        client,
        wtx,
        5,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 1,
            name: s(&"z".repeat(220)),
            key_path: IdbKeyPath::Single(s("k")),
            unique: false,
            multi_entry: false,
            backfill: Vec::new(),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Short index succeeds, then renaming it to a long name hits the wire cap.
    wire_engine.submit_op(
        client,
        wtx,
        6,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 1,
            name: s("i"),
            key_path: IdbKeyPath::Single(s("k")),
            unique: false,
            multi_entry: false,
            backfill: Vec::new(),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult { result: Ok(_), .. },
            ..
        }]
    ));
    events.clear();

    wire_engine.submit_op(
        client,
        wtx,
        7,
        TxOp::RenameIndex {
            store_id: 1,
            index_id: 1,
            new_name: s(&"q".repeat(220)),
        },
        &mut events,
    );
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpResult {
                result: Err(IdbError::PayloadTooLarge),
                ..
            },
            ..
        }]
    ));
    events.clear();

    wire_engine.commit_transaction(client, wtx, &mut events);
    assert!(events.iter().any(|ev| matches!(
        &ev.event,
        IdbEvent::OpenSuccess { metadata, .. }
            if metadata.object_stores.len() == 1
                && metadata.object_stores[0].name == s("s1")
                && metadata.object_stores[0].indexes.len() == 1
                && metadata.object_stores[0].indexes[0].name == s("i")
    )));
    wire_engine.close_connection(client, wconn, &mut events);
}

#[test]
fn database_count_and_databases_wire_limits_enforced_per_storage_key() {
    let temp = TempDir::new("db_count_limits");
    let sk_a = origin_key("https://a.example");
    let sk_b = origin_key("https://b.example");
    let client = ClientId(1);
    let mut engine = IndexedDbEngine::with_limits(
        Some(temp.path()),
        IndexedDbLimits {
            max_databases_per_storage_key: 2,
            ..IndexedDbLimits::default()
        },
    );
    let mut events = Vec::new();

    for (idx, name) in ["d1", "d2"].into_iter().enumerate() {
        let (conn, tx) =
            open_and_start_upgrade(&mut engine, client, idx as u64 + 1, &sk_a, s(name), Some(1));
        engine.commit_transaction(client, tx, &mut events);
        events.clear();
        engine.close_connection(client, conn, &mut events);
        events.clear();
    }
    assert_eq!(db_file_names(&temp.path()).len(), 2);

    // 3rd new database under `sk_a` fails without creating a SQLite file.
    engine.open_database(client, 10, &sk_a, s("d3"), Some(1), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();
    assert_eq!(db_file_names(&temp.path()).len(), 2);

    // Reopening existing `d1` under `sk_a` still succeeds while at cap.
    engine.open_database(client, 11, &sk_a, s("d1"), None, &mut events);
    let conn_d1 = match events.as_slice() {
        [
            TargetedEvent {
                event: IdbEvent::OpenSuccess { connection_id, .. },
                ..
            },
        ] => *connection_id,
        other => panic!("expected OpenSuccess for existing db, got {other:?}"),
    };
    events.clear();
    engine.close_connection(client, conn_d1, &mut events);
    events.clear();

    // Another storage key `sk_b` has its own independent cap.
    let (conn_b, tx_b) = open_and_start_upgrade(&mut engine, client, 12, &sk_b, s("d1"), Some(1));
    engine.commit_transaction(client, tx_b, &mut events);
    events.clear();
    engine.close_connection(client, conn_b, &mut events);
    events.clear();

    // Deleting `d2` under `sk_a` frees a slot so `d3` can now be created.
    engine.delete_database(client, 13, &sk_a, s("d2"), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::DeleteSuccess { .. },
            ..
        }]
    ));
    events.clear();
    let (conn_d3, tx_d3) = open_and_start_upgrade(&mut engine, client, 14, &sk_a, s("d3"), Some(1));
    engine.commit_transaction(client, tx_d3, &mut events);
    events.clear();
    engine.close_connection(client, conn_d3, &mut events);
    events.clear();

    // Tight `databases()` wire cap prevents creating a DB that would make
    // `indexedDB.databases()` exceed the wire budget.
    let mut wire_engine = IndexedDbEngine::with_limits(
        None,
        IndexedDbLimits {
            max_databases_wire_bytes: 80,
            ..IndexedDbLimits::default()
        },
    );
    let (c_ok, tx_ok) =
        open_and_start_upgrade(&mut wire_engine, client, 20, &sk_a, s("ok"), Some(1));
    wire_engine.commit_transaction(client, tx_ok, &mut events);
    events.clear();
    wire_engine.open_database(client, 21, &sk_a, s(&"n".repeat(90)), Some(1), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();
    wire_engine.databases(client, 22, &sk_a, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::DatabasesResult {
                result: Ok(list),
                ..
            },
            ..
        }] if list.len() == 1 && list[0].name == s("ok")
    ));
    wire_engine.close_connection(client, c_ok, &mut events);
}

#[test]
fn active_open_disk_dbs_evicts_idle_first_and_rejects_when_all_active() {
    let temp = TempDir::new("active_disk_db_limit");
    let sk = origin_key("https://diskcap.example");
    let client = ClientId(1);
    let mut engine = IndexedDbEngine::with_limits(
        Some(temp.path()),
        IndexedDbLimits {
            // Keep `max_idle_dbs` higher than `max_open_disk_dbs` to prove
            // active-disk eviction runs even when idle count is under `max_idle_dbs`.
            max_idle_dbs: 4,
            max_open_disk_dbs: 3,
            max_connections_per_renderer: 10,
            ..IndexedDbLimits::default()
        },
    );
    let mut events = Vec::new();

    let (c1, tx1) = open_and_start_upgrade(&mut engine, client, 1, &sk, s("db1"), Some(1));
    engine.commit_transaction(client, tx1, &mut events);
    events.clear();
    let (c2, tx2) = open_and_start_upgrade(&mut engine, client, 2, &sk, s("db2"), Some(1));
    engine.commit_transaction(client, tx2, &mut events);
    events.clear();
    let (c3, tx3) = open_and_start_upgrade(&mut engine, client, 3, &sk, s("db3"), Some(1));
    engine.commit_transaction(client, tx3, &mut events);
    events.clear();
    // Close `db3` so 2 are active and 1 is idle (`open_store_count == 3`).
    engine.close_connection(client, c3, &mut events);
    events.clear();
    assert_eq!(engine.open_store_count(), 3);

    // Opening `db4` evicts idle `db3` first and succeeds.
    let (c4, tx4) = open_and_start_upgrade(&mut engine, client, 4, &sk, s("db4"), Some(1));
    engine.commit_transaction(client, tx4, &mut events);
    events.clear();
    assert_eq!(engine.open_store_count(), 3);

    // Now `db1`, `db2`, `db4` are all active (0 idle): opening `db5` fails
    // with `PayloadTooLarge` and leaves no stray file on disk.
    let files_before = db_file_names(&temp.path()).len();
    engine.open_database(client, 5, &sk, s("db5"), Some(1), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();
    assert_eq!(engine.open_store_count(), 3);
    assert_eq!(db_file_names(&temp.path()).len(), files_before);

    // Closing `db1` makes it idle, so opening `db5` evicts `db1` and succeeds.
    engine.close_connection(client, c1, &mut events);
    events.clear();
    let (c5, tx5) = open_and_start_upgrade(&mut engine, client, 6, &sk, s("db5"), Some(1));
    engine.commit_transaction(client, tx5, &mut events);
    events.clear();
    assert_eq!(engine.open_store_count(), 3);

    engine.close_connection(client, c2, &mut events);
    engine.close_connection(client, c4, &mut events);
    engine.close_connection(client, c5, &mut events);
}

#[test]
fn per_renderer_connection_limit_enforced_across_clients_and_isolated() {
    let sk = origin_key("https://conncap.example");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let c3 = ClientId(3);
    let mut engine = IndexedDbEngine::with_limits(
        None,
        IndexedDbLimits {
            max_connections_per_renderer: 2,
            ..IndexedDbLimits::default()
        },
    );
    engine.set_client_renderer(c1, 100);
    engine.set_client_renderer(c2, 100);
    engine.set_client_renderer(c3, 200);
    let mut events = Vec::new();

    // Renderer 100 opens 2 connections across two separate clients (`c1`, `c2`).
    let (conn1, tx1) = open_and_start_upgrade(&mut engine, c1, 1, &sk, s("shared"), Some(1));
    engine.commit_transaction(c1, tx1, &mut events);
    events.clear();
    engine.open_database(c2, 2, &sk, s("shared"), None, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenSuccess { .. },
            ..
        }]
    ));
    events.clear();
    assert_eq!(engine.active_connection_count_for_renderer(100), 2);

    // 3rd connection from renderer 100 rejected on both existing and brand-new DBs.
    engine.open_database(c1, 3, &sk, s("shared"), None, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();
    engine.open_database(c1, 4, &sk, s("other"), Some(1), &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenError {
                error: IdbError::PayloadTooLarge,
                ..
            },
            ..
        }]
    ));
    events.clear();

    // Renderer 200 is unaffected and can open its own connections.
    engine.open_database(c3, 5, &sk, s("shared"), None, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TargetedEvent {
            event: IdbEvent::OpenSuccess { .. },
            ..
        }]
    ));
    events.clear();
    assert_eq!(engine.active_connection_count_for_renderer(200), 1);

    // Forgetting `c2` frees its connection for renderer 100 so `c1` can open `other`.
    engine.forget_client(c2, &mut events);
    events.clear();
    assert_eq!(engine.active_connection_count_for_renderer(100), 1);
    let (conn_other, tx_other) =
        open_and_start_upgrade(&mut engine, c1, 6, &sk, s("other"), Some(1));
    engine.commit_transaction(c1, tx_other, &mut events);
    events.clear();
    assert_eq!(engine.active_connection_count_for_renderer(100), 2);

    engine.close_connection(c1, conn1, &mut events);
    engine.close_connection(c1, conn_other, &mut events);
    assert_eq!(engine.active_connection_count_for_renderer(100), 0);
}

fn open_and_start_upgrade(
    engine: &mut IndexedDbEngine,
    client: ClientId,
    req_id: u64,
    sk: &StorageKey,
    name: IdbString,
    version: Option<u64>,
) -> (ConnectionId, TransactionId) {
    let mut events = Vec::new();
    engine.open_database(client, req_id, sk, name, version, &mut events);
    assert_eq!(events.len(), 1, "expected UpgradeNeeded, got {events:?}");
    match &events[0].event {
        IdbEvent::UpgradeNeeded {
            connection_id,
            transaction_id,
            ..
        } => (*connection_id, *transaction_id),
        other => panic!("expected UpgradeNeeded, got {other:?}"),
    }
}

#[test]
fn context_per_renderer_bounded_queue_pause_hook_and_overflow_isolation() {
    let sk = origin_key("https://ctx-queue.example");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let log: Arc<Mutex<Vec<(ClientId, IdbEvent)>>> = Arc::default();
    let capture = Arc::clone(&log);
    let limits = IndexedDbLimits {
        max_queue_bytes_per_renderer: 512,
        max_queue_ops_per_renderer: 2,
        ..IndexedDbLimits::default()
    };
    let ctx = IndexedDbContext::with_limits(
        None,
        limits,
        Arc::new(move |client, event, _| {
            capture.lock().unwrap().push((client, event));
        }),
    );
    ctx.register_client(c1, 10);
    ctx.register_client(c2, 20);
    assert!(ctx.flush());

    // Pause renderer 10 so its per-renderer queue fills deterministically while
    // renderer 20 keeps executing normally.
    ctx.set_renderer_paused(10, true);
    ctx.databases(c1, 1, sk.clone());
    ctx.databases(c1, 2, sk.clone());
    // 3rd op exceeds `max_queue_ops_per_renderer = 2` and fails immediately with
    // `PayloadTooLarge` without blocking.
    ctx.databases(c1, 3, sk.clone());
    assert!(log.lock().unwrap().iter().any(|(c, ev)| {
        *c == c1
            && matches!(
                ev,
                IdbEvent::DatabasesResult {
                    request_id: RequestId(3),
                    result: Err(IdbError::PayloadTooLarge),
                }
            )
    }));

    // Renderer 20 is neither paused nor affected by renderer 10's full queue.
    ctx.databases(c2, 100, sk.clone());
    assert!(ctx.flush());
    assert!(log.lock().unwrap().iter().any(|(c, ev)| {
        *c == c2
            && matches!(
                ev,
                IdbEvent::DatabasesResult {
                    request_id: RequestId(100),
                    result: Ok(list),
                } if list.is_empty()
            )
    }));
    // Renderer 10's queued requests 1 and 2 have NOT run yet while paused.
    assert!(!log.lock().unwrap().iter().any(|(c, ev)| {
        *c == c1
            && matches!(
                ev,
                IdbEvent::DatabasesResult {
                    request_id: RequestId(1) | RequestId(2),
                    ..
                }
            )
    }));

    // Resuming renderer 10 drains its queued requests 1 and 2 cleanly.
    ctx.set_renderer_paused(10, false);
    assert!(ctx.flush());
    for expected_id in [1_u64, 2_u64] {
        assert!(log.lock().unwrap().iter().any(|(c, ev)| {
            *c == c1
                && matches!(
                    ev,
                    IdbEvent::DatabasesResult {
                        request_id,
                        result: Ok(_),
                    } if *request_id == RequestId(expected_id)
                )
        }));
    }

    // Byte cap rejects both a single oversized op and cumulative ops that exceed
    // `max_queue_bytes_per_renderer` even while within `max_queue_ops_per_renderer`.
    log.lock().unwrap().clear();
    ctx.set_renderer_paused(10, true);
    ctx.open_database(c1, 10, sk.clone(), s(&"a".repeat(300)), Some(1));
    assert!(log.lock().unwrap().iter().any(|(c, ev)| {
        *c == c1
            && matches!(
                ev,
                IdbEvent::OpenError {
                    request_id: RequestId(10),
                    error: IdbError::PayloadTooLarge,
                }
            )
    }));
    log.lock().unwrap().clear();
    // 150 UTF-16 code units = 300 bytes: first fits (300 <= 512), second (600 > 512) overflows.
    ctx.open_database(c1, 11, sk.clone(), s(&"b".repeat(150)), Some(1));
    ctx.open_database(c1, 12, sk.clone(), s(&"c".repeat(150)), Some(1));
    assert!(log.lock().unwrap().iter().any(|(c, ev)| {
        *c == c1
            && matches!(
                ev,
                IdbEvent::OpenError {
                    request_id: RequestId(12),
                    error: IdbError::PayloadTooLarge,
                }
            )
    }));
    ctx.set_renderer_paused(10, false);
    assert!(ctx.flush());
    if let Some(conn_11) = log.lock().unwrap().iter().find_map(|(_, ev)| match ev {
        IdbEvent::UpgradeNeeded {
            request_id: RequestId(11),
            connection_id,
            ..
        }
        | IdbEvent::OpenSuccess {
            request_id: RequestId(11),
            connection_id,
            ..
        } => Some(*connection_id),
        _ => None,
    }) {
        ctx.close_connection(c1, conn_11);
        assert!(ctx.flush());
    }

    // Causal order: `BeginTransaction` + `SubmitOp` + `CommitTransaction`
    // immediately followed by `CloseConnection` succeeds without racing ahead.
    log.lock().unwrap().clear();
    ctx.open_database(c2, 200, sk.clone(), s("order_db"), Some(1));
    assert!(ctx.flush());
    let (conn_id, upg_tx) = log
        .lock()
        .unwrap()
        .iter()
        .find_map(|(_, ev)| match ev {
            IdbEvent::UpgradeNeeded {
                connection_id,
                transaction_id,
                ..
            } => Some((*connection_id, *transaction_id)),
            _ => None,
        })
        .expect("upgrade started");
    ctx.submit_op(
        c2,
        upg_tx,
        201,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
    );
    ctx.commit_transaction(c2, upg_tx);
    assert!(ctx.flush());
    log.lock().unwrap().clear();

    ctx.set_renderer_paused(20, true);
    ctx.begin_transaction(c2, conn_id, 300, IdbTransactionMode::ReadWrite, vec![1]);
    ctx.submit_op(
        c2,
        TransactionId(300),
        301,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: Some(k_str("k")),
                value: b"ok".to_vec(),
                blobs: Vec::new(),
                index_keys: Vec::new(),
                no_overwrite: false,
            },
        },
    );
    ctx.commit_transaction(c2, TransactionId(300));
    ctx.close_connection(c2, conn_id);
    ctx.set_renderer_paused(20, false);
    assert!(ctx.flush());
    assert!(log.lock().unwrap().iter().any(|(_, ev)| matches!(
        ev,
        IdbEvent::TransactionComplete {
            transaction_id: TransactionId(300)
        }
    )));

    ctx.close();
    assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
}

#[test]
fn engine_yields_on_large_results_and_respects_per_renderer_pause() {
    let sk = origin_key("https://yield-pause.example");
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let mut engine = IndexedDbEngine::new(None, 4);
    engine.set_client_renderer(c1, 10);
    engine.set_client_renderer(c2, 20);
    engine.set_result_yield_bytes(Some(32 * 1024));

    let (conn1, upg_tx) = open_and_start_upgrade(&mut engine, c1, 1, &sk, s("bigdb"), Some(1));
    run_op(
        &mut engine,
        c1,
        upg_tx,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("items"),
            key_path: None,
            auto_increment: false,
        },
    )
    .unwrap();
    let payload = vec![b'P'; 64 * 1024];
    run_op(
        &mut engine,
        c1,
        upg_tx,
        3,
        TxOp::Put {
            store_id: 1,
            record: RecordInput {
                key: Some(k_num(1.0)),
                value: payload.clone(),
                blobs: Vec::new(),
                index_keys: Vec::new(),
                no_overwrite: false,
            },
        },
    )
    .unwrap();
    let mut events = Vec::new();
    engine.commit_transaction(c1, upg_tx, &mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e.event, IdbEvent::OpenSuccess { .. }))
    );

    // Open a second connection for renderer 20 on the same database.
    events.clear();
    engine.open_database(c2, 10, &sk, s("bigdb"), Some(1), &mut events);
    let IdbEvent::OpenSuccess {
        connection_id: conn2,
        ..
    } = events[0].event
    else {
        panic!("expected OpenSuccess for c2, got {events:?}");
    };

    // Park a write transaction so both readonly transactions queue behind it.
    let write_tx = TransactionId(100);
    events.clear();
    engine.begin_transaction(
        c1,
        conn1,
        write_tx.0,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut events,
    );

    let r1_tx = TransactionId(101);
    engine.begin_transaction(
        c1,
        conn1,
        r1_tx.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    for req_id in [201_u64, 202, 203] {
        engine.submit_op(
            c1,
            r1_tx,
            req_id,
            TxOp::Get {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(k_num(1.0)),
            },
            &mut events,
        );
    }
    engine.commit_transaction(c1, r1_tx, &mut events);

    let r2_tx = TransactionId(102);
    engine.begin_transaction(
        c2,
        conn2,
        r2_tx.0,
        IdbTransactionMode::ReadOnly,
        vec![1],
        &mut events,
    );
    engine.submit_op(
        c2,
        r2_tx,
        301,
        TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(1.0)),
        },
        &mut events,
    );
    engine.commit_transaction(c2, r2_tx, &mut events);
    assert!(events.is_empty());

    // Committing `write_tx` starts the shared readonly snapshot and yields after
    // emitting the first 64 KiB result (>= 32 KiB yield threshold).
    engine.commit_transaction(c1, write_tx, &mut events);
    let op_results: Vec<RequestId> = events
        .iter()
        .filter_map(|e| match e.event {
            IdbEvent::OpResult { request_id, .. } => Some(request_id),
            _ => None,
        })
        .collect();
    assert_eq!(op_results, vec![RequestId(201)]);
    assert!(engine.has_runnable_deferred_work());

    // Pause renderer 10: renderer 20's queued Get still runs and commits cleanly,
    // after which renderer 10's remaining ops remain paused (not runnable).
    engine.set_renderer_paused(10, true);
    events.clear();
    assert!(engine.pump_deferred_work(&mut events));
    assert!(events.iter().any(|e| {
        e.client == c2
            && matches!(
                e.event,
                IdbEvent::OpResult {
                    request_id: RequestId(301),
                    result: Ok(_),
                    ..
                }
            )
    }));
    assert!(events.iter().any(|e| {
        e.client == c2
            && matches!(
                e.event,
                IdbEvent::TransactionComplete {
                    transaction_id
                } if transaction_id == r2_tx
            )
    }));
    assert!(
        !events.iter().any(|e| e.client == c1),
        "paused renderer 10 must not execute while paused: {events:?}"
    );
    assert!(!engine.has_runnable_deferred_work());

    // Resume renderer 10: deferred work yields one 64 KiB result at a time and
    // commits `r1_tx` once the last op finishes.
    engine.set_renderer_paused(10, false);
    assert!(engine.has_runnable_deferred_work());
    events.clear();
    assert!(engine.pump_deferred_work(&mut events));
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0].event,
        IdbEvent::OpResult {
            request_id: RequestId(202),
            result: Ok(_),
            ..
        }
    ));

    events.clear();
    assert!(engine.pump_deferred_work(&mut events));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::OpResult {
            request_id: RequestId(203),
            result: Ok(_),
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e.event,
        IdbEvent::TransactionComplete { transaction_id } if transaction_id == r1_tx
    )));
    assert!(!engine.has_runnable_deferred_work());
}
