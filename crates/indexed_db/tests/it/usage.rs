//! What a site is told its databases take, and what the tests of their files
//! share: one database with one store, written to and read.

use std::path::PathBuf;

use indexed_db::{
    BlobInput, ClientId, ConnectionId, IdbError, IdbEvent, IndexedDbEngine, IndexedDbLimits,
    QuerySource, RecordInput, StoredValue, TargetedEvent, TransactionId, TxOp, TxOpResult,
};
use protocol::indexed_db::{IdbKeyRange, IdbTransactionMode};
use site::StorageKey;
use url::Url;

use crate::{TempDir, k_num, open_and_upgrade, origin_key, run_op, s};

pub(crate) const CLIENT: ClientId = ClientId(1);
pub(crate) const MB: usize = 1_000_000;

/// An engine and the numbers its requests take, each its own.
pub(crate) struct Site {
    pub(crate) engine: IndexedDbEngine,
    pub(crate) events: Vec<TargetedEvent>,
    next: u64,
}

impl Site {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self::with_limits(dir, IndexedDbLimits::default())
    }

    pub(crate) fn with_limits(dir: Option<PathBuf>, limits: IndexedDbLimits) -> Self {
        Self {
            engine: IndexedDbEngine::with_limits(dir, limits),
            events: Vec::new(),
            next: 1,
        }
    }

    pub(crate) fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The database `name`, made with a store numbered 1.
    pub(crate) fn make(&mut self, sk: &StorageKey, name: &str) -> ConnectionId {
        let (request, op) = (self.number(), self.number());
        let store = TxOp::CreateObjectStore {
            store_id: 1,
            name: s("s"),
            key_path: None,
            auto_increment: false,
        };
        open_and_upgrade(
            &mut self.engine,
            CLIENT,
            sk,
            s(name),
            Some(1),
            request,
            |engine, tx, _| {
                run_op(engine, CLIENT, tx, op, store).unwrap();
            },
        )
        .0
    }

    pub(crate) fn begin(&mut self, connection: ConnectionId) -> TransactionId {
        self.begin_mode(connection, IdbTransactionMode::ReadWrite)
    }

    pub(crate) fn begin_mode(
        &mut self,
        connection: ConnectionId,
        mode: IdbTransactionMode,
    ) -> TransactionId {
        let tx = TransactionId(self.number());
        self.engine
            .begin_transaction(CLIENT, connection, tx.0, mode, vec![1], &mut self.events);
        tx
    }

    pub(crate) fn op(&mut self, tx: TransactionId, op: TxOp) -> Result<TxOpResult, IdbError> {
        let request = self.number();
        run_op(&mut self.engine, CLIENT, tx, request, op)
    }

    pub(crate) fn commit(&mut self, tx: TransactionId) {
        self.events.clear();
        self.engine.commit_transaction(CLIENT, tx, &mut self.events);
        assert_eq!(
            self.events.pop().map(|event| event.event),
            Some(IdbEvent::TransactionComplete { transaction_id: tx })
        );
    }

    /// `op` in a transaction of its own.
    pub(crate) fn run(&mut self, connection: ConnectionId, op: TxOp) -> TxOpResult {
        let tx = self.begin(connection);
        let result = self.op(tx, op).unwrap();
        self.commit(tx);
        result
    }

    pub(crate) fn get(&mut self, connection: ConnectionId, key: f64) -> Option<StoredValue> {
        let get = TxOp::Get {
            source: QuerySource::ObjectStore { store_id: 1 },
            range: IdbKeyRange::only(k_num(key)),
        };
        match self.run(connection, get) {
            TxOpResult::OptionalValue(value) => value,
            other => panic!("expected a value, got {other:?}"),
        }
    }

    pub(crate) fn close(&mut self, connection: ConnectionId) {
        self.engine
            .close_connection(CLIENT, connection, &mut self.events);
    }
}

