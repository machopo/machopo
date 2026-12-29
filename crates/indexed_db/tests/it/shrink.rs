//! A database's file written anew without its free pages, once the database
//! has been closed for a while.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexed_db::{
    ConnectionId, IdbError, IdbEvent, IndexedDbContext, IndexedDbLimits, RequestId, ShrinkJob, TxOp,
};
use protocol::indexed_db::IdbTransactionMode;
use site::StorageKey;

use crate::usage::{CLIENT, MB, Site, put};
use crate::{TempDir, db_file_names, list_all_files, origin_key, s};

const BLOB: &[u8] = b"kept beside its record";

fn key() -> StorageKey {
    origin_key("https://shrink.test/")
}

/// Past any wait before a shrinking starts.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn only_file(dir: &Path) -> PathBuf {
    let names = db_file_names(&dir.to_path_buf());
    assert_eq!(names.len(), 1, "{names:?}");
    dir.join(&names[0])
}

fn len(file: &Path) -> u64 {
    std::fs::metadata(file).unwrap().len()
}

/// A database of which most was deleted, closed.
fn emptied(site: &mut Site, name: &str) {
    let connection = site.make(&key(), name);
    site.run(connection, put(1.0, 5_000, BLOB));
    site.run(connection, put(2.0, MB, b""));
    let delete = TxOp::Delete {
        store_id: 1,
        range: protocol::indexed_db::IdbKeyRange::only(crate::k_num(2.0)),
    };
    site.run(connection, delete);
    site.close(connection);
}

/// Opens `name` and finds what [`emptied`] left in it.
fn check(site: &mut Site, name: &str) {
    let connection = site.make_again(&key(), name);
    check_open(site, connection);
    site.close(connection);
}

fn check_open(site: &mut Site, connection: ConnectionId) {
    let kept = site.get(connection, 1.0).unwrap();
    assert_eq!(kept.value, vec![7; 5_000]);
    assert_eq!(
        crate::read_all_blob_chunks(&mut site.engine, &kept.blobs[0], 7).unwrap(),
        BLOB
    );
    site.engine.release_blob(
        kept.blobs[0].instance_id,
        kept.blobs[0].blob_number.unwrap(),
    );
    assert_eq!(site.get(connection, 2.0), None);
}

fn start(site: &mut Site) -> ShrinkJob {
    site.engine
        .start_shrink(later())
        .expect("a database to shrink")
}

#[test]
fn a_closed_database_gives_back_what_was_deleted() {
    let tmp = TempDir::new("shrink");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    let file = only_file(&tmp.path());
    assert!(len(&file) > 1_000_000);
    // Not as it closes: a page may open it again.
    let at = site.engine.next_shrink_at().unwrap();
    assert!(at > Instant::now() && at <= Instant::now() + Duration::from_secs(2));
    assert!(
        site.engine
            .start_shrink(at - Duration::from_millis(1))
            .is_none()
    );

    let usage = site.engine.usage(&key());
    let job = site.engine.start_shrink(at).unwrap();
    // While it is written, it takes what it did.
    assert_eq!(site.engine.usage(&key()), usage);
    job.run();
    site.engine.finish_shrink(&mut site.events);
    assert!(len(&file) < 100_000, "{}", len(&file));
    assert_eq!(site.engine.usage(&key()), len(&file));
    assert!(site.engine.next_shrink_at().is_none());
    assert_eq!(
        list_all_files(&tmp.path())
            .iter()
            .filter(|name| name.contains("shrink"))
            .count(),
        0
    );
    check(&mut site, "a");
    // Nothing of it is free now.
    assert!(site.engine.next_shrink_at().is_none());
}

#[test]
fn only_one_worth_it_and_closed_is_shrunk() {
    // In memory, nothing is the disk's.
    let mut site = Site::new(None);
    emptied(&mut site, "a");
    assert!(site.engine.next_shrink_at().is_none());

    let tmp = TempDir::new("shrink-not");
    let mut site = Site::new(Some(tmp.path()));
    let connection = site.make(&key(), "a");
    for key in 1..=8 {
        site.run(connection, put(f64::from(key), MB / 4, b""));
    }
    let delete = |key| TxOp::Delete {
        store_id: 1,
        range: protocol::indexed_db::IdbKeyRange::only(crate::k_num(key)),
    };
    // An eighth free, then nearly half of it.
    site.run(connection, delete(1.0));
    site.close(connection);
    assert!(site.engine.next_shrink_at().is_none());
    let connection = site.make_again(&key(), "a");
    for key in [2.0, 3.0] {
        site.run(connection, delete(key));
    }
    assert!(site.engine.next_shrink_at().is_none());
    site.close(connection);
    assert!(site.engine.next_shrink_at().is_some());
    // Opened again before its time, and still open after it.
    let connection = site.make_again(&key(), "a");
    assert!(site.engine.start_shrink(later()).is_none());
    site.close(connection);
    start(&mut site).run();
}

