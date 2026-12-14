//! Each request's reply handle leaves the engine once: with its answer,
//! forgotten when no one waits on it, or dropped (which fails it) only when
//! the engine itself goes.

use std::cell::RefCell;
use std::rc::Rc;

use indexed_db::{
    ClientId, DEFAULT_MAX_IDLE_DBS, IdbError, IdbEvent, IndexBackfillEntry, IndexedDbEngine,
    QuerySource, RecordInput, Reply, TargetedEvent, TransactionId, TxOp, TxOpResult,
};
use protocol::indexed_db::{IdbKeyPath, IdbKeyRange, IdbTransactionMode};

use crate::{k_num, k_str, origin_key, s};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Answered,
    Forgotten,
    Dropped,
}

/// Shared by the test and every probe it hands the engine; the engine runs on
/// the test's thread.
type Log = Rc<RefCell<Vec<(u64, Fate)>>>;

struct Probe {
    id: u64,
    log: Log,
    settled: bool,
}

impl Probe {
    fn settle(mut self, fate: Fate) {
        self.log.borrow_mut().push((self.id, fate));
        self.settled = true;
    }
}

impl Reply for Probe {
    fn id(&self) -> u64 {
        self.id
    }

    fn forget(self) {
        self.settle(Fate::Forgotten);
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if !self.settled {
            self.log.borrow_mut().push((self.id, Fate::Dropped));
        }
    }
}

struct Harness {
    engine: IndexedDbEngine<Probe>,
    log: Log,
    events: Vec<TargetedEvent<Probe>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            engine: IndexedDbEngine::new(None, DEFAULT_MAX_IDLE_DBS),
            log: Rc::default(),
            events: Vec::new(),
        }
    }

    fn probe(&self, id: u64) -> Probe {
        Probe {
            id,
            log: Rc::clone(&self.log),
            settled: false,
        }
    }

    /// What the engine sent since the last call, each with the number of the
    /// request it answers; every reply given up is taken as answered.
    fn sent(&mut self) -> Vec<(ClientId, IdbEvent, Option<u64>)> {
        self.events
            .drain(..)
            .map(|targeted| {
                let id = targeted.reply.map(|reply| {
                    let id = reply.id;
                    reply.settle(Fate::Answered);
                    id
                });
                (targeted.client, targeted.event, id)
            })
            .collect()
    }

    fn fates(&self) -> Vec<(u64, Fate)> {
        let mut fates = self.log.borrow().clone();
        fates.sort_by_key(|(id, _)| *id);
        fates
    }

    /// Opens `name` at version 1 with one object store `1`, answering every
    /// step; `open` numbers the `open`, `open + 1` the store's creation.
    fn open_with_store(&mut self, client: ClientId, name: &str, open: u64) -> u64 {
        let sk = origin_key("https://replies.test");
        let probe = self.probe(open);
        self.engine
            .open_database(client, probe, &sk, s(name), Some(1), &mut self.events);
        let sent = self.sent();
        if let [(_, IdbEvent::OpenSuccess { connection_id, .. }, Some(id))] = sent.as_slice() {
            assert_eq!(*id, open);
            return connection_id.0;
        }
        let IdbEvent::UpgradeNeeded {
            connection_id,
            transaction_id,
            ..
        } = sent[0].1
        else {
            panic!("expected UpgradeNeeded, got {sent:?}");
        };
        let probe = self.probe(open + 1);
        self.engine.submit_op(
            client,
            transaction_id,
            probe,
            TxOp::CreateObjectStore {
                store_id: 1,
                name: s("s"),
                key_path: None,
                auto_increment: false,
            },
            &mut self.events,
        );
        self.engine
            .commit_transaction(client, transaction_id, &mut self.events);
        let sent = self.sent();
        assert!(
            matches!(sent.last(), Some((_, IdbEvent::OpenSuccess { .. }, Some(id))) if *id == open),
            "expected the open answered, got {sent:?}"
        );
        connection_id.0
    }
}

fn put(key: f64) -> TxOp {
    TxOp::Put {
        store_id: 1,
        record: RecordInput {
            key: Some(k_num(key)),
            value: b"v".to_vec(),
            blobs: vec![],
            index_keys: vec![],
            no_overwrite: false,
        },
    }
}