pub(crate) fn put(key: f64, bytes: usize, blob: &[u8]) -> TxOp {
    TxOp::Put {
        store_id: 1,
        record: RecordInput {
            key: Some(k_num(key)),
            value: vec![7; bytes],
            blobs: if blob.is_empty() {
                Vec::new()
            } else {
                vec![BlobInput {
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: blob.to_vec(),
                }]
            },
            index_keys: Vec::new(),
            no_overwrite: false,
        },
    }
}

#[test]
fn usage_is_what_a_sites_own_databases_take() {
    // On the disk: each database kept open once closed, or none.
    let (kept, not_kept) = (TempDir::new("usage-kept"), TempDir::new("usage"));
    for (dir, max_idle_dbs) in [
        (None, 0),
        (Some(kept.path()), 64),
        (Some(not_kept.path()), 0),
    ] {
        let kept_open = dir.is_none() || max_idle_dbs > 0;
        let mut site = Site::with_limits(
            dir.clone(),
            IndexedDbLimits {
                max_idle_dbs,
                ..IndexedDbLimits::default()
            },
        );
        let own = origin_key("https://usage.test/");
        let other = origin_key("https://other.test/");
        // The same origin, in another site's page.
        let origin = |url| Url::parse(url).unwrap().origin();
        let framed = StorageKey::of_frame(
            &origin("https://usage.test/"),
            [&origin("https://other.test/")],
        );
        assert_eq!(site.engine.usage(&own), 0);
        assert!(dir.as_ref().is_none_or(|dir| !dir.exists()));

        let first = site.make(&own, "a");
        let empty = site.engine.usage(&own);
        assert!((1..100_000).contains(&empty), "{empty}");
        site.run(first, put(1.0, MB, b""));
        let one = site.engine.usage(&own);
        assert!((1_000_000..1_200_000).contains(&one), "{one}");
        assert_eq!(site.engine.usage(&other), 0);
        assert_eq!(site.engine.usage(&framed), 0);

        let second = site.make(&own, "b");
        site.run(second, put(1.0, 2 * MB, &vec![1; MB]));
        let both = site.engine.usage(&own);
        assert!((4_000_000..4_400_000).contains(&both), "{both}");

        // Closed, whether its file is still open or not, it takes as much.
        site.close(first);
        site.close(second);
        assert_eq!(site.engine.open_store_count() > 0, kept_open);
        assert_eq!(site.engine.usage(&own), both);

        // What is deleted is off it at once, the file as long as it was.
        let second = site.make_again(&own, "b");
        site.run(second, TxOp::Clear { store_id: 1 });
        let cleared = site.engine.usage(&own);
        assert!(
            (one..one + 200_000).contains(&cleared),
            "{cleared} after {both}"
        );
        site.close(second);
        assert_eq!(site.engine.usage(&own), cleared);

        for name in ["a", "b"] {
            let request = site.number();
            site.engine
                .delete_database(CLIENT, request, &own, s(name), &mut site.events);
        }
        assert_eq!(site.engine.usage(&own), 0);
    }
}

#[test]
fn an_opaque_origin_uses_nothing() {
    let mut site = Site::new(None);
    assert_eq!(site.engine.usage(&origin_key("data:text/html,hi")), 0);
}

impl Site {
    /// `name`'s database, which is there.
    pub(crate) fn make_again(&mut self, sk: &StorageKey, name: &str) -> ConnectionId {
        self.events.clear();
        let request = self.number();
        self.engine
            .open_database(CLIENT, request, sk, s(name), None, &mut self.events);
        self.opened()
    }

    /// The connection the one event is about.
    pub(crate) fn opened(&mut self) -> ConnectionId {
        match self.events.pop().map(|event| event.event) {
            Some(IdbEvent::OpenSuccess { connection_id, .. }) if self.events.is_empty() => {
                connection_id
            }
            other => panic!("expected OpenSuccess alone, got {other:?}"),
        }
    }
}