#[test]
fn a_database_being_shrunk_is_opened_as_that_stops() {
    let tmp = TempDir::new("shrink-stopped");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    let file = only_file(&tmp.path());
    let was = len(&file);
    let job = start(&mut site);
    site.events.clear();
    site.engine
        .open_database(CLIENT, 900, &key(), s("a"), None, &mut site.events);
    site.engine.finish_shrink(&mut site.events);
    assert!(site.events.is_empty(), "{:?}", site.events);
    // Another database doesn't wait for it, nor is shrunk beside it.
    emptied(&mut site, "b");
    assert!(site.engine.start_shrink(later()).is_none());
    site.events.clear();

    job.run();
    site.engine.finish_shrink(&mut site.events);
    let connection = site.opened();
    assert_eq!(len(&file), was);
    check_open(&mut site, connection);
    site.close(connection);
    // Closed, it is tried again, after the other.
    for _ in 0..2 {
        start(&mut site).run();
        site.engine.finish_shrink(&mut site.events);
    }
    assert!(len(&file) < 100_000);
    check(&mut site, "a");
    check(&mut site, "b");
}

#[test]
fn a_copy_made_as_the_database_is_asked_for_is_used() {
    let tmp = TempDir::new("shrink-late");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    start(&mut site).run();
    site.events.clear();
    site.engine
        .open_database(CLIENT, 900, &key(), s("a"), None, &mut site.events);
    assert!(site.events.is_empty());
    site.engine.finish_shrink(&mut site.events);
    let connection = site.opened();
    assert!(len(&only_file(&tmp.path())) < 100_000);
    site.close(connection);
    check(&mut site, "a");
}

#[test]
fn a_database_being_shrunk_can_be_deleted() {
    let tmp = TempDir::new("shrink-deleted");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    let job = start(&mut site);
    site.events.clear();
    site.engine
        .delete_database(CLIENT, 900, &key(), s("a"), &mut site.events);
    assert!(site.events.is_empty());
    job.run();
    site.engine.finish_shrink(&mut site.events);
    assert_eq!(
        site.events.pop().map(|event| event.event),
        Some(IdbEvent::DeleteSuccess {
            request_id: RequestId(900),
            old_version: 1,
        })
    );
    assert_eq!(db_file_names(&tmp.path()), [""; 0]);
    assert_eq!(site.engine.usage(&key()), 0);
}

#[test]
fn clearing_a_site_stops_the_shrinking_of_its_databases() {
    let tmp = TempDir::new("shrink-cleared");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    let job = start(&mut site);
    site.events.clear();
    // One waits to open it, which the clearing refuses.
    site.engine
        .open_database(CLIENT, 900, &key(), s("a"), None, &mut site.events);
    let began = Arc::new(AtomicBool::new(false));
    let running = std::thread::spawn({
        let began = Arc::clone(&began);
        move || {
            // Long enough that a clearing that doesn't wait is done by then.
            std::thread::sleep(Duration::from_millis(100));
            began.store(true, Ordering::Release);
            job.run();
        }
    });
    site.engine.delete_for_storage_key(&key(), &mut site.events);
    // Windows removes no file the job still has open.
    assert!(began.load(Ordering::Acquire));
    assert_eq!(
        site.events.pop().map(|event| event.event),
        Some(IdbEvent::OpenError {
            request_id: RequestId(900),
            error: IdbError::Abort,
        })
    );
    assert!(
        list_all_files(&tmp.path())
            .iter()
            .all(|name| !name.contains("db-")),
        "{:?}",
        list_all_files(&tmp.path())
    );
    running.join().unwrap();
    site.engine.finish_shrink(&mut site.events);
    assert!(site.events.is_empty());
    let connection = site.make(&key(), "a");
    assert_eq!(site.get(connection, 1.0), None);
}

#[test]
fn a_client_gone_while_it_waits_leaves_the_shrinking() {
    let tmp = TempDir::new("shrink-forgotten");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    let job = start(&mut site);
    site.engine
        .open_database(CLIENT, 900, &key(), s("a"), None, &mut site.events);
    site.events.clear();
    site.engine.forget_client(CLIENT, &mut site.events);
    // Still being written: not to be opened beside it.
    site.engine
        .open_database(CLIENT, 901, &key(), s("a"), None, &mut site.events);
    assert!(site.events.is_empty());
    job.run();
    site.engine.finish_shrink(&mut site.events);
    let connection = site.opened();
    site.close(connection);
    check(&mut site, "a");
}