#[test]
fn each_answer_gives_up_its_requests_reply_and_nothing_else_does() {
    let mut h = Harness::new();
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let sk = origin_key("https://replies.test");

    let probe = h.probe(1);
    h.engine.databases(c1, probe, &sk, &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::DatabasesResult { .. }, Some(1))]
    ));

    // The `versionchange` transaction's end is part of its `open`'s answer.
    let probe = h.probe(2);
    h.engine
        .open_database(c1, probe, &sk, s("db"), Some(1), &mut h.events);
    let sent = h.sent();
    let [(_, IdbEvent::UpgradeNeeded { transaction_id, .. }, None)] = sent.as_slice() else {
        panic!("expected UpgradeNeeded with no reply, got {sent:?}");
    };
    let upgrade = *transaction_id;
    let probe = h.probe(3);
    h.engine.submit_op(
        c1,
        upgrade,
        probe,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
        &mut h.events,
    );
    h.engine.commit_transaction(c1, upgrade, &mut h.events);
    let sent = h.sent();
    assert!(matches!(
        sent.as_slice(),
        [
            (_, IdbEvent::OpResult { .. }, Some(3)),
            (_, IdbEvent::TransactionComplete { .. }, None),
            (_, IdbEvent::OpenSuccess { .. }, Some(2)),
        ]
    ));
    let IdbEvent::OpenSuccess { connection_id, .. } = sent[2].1 else {
        unreachable!();
    };

    // A transaction's end answers it.
    let probe = h.probe(10);
    h.engine.begin_transaction(
        c1,
        connection_id,
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(11);
    h.engine
        .submit_op(c1, TransactionId(10), probe, put(1.0), &mut h.events);
    h.engine
        .commit_transaction(c1, TransactionId(10), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [
            (_, IdbEvent::OpResult { .. }, Some(11)),
            (_, IdbEvent::TransactionComplete { .. }, Some(10)),
        ]
    ));

    // An aborted transaction's queued operations are answered before it is.
    let probe = h.probe(12);
    h.engine.begin_transaction(
        c1,
        connection_id,
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(13);
    h.engine.begin_transaction(
        c1,
        connection_id,
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(14);
    h.engine
        .submit_op(c1, TransactionId(13), probe, put(2.0), &mut h.events);
    h.engine
        .abort_transaction(c1, TransactionId(13), IdbError::Abort, &mut h.events);
    let sent = h.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [
                (
                    _,
                    IdbEvent::OpResult {
                        result: Err(IdbError::Abort),
                        ..
                    },
                    Some(14)
                ),
                (_, IdbEvent::TransactionAbort { .. }, Some(13)),
            ]
        ),
        "{sent:?}"
    );
    h.engine
        .commit_transaction(c1, TransactionId(12), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::TransactionComplete { .. }, Some(12))]
    ));

    // Another client's `open` notifies the connection and, as it isn't
    // closed, is blocked: neither is an answer.
    let probe = h.probe(20);
    h.engine
        .open_database(c2, probe, &sk, s("db"), Some(2), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::VersionChange { .. }, None)]
    ));
    h.engine
        .ack_version_change(c1, connection_id, indexed_db::RequestId(20), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::Blocked { .. }, None)]
    ));
    h.engine.close_connection(c1, connection_id, &mut h.events);
    let sent = h.sent();
    let [(_, IdbEvent::UpgradeNeeded { transaction_id, .. }, None)] = sent.as_slice() else {
        panic!("expected UpgradeNeeded with no reply, got {sent:?}");
    };
    let upgrade = *transaction_id;
    h.engine
        .abort_transaction(c2, upgrade, IdbError::Abort, &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [
            (_, IdbEvent::TransactionAbort { .. }, None),
            (_, IdbEvent::OpenError { .. }, Some(20)),
        ]
    ));

    let probe = h.probe(30);
    h.engine
        .delete_database(c2, probe, &sk, s("db"), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::DeleteSuccess { .. }, Some(30))]
    ));

    assert!(
        h.fates().iter().all(|(_, fate)| *fate == Fate::Answered),
        "{:?}",
        h.fates()
    );
}

