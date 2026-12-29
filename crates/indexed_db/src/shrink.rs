//! Writing a database's file anew without its free pages, so that what a
//! page deleted is the disk's again (Chromium's `DatabaseConnection`, whose
//! `TryVacuum` runs as the last connection closes).
//!
//! Chromium's `VACUUM` copies twice: into a temporary file, and back over the
//! original. `VACUUM INTO` writes the copy beside the original, which then
//! takes its name: half the writing, half the room, the page's data nowhere
//! but in the profile, and an original that is whole whenever this is
//! stopped.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use sql::rusqlite::{self, Connection, OpenFlags};

/// How long a database stays closed before it is shrunk (Chromium's
/// `kDestructionGracePeriod`): a page that opens one for each of its steps
/// would start a copy, and end it, at every one of them.
pub(crate) const SHRINK_DELAY: Duration = Duration::from_secs(2);

/// What a copy's name has after the database's: nothing takes it for a
/// database, and what a crash leaves is known by it.
pub(crate) const COPY_SUFFIX: &str = ".shrink";

/// A database being shrunk, which nothing may open till it is done.
/// Dropped, it is stopped, waited for, and its copy removed.
pub(crate) struct Shrink {
    source: PathBuf,
    copy: PathBuf,
    cancelled: Arc<AtomicBool>,
    /// Whether the copy was made; closed without a word if the job never
    /// ran.
    ended: Receiver<bool>,
}

/// The copying, for a thread of its own: it takes as long as the disk does.
pub struct ShrinkJob {
    dir: PathBuf,
    source: PathBuf,
    copy: PathBuf,
    used_bytes: u64,
    cancelled: Arc<AtomicBool>,
    ended: Sender<bool>,
}

#[derive(Debug)]
enum ShrinkError {
    /// It would leave the disk too full.
    NoRoom,
    /// SQLite takes the copy's name as text.
    PathNotUnicode,
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
}

impl std::fmt::Display for ShrinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRoom => write!(f, "too little room on the disk for a copy"),
            Self::PathNotUnicode => write!(f, "a path that isn't Unicode"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Sqlite(error) => write!(f, "{error}"),
        }
    }
}

impl From<std::io::Error> for ShrinkError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for ShrinkError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// Prepares the shrinking of `filename` in `dir`, whose data takes
/// `used_bytes`. No connection may have it open.
pub(crate) fn shrink(dir: &Path, filename: &str, used_bytes: u64) -> (Shrink, ShrinkJob) {
    let source = dir.join(filename);
    let copy = dir.join(format!("{filename}{COPY_SUFFIX}"));
    let cancelled = Arc::new(AtomicBool::new(false));
    let (tell, ended) = crossbeam_channel::bounded(1);
    (
        Shrink {
            source: source.clone(),
            copy: copy.clone(),
            cancelled: Arc::clone(&cancelled),
            ended,
        },
        ShrinkJob {
            dir: dir.to_path_buf(),
            source,
            copy,
            used_bytes,
            cancelled,
            ended: tell,
        },
    )
}

impl Shrink {
    /// Stops the copying, within a row's copy: something waits for the
    /// database.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether the copy was made, once the job has ended; `None` till then.
    pub(crate) fn ended(&self) -> Option<bool> {
        match self.ended.try_recv() {
            Ok(copied) => Some(copied),
            Err(TryRecvError::Disconnected) => Some(false),
            Err(TryRecvError::Empty) => None,
        }
    }

    /// Puts the copy in the original's place. It holds the same data
    /// whenever it was made: nothing has written the original since.
    pub(crate) fn replace(&self) -> std::io::Result<()> {
        std::fs::rename(&self.copy, &self.source)?;
        // The new name has to be on the disk before a transaction in the new
        // file is: the system crashing would bring back the original without
        // it. Windows logs names as it does what is written after them.
        #[cfg(unix)]
        if let Some(dir) = self.source.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}

impl Drop for Shrink {
    fn drop(&mut self) {
        self.cancel();
        // Closed once the job, and the files it opened, are gone.
        while self.ended.recv().is_ok() {}
        if let Err(err) = remove_copy(&self.copy) {
            tracing::warn!(copy = %self.copy.display(), %err, "failed to remove a shrunk IndexedDB copy");
        }
    }
}

impl ShrinkJob {
    pub fn run(self) {
        let copied = match self.copy() {
            Ok(()) => true,
            Err(_) if self.cancelled.load(Ordering::Relaxed) => false,
            Err(err) => {
                tracing::warn!(source = %self.source.display(), %err, "failed to shrink an IndexedDB database");
                false
            }
        };
        // Refused only if no one waits for it.
        let _ = self.ended.send(copied);
    }

