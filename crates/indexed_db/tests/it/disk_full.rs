//! A disk with no room for what a page writes. SQLite says the same of a file
//! that may have no more pages.

use indexed_db::{IdbError, IdbEvent, IndexedDbLimits, QuerySource, RequestId, TxOp, TxOpResult};
use protocol::indexed_db::{IdbKeyRange, IdbTransactionMode};

use crate::usage::{CLIENT, MB, Site, put};
use crate::{TempDir, origin_key, s};

fn limited(dir: Option<std::path::PathBuf>, pages: u32) -> Site {
    Site::with_limits(
        dir,
        IndexedDbLimits {
            max_database_pages: Some(pages),
            ..IndexedDbLimits::default()
        },
    )
}

#[test]
fn a_write_there_is_no_room_for_undoes_its_whole_transaction() {
    let tmp = TempDir::new("disk-full");
    for dir in [None, Some(tmp.path())] {
        let mut site = limited(dir, 100);
        let sk = origin_key("https://full.test/");
        let connection = site.make(&sk, "a");
        site.run(connection, put(1.0, 1_000, b""));
        let before = site.engine.usage(&sk);

        // The one with no room for it, and two behind it: a second big one
        // could be told the same, a small one would fit.
        let tx = site.begin(connection);
        site.op(tx, put(2.0, 1_000, b"")).unwrap();
        site.engine.set_client_renderer(CLIENT, 1);
        site.engine.set_renderer_paused(1, true);
        site.events.clear();
        for (request, bytes) in [(101, MB), (102, 1_000), (103, 1_000)] {
            site.engine.submit_op(
                CLIENT,
                tx,
                request,
                put(request as f64, bytes, b""),
                &mut site.events,
            );
        }
        site.engine.commit_transaction(CLIENT, tx, &mut site.events);
        assert!(site.events.is_empty());
        site.engine.set_renderer_paused(1, false);
        while site.engine.pump_deferred_work(&mut site.events) {}

        let refused = |request, error| IdbEvent::OpResult {
            transaction_id: tx,
            request_id: RequestId(request),
            result: Err(error),
        };
        let events: Vec<IdbEvent> = site.events.drain(..).map(|event| event.event).collect();
        assert_eq!(
            events,
            [
                refused(101, IdbError::DiskFull),
                refused(102, IdbError::Abort),
                refused(103, IdbError::Abort),
                IdbEvent::TransactionAbort {
                    transaction_id: tx,
                    error: IdbError::DiskFull,
                },
            ]
        );

        // What was there before it is there, and nothing of it.
        assert!(site.get(connection, 1.0).is_some());
        for key in [2.0, 101.0, 102.0, 103.0] {
            assert_eq!(site.get(connection, key), None, "{key}");
        }
        assert_eq!(site.engine.usage(&sk), before);
        // The database goes on: one that fits is kept.
        site.run(connection, put(3.0, 1_000, b""));
        assert!(site.get(connection, 3.0).is_some());
    }
}

#[test]
fn a_full_database_is_still_read() {
    let tmp = TempDir::new("disk-full-read");
    for dir in [None, Some(tmp.path())] {
        let mut site = limited(dir, 40);
        let connection = site.make(&origin_key("https://full.test/"), "a");
        let mut last = 0_u32;
        loop {
            let tx = site.begin(connection);
            site.events.clear();
            let request = site.number();
            site.engine.submit_op(
                CLIENT,
                tx,
                request,
                put(f64::from(last + 1), 4_000, b""),
                &mut site.events,
            );
            match site.events.remove(0).event {
                IdbEvent::OpResult { result: Ok(_), .. } => site.commit(tx),
                full => {
                    assert_eq!(
                        full,
                        IdbEvent::OpResult {
                            transaction_id: tx,
                            request_id: RequestId(request),
                            result: Err(IdbError::DiskFull),
                        }
                    );
                    break;
                }
            }
            last += 1;
        }
        assert!(last > 5, "{last}");
        let tx = site.begin_mode(connection, IdbTransactionMode::ReadOnly);
        let read = site.op(
            tx,
            TxOp::Count {
                source: QuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::unbounded(),
            },
        );
        assert_eq!(read, Ok(TxOpResult::Count(last.into())));
        site.commit(tx);
    }
}

#[test]
fn an_upgrade_there_is_no_room_for_leaves_the_version_it_had() {
    let mut site = limited(None, 100);
    let sk = origin_key("https://full.test/");
    let connection = site.make(&sk, "a");
    site.close(connection);
    site.events.clear();
    site.engine
        .open_database(CLIENT, 200, &sk, s("a"), Some(2), &mut site.events);
    let Some(IdbEvent::UpgradeNeeded { transaction_id, .. }) =
        site.events.pop().map(|event| event.event)
    else {
        panic!("expected an upgrade");
    };
    let store = TxOp::CreateObjectStore {
        store_id: 2,
        name: s("t"),
        key_path: None,
        auto_increment: false,
    };
    assert!(matches!(
        site.op(transaction_id, store),
        Ok(TxOpResult::ObjectStoreCreated(_))
    ));
    site.engine.submit_op(
        CLIENT,
        transaction_id,
        201,
        put(1.0, MB, b""),
        &mut site.events,
    );
    let events: Vec<IdbEvent> = site.events.drain(..).map(|event| event.event).collect();
    assert_eq!(
        events[1..],
        [
            IdbEvent::TransactionAbort {
                transaction_id,
                error: IdbError::DiskFull,
            },
            IdbEvent::OpenError {
                request_id: RequestId(200),
                error: IdbError::Abort,
            },
        ]
    );
    site.engine
        .open_database(CLIENT, 202, &sk, s("a"), None, &mut site.events);
    let Some(IdbEvent::OpenSuccess { metadata, .. }) = site.events.pop().map(|event| event.event)
    else {
        panic!("expected it to open");
    };
    assert_eq!(metadata.version, 1);
    assert_eq!(metadata.object_stores.len(), 1);
}

#[test]
fn a_database_there_is_no_room_for_isnt_made() {
    let tmp = TempDir::new("disk-full-open");
    for dir in [None, Some(tmp.path())] {
        // Fewer than its tables take.
        let mut site = limited(dir, 4);
        let sk = origin_key("https://full.test/");
        site.engine
            .open_database(CLIENT, 1, &sk, s("a"), Some(1), &mut site.events);
        assert_eq!(
            site.events.pop().map(|event| event.event),
            Some(IdbEvent::OpenError {
                request_id: RequestId(1),
                error: IdbError::DiskFull,
            })
        );
        assert_eq!(site.engine.usage(&sk), 0);
    }
}