#[test]
fn a_gone_clients_requests_are_forgotten_not_failed() {
    let mut h = Harness::new();
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let sk = origin_key("https://replies.test");
    let a2 = h.open_with_store(c2, "a", 1);
    let a1 = h.open_with_store(c1, "a", 3);

    // c1's transaction waits behind c2's write, with an operation queued.
    let probe = h.probe(100);
    h.engine.begin_transaction(
        c2,
        indexed_db::ConnectionId(a2),
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(101);
    h.engine
        .submit_op(c2, TransactionId(100), probe, put(1.0), &mut h.events);
    let probe = h.probe(10);
    h.engine.begin_transaction(
        c1,
        indexed_db::ConnectionId(a1),
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(11);
    h.engine
        .submit_op(c1, TransactionId(10), probe, put(2.0), &mut h.events);
    h.sent();
    // c1 has a write and a read running on two more databases.
    let c = h.open_with_store(c1, "c", 20);
    let d = h.open_with_store(c1, "d", 22);
    for (conn, id, mode) in [
        (c, 30, IdbTransactionMode::ReadWrite),
        (d, 31, IdbTransactionMode::ReadOnly),
    ] {
        let probe = h.probe(id);
        h.engine.begin_transaction(
            c1,
            indexed_db::ConnectionId(conn),
            probe,
            mode,
            vec![1],
            &mut h.events,
        );
    }
    // c1 is mid-upgrade on another database, its operation queued behind a
    // backfill it hasn't sent.
    let probe = h.probe(12);
    h.engine
        .open_database(c1, probe, &sk, s("b"), Some(1), &mut h.events);
    let sent = h.sent();
    let Some(upgrade) = sent.iter().find_map(|(_, event, _)| match event {
        IdbEvent::UpgradeNeeded { transaction_id, .. } => Some(*transaction_id),
        _ => None,
    }) else {
        panic!("expected UpgradeNeeded, got {sent:?}");
    };
    let mut op = |id, op| {
        let probe = h.probe(id);
        h.engine.submit_op(c1, upgrade, probe, op, &mut h.events);
    };
    op(
        40,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
    );
    op(41, put(1.0));
    op(
        42,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 1,
            name: s("i"),
            key_path: IdbKeyPath::Single(s("tag")),
            unique: false,
            multi_entry: false,
            backfill: vec![],
        },
    );
    op(43, TxOp::ScanStoreRecords { store_id: 1 });
    op(14, put(2.0));
    // And c1 waits on its own `open` of `a` at a new version, queued behind
    // both connections.
    let probe = h.probe(13);
    h.engine
        .open_database(c1, probe, &sk, s("a"), Some(2), &mut h.events);
    let sent = h.sent();
    assert!(
        sent.iter().all(|(_, _, id)| *id != Some(14)),
        "the operation waits on the backfill: {sent:?}"
    );

    h.engine.forget_client(c1, &mut h.events);
    let sent = h.sent();
    assert!(sent.iter().all(|(client, _, _)| *client == c2), "{sent:?}");
    h.engine
        .commit_transaction(c2, TransactionId(100), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(_, IdbEvent::TransactionComplete { .. }, Some(100))]
    ));

    let fates = h.fates();
    let fate = |id| fates.iter().find(|(n, _)| *n == id).map(|(_, fate)| *fate);
    for id in [10, 11, 12, 13, 14, 30, 31] {
        assert_eq!(fate(id), Some(Fate::Forgotten), "{id}: {fates:?}");
    }
    assert!(
        fates.iter().all(|(_, fate)| *fate != Fate::Dropped),
        "{fates:?}"
    );
}