#[test]
fn a_blob_a_page_holds_puts_it_off() {
    let tmp = TempDir::new("shrink-blob");
    let mut site = Site::new(Some(tmp.path()));
    let connection = site.make(&key(), "a");
    site.run(connection, put(1.0, 5_000, b""));
    site.run(connection, put(2.0, 1_000, &vec![9; MB]));
    let held = site.get(connection, 2.0).unwrap().blobs.remove(0);
    site.run(connection, TxOp::Clear { store_id: 1 });
    site.run(connection, put(3.0, MB, b""));
    site.run(
        connection,
        TxOp::Delete {
            store_id: 1,
            range: protocol::indexed_db::IdbKeyRange::only(crate::k_num(3.0)),
        },
    );
    site.close(connection);
    assert!(site.engine.next_shrink_at().is_none());
    assert_eq!(
        crate::read_all_blob_chunks(&mut site.engine, &held, 100_000).unwrap(),
        vec![9; MB]
    );
    site.engine
        .release_blob(held.instance_id, held.blob_number.unwrap());
    start(&mut site).run();
    site.engine.finish_shrink(&mut site.events);
    assert!(len(&only_file(&tmp.path())) < 100_000);
}

#[test]
fn what_a_crash_left_of_a_copy_is_removed() {
    let tmp = TempDir::new("shrink-crash");
    std::fs::create_dir_all(tmp.path()).unwrap();
    let left = ["db-0a.sqlite.shrink", "db-0a.sqlite.shrink-journal"];
    let others = ["Catalog.shrink", "db-0a.sqlite.corrupt", "shrink"];
    for name in left.iter().chain(&others) {
        std::fs::write(tmp.path().join(name), b"x").unwrap();
    }
    let _site = Site::new(Some(tmp.path()));
    for name in left {
        assert!(!tmp.path().join(name).exists(), "{name}");
    }
    for name in others {
        assert!(tmp.path().join(name).exists(), "{name}");
    }
}

/// The service does it all by itself: the job on a thread of its own, once
/// the database has been closed long enough.
#[test]
fn the_service_shrinks_a_closed_database() {
    let tmp = TempDir::new("shrink-service");
    let mut site = Site::new(Some(tmp.path()));
    emptied(&mut site, "a");
    drop(site);
    let file = only_file(&tmp.path());
    let was = len(&file);

    let opened = Arc::new(Mutex::new(None));
    let told = Arc::clone(&opened);
    let service: IndexedDbContext = IndexedDbContext::new(
        Some(tmp.path()),
        Arc::new(move |_, event, _| {
            if let IdbEvent::OpenSuccess { connection_id, .. } = event {
                *told.lock().unwrap() = Some(connection_id);
            }
        }),
    );
    service.open_database(CLIENT, 1, key(), s("a"), None);
    assert!(service.flush());
    let connection = opened.lock().unwrap().take().unwrap();
    service.begin_transaction(CLIENT, connection, 2, IdbTransactionMode::ReadOnly, vec![1]);
    service.close_connection(CLIENT, connection);
    service.commit_transaction(CLIENT, indexed_db::TransactionId(2));
    let deadline = Instant::now() + Duration::from_secs(60);
    while len(&file) == was {
        assert!(Instant::now() < deadline, "still {was} bytes");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(len(&file) < 100_000);

    let (tell, usage) = std::sync::mpsc::channel();
    service.usage(0, key(), Box::new(move |bytes| tell.send(bytes).unwrap()));
    assert_eq!(
        usage.recv_timeout(Duration::from_secs(60)).unwrap(),
        Some(len(&file))
    );
    service.close();
    assert!(service.closed_by(Instant::now() + Duration::from_secs(60)));
}

/// Told in turn: behind what its own renderer asked for before, and refused
/// when that is too much.
#[test]
fn usage_waits_its_turn() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let told = Arc::clone(&events);
    let service: IndexedDbContext = IndexedDbContext::with_limits(
        None,
        IndexedDbLimits {
            max_queue_ops_per_renderer: 2,
            ..IndexedDbLimits::default()
        },
        Arc::new(move |_, event, _| {
            if matches!(event, IdbEvent::UpgradeNeeded { .. }) {
                told.lock().unwrap().push("made".to_owned());
            }
        }),
    );
    service.register_client(CLIENT, 7);
    service.set_renderer_paused(7, true);
    let ask = |label: &'static str| {
        let told = Arc::clone(&events);
        service.usage(
            7,
            key(),
            Box::new(move |bytes| {
                let said = bytes.map(|bytes| bytes > 0);
                told.lock().unwrap().push(format!("{label}: {said:?}"));
            }),
        );
    };
    service.open_database(CLIENT, 1, key(), s("a"), Some(1));
    ask("asked");
    ask("one too many");
    service.set_renderer_paused(7, false);
    assert!(service.flush());
    assert_eq!(
        *events.lock().unwrap(),
        ["one too many: None", "made", "asked: Some(true)"]
    );
}