    fn copy(&self) -> Result<(), ShrinkError> {
        let copy = self.copy.to_str().ok_or(ShrinkError::PathNotUnicode)?;
        remove_copy(&self.copy)?;
        let available = ipc::platform::available_disk_space(&self.dir)?;
        let total = ipc::platform::total_disk_space(&self.dir)?;
        if !has_room(self.used_bytes, available, total) {
            return Err(ShrinkError::NoRoom);
        }
        let mut connection = Connection::open_with_flags(
            &self.source,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::ZERO)?;
        // Asked at each row, which may be 64 MiB: every so many steps would
        // be every so many rows. (`sqlite3_interrupt` says nothing to a
        // statement that starts after it.)
        let cancelled = Arc::clone(&self.cancelled);
        connection.progress_handler(1, Some(move || cancelled.load(Ordering::Relaxed)))?;
        // On the disk once it returns, as the default `synchronous` has it.
        connection.execute("VACUUM INTO ?1", [copy])?;
        Ok(())
    }
}

/// Whether a disk with `available` bytes free of `total` takes a copy of
/// `used` and has a hundredth of itself left, as Chromium leaves it.
fn has_room(used: u64, available: u64, total: u64) -> bool {
    available >= used.saturating_add(total.div_euclid(100))
}

/// Removes a copy and its journal, if they are there.
fn remove_copy(copy: &Path) -> std::io::Result<()> {
    let mut journal = copy.to_path_buf().into_os_string();
    journal.push("-journal");
    for file in [copy.to_path_buf(), PathBuf::from(journal)] {
        match std::fs::remove_file(&file) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_leaves_a_hundredth_of_the_disk() {
        assert!(has_room(50, 60, 1_000));
        assert!(!has_room(51, 60, 1_000));
        assert!(!has_room(u64::MAX, u64::MAX - 1, 1_000));
    }

    /// A database with three rows, of which the middle one is gone.
    fn database(dir: &Path) -> PageCountsOf {
        let path = dir.join("db-a.sqlite");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "PRAGMA user_version = 7;
                 CREATE TABLE t (id INTEGER PRIMARY KEY, b BLOB);
                 INSERT INTO t VALUES (1, zeroblob(5000)), (20, zeroblob(900000)),
                     (300, zeroblob(5000));
                 DELETE FROM t WHERE id = 20;",
            )
            .unwrap();
        PageCountsOf(path)
    }

    struct PageCountsOf(PathBuf);

    impl PageCountsOf {
        fn len(&self) -> u64 {
            std::fs::metadata(&self.0).unwrap().len()
        }

        fn rows(&self) -> Vec<(i64, i64)> {
            let connection = Connection::open(&self.0).unwrap();
            let version: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, 7);
            let mut rows = connection
                .prepare("SELECT id, length(b) FROM t ORDER BY id")
                .unwrap();
            rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_copy_takes_the_databases_place_without_its_free_pages() {
        let dir = base::ScopedTempDir::new("idb-shrink").unwrap();
        let database = database(dir.path());
        let was = database.len();
        assert!(was > 900_000);
        // What a crash left is no obstacle.
        std::fs::write(dir.path().join("db-a.sqlite.shrink"), b"half of one").unwrap();
        let (shrink, job) = shrink(dir.path(), "db-a.sqlite", 20_000);
        assert_eq!(shrink.ended(), None);
        job.run();
        assert_eq!(shrink.ended(), Some(true));
        assert_eq!(database.len(), was);
        shrink.replace().unwrap();
        drop(shrink);
        assert!(database.len() < 50_000, "{}", database.len());
        assert_eq!(database.rows(), [(1, 5_000), (300, 5_000)]);
        assert_eq!(files(dir.path()), ["db-a.sqlite"]);
    }

    #[test]
    fn one_stopped_or_never_run_leaves_the_database_as_it_was() {
        let dir = base::ScopedTempDir::new("idb-shrink-stopped").unwrap();
        let database = database(dir.path());
        let was = std::fs::read(&database.0).unwrap();
        let (stopped, job) = shrink(dir.path(), "db-a.sqlite", 20_000);
        stopped.cancel();
        job.run();
        assert_eq!(stopped.ended(), Some(false));
        drop(stopped);
        assert_eq!(files(dir.path()), ["db-a.sqlite"]);

        let (never, job) = shrink(dir.path(), "db-a.sqlite", 20_000);
        drop(job);
        assert_eq!(never.ended(), Some(false));
        drop(never);

        let (full, job) = shrink(dir.path(), "db-a.sqlite", u64::MAX);
        job.run();
        assert_eq!(full.ended(), Some(false));
        drop(full);

        // Made, but its site is cleared before it is put in place.
        let (unwanted, job) = shrink(dir.path(), "db-a.sqlite", 20_000);
        job.run();
        assert_eq!(unwanted.ended(), Some(true));
        drop(unwanted);
        assert_eq!(std::fs::read(&database.0).unwrap(), was);
        assert_eq!(files(dir.path()), ["db-a.sqlite"]);
    }

    #[test]
    fn dropping_one_waits_for_its_job() {
        let dir = base::ScopedTempDir::new("idb-shrink-dropped").unwrap();
        let database = database(dir.path());
        let (shrink, job) = shrink(dir.path(), "db-a.sqlite", 20_000);
        let running = std::thread::spawn(move || job.run());
        drop(shrink);
        // Windows removes no file that is open.
        std::fs::remove_file(&database.0).unwrap();
        assert_eq!(files(dir.path()), [""; 0]);
        running.join().unwrap();
    }
}