#[test]
fn what_an_engine_holds_as_it_goes_is_dropped() {
    let mut h = Harness::new();
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let sk = origin_key("https://replies.test");
    let conn = h.open_with_store(c1, "a", 1);
    let probe = h.probe(10);
    h.engine.begin_transaction(
        c1,
        indexed_db::ConnectionId(conn),
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(11);
    h.engine.begin_transaction(
        c1,
        indexed_db::ConnectionId(conn),
        probe,
        IdbTransactionMode::ReadWrite,
        vec![1],
        &mut h.events,
    );
    let probe = h.probe(12);
    h.engine
        .submit_op(c1, TransactionId(11), probe, put(1.0), &mut h.events);
    let probe = h.probe(13);
    h.engine
        .open_database(c2, probe, &sk, s("a"), Some(2), &mut h.events);
    let probe = h.probe(14);
    h.engine
        .open_database(c2, probe, &sk, s("b"), Some(1), &mut h.events);
    h.sent();

    drop(h.engine);
    let fates = h.log.borrow().clone();
    let mut dropped: Vec<u64> = fates
        .iter()
        .filter(|(_, fate)| *fate == Fate::Dropped)
        .map(|(id, _)| *id)
        .collect();
    dropped.sort_unstable();
    assert_eq!(dropped, [10, 11, 12, 13, 14]);
}

#[test]
fn two_clients_may_number_their_transactions_alike() {
    let mut h = Harness::new();
    let c1 = ClientId(1);
    let c2 = ClientId(2);
    let a1 = h.open_with_store(c1, "a", 1);
    let a2 = h.open_with_store(c2, "a", 3);

    for (client, conn) in [(c1, a1), (c2, a2)] {
        let probe = h.probe(7);
        h.engine.begin_transaction(
            client,
            indexed_db::ConnectionId(conn),
            probe,
            IdbTransactionMode::ReadOnly,
            vec![1],
            &mut h.events,
        );
    }
    assert!(h.sent().is_empty(), "neither is refused as a duplicate");
    h.engine
        .commit_transaction(c1, TransactionId(7), &mut h.events);
    let sent = h.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [(client, IdbEvent::TransactionComplete { .. }, Some(7))] if *client == c1
        ),
        "{sent:?}"
    );
    // c2's is still running.
    let probe = h.probe(8);
    h.engine.submit_op(
        c2,
        TransactionId(7),
        probe,
        TxOp::Count {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::unbounded(),
        },
        &mut h.events,
    );
    let sent = h.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [(
                _,
                IdbEvent::OpResult {
                    result: Ok(TxOpResult::Count(0)),
                    ..
                },
                Some(8)
            )]
        ),
        "{sent:?}"
    );
    // c1's number is free again; an operation on it finds nothing.
    let probe = h.probe(9);
    h.engine
        .submit_op(c1, TransactionId(7), probe, put(1.0), &mut h.events);
    assert!(matches!(
        h.sent().as_slice(),
        [(
            _,
            IdbEvent::OpResult {
                result: Err(IdbError::TransactionInactive),
                ..
            },
            Some(9)
        )]
    ));
    h.engine
        .commit_transaction(c2, TransactionId(7), &mut h.events);
    h.sent();

    // Both write with the same number: c2's waits behind c1's, and so does
    // its operation.
    for (client, conn) in [(c1, a1), (c2, a2)] {
        let probe = h.probe(50);
        h.engine.begin_transaction(
            client,
            indexed_db::ConnectionId(conn),
            probe,
            IdbTransactionMode::ReadWrite,
            vec![1],
            &mut h.events,
        );
    }
    let probe = h.probe(51);
    h.engine
        .submit_op(c2, TransactionId(50), probe, put(2.0), &mut h.events);
    let sent = h.sent();
    assert!(sent.is_empty(), "{sent:?}");
    h.engine
        .commit_transaction(c1, TransactionId(50), &mut h.events);
    let sent = h.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [
                (first, IdbEvent::TransactionComplete { .. }, Some(50)),
                (second, IdbEvent::OpResult { result: Ok(_), .. }, Some(51)),
            ] if *first == c1 && *second == c2
        ),
        "{sent:?}"
    );
}

#[test]
fn a_backfill_no_one_waits_on_is_forgotten() {
    let mut h = Harness::new();
    let c1 = ClientId(1);
    let sk = origin_key("https://replies.test");
    let probe = h.probe(1);
    h.engine
        .open_database(c1, probe, &sk, s("db"), Some(1), &mut h.events);
    let sent = h.sent();
    let IdbEvent::UpgradeNeeded { transaction_id, .. } = sent[0].1 else {
        panic!("expected UpgradeNeeded, got {sent:?}");
    };
    let op = |h: &mut Harness, id, op| {
        let probe = h.probe(id);
        h.engine
            .submit_op(c1, transaction_id, probe, op, &mut h.events);
    };
    op(
        &mut h,
        2,
        TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        },
    );
    op(&mut h, 3, put(1.0));
    op(
        &mut h,
        4,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 1,
            name: s("i"),
            key_path: IdbKeyPath::Single(s("tag")),
            unique: true,
            multi_entry: false,
            backfill: vec![],
        },
    );
    op(&mut h, 5, TxOp::ScanStoreRecords { store_id: 1 });
    op(
        &mut h,
        0,
        TxOp::PopulateIndex {
            store_id: 1,
            index_id: 1,
            entries: vec![IndexBackfillEntry {
                primary_key: k_num(1.0),
                keys: vec![k_str("x")],
            }],
        },
    );
    h.sent();
    assert_eq!(h.fates().first(), Some(&(0, Fate::Forgotten)));

    // One that fails ends the transaction, whose abort answers its `open`.
    op(&mut h, 6, put(2.0));
    op(
        &mut h,
        7,
        TxOp::CreateIndex {
            store_id: 1,
            index_id: 2,
            name: s("j"),
            key_path: IdbKeyPath::Single(s("tag")),
            unique: true,
            multi_entry: false,
            backfill: vec![],
        },
    );
    op(&mut h, 8, TxOp::ScanStoreRecords { store_id: 1 });
    h.sent();
    h.log.borrow_mut().clear();
    op(
        &mut h,
        0,
        TxOp::PopulateIndex {
            store_id: 1,
            index_id: 2,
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
    );
    let sent = h.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [
                (
                    _,
                    IdbEvent::TransactionAbort {
                        error: IdbError::Constraint,
                        ..
                    },
                    None
                ),
                (_, IdbEvent::OpenError { .. }, Some(1)),
            ]
        ),
        "{sent:?}"
    );
    assert_eq!(h.fates(), [(0, Fate::Forgotten), (1, Fate::Answered)]);
}
