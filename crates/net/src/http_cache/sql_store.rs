//! The HTTP cache on disk (Chromium's SQL disk cache backend,
//! `net/disk_cache/sql/`'s `SqlPersistentStore`): one SQLite database, the
//! profile's cache folder's `Cache`, on a thread of its own so the network
//! service's never waits on the disk. A response is a row of `resources`,
//! its head; what there is of its body is rows of `blobs`, pieces written
//! as they come. A row is kept once it is its key's entry: one that isn't
//! (its load still going, or the browser gone before it ended) isn't read,
//! and goes at the next start; so does one no key has any more, left for the
//! body still read from it. A body is read a piece at a time, a `blobs` row
//! or what is wanted of it; its first comes with the head, so a small one
//! takes one trip. Of one not all there, what is, is read the same way.
//!
//! Commits don't wait for the disk (`synchronous=OFF`): what was written
//! survives machopo crashing, not the system. A database found damaged in
//! use is razed, and the cache starts over empty (`RazeAndPoison`).

use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

use base::memory::{self, Part};
use bytes::Bytes;
use sql::rusqlite::{self, OptionalExtension, params};
use sql::{Database, Synchronous};
use tokio::sync::oneshot;

use super::entry::{EntryId, StoredResponse};
use super::pieces::Pieces;
use super::range::ByteRange;
use super::vary::VaryData;
use crate::cookies::Time;
use crate::database_thread::DatabaseThread;

/// The database's file in the cache folder (Chromium's `Cache_Data` is a
/// folder of its backend's files).
const DATABASE: &str = "Cache";

/// [`SCHEMA`]'s version: a database of another is started over (Chromium's
/// is too), as what it has can be had again.
const VERSION: u32 = 2;

/// A response's head is in columns of its own; its `Vary` is `NULL` for
/// none, empty for one no request matches, else its values' SHA-256 (never
/// the values: a `Vary: Cookie` would put the cookie on disk). Times are
/// microseconds since the Unix epoch. `length` is how long all of its body
/// is, `NULL` until that is known; `size` what the entry takes. A body's
/// piece starts at `start`, its offset in the body.
const SCHEMA: &str = "CREATE TABLE resources (
        res_id INTEGER PRIMARY KEY,
        cache_key TEXT NOT NULL,
        kept INTEGER NOT NULL,
        last_used INTEGER NOT NULL,
        size INTEGER NOT NULL,
        length INTEGER,
        status INTEGER NOT NULL,
        status_text TEXT NOT NULL,
        protocol TEXT NOT NULL,
        headers BLOB NOT NULL,
        request_time INTEGER NOT NULL,
        response_time INTEGER NOT NULL,
        vary BLOB
    );
    CREATE INDEX resources_by_key ON resources (cache_key);
    CREATE TABLE blobs (
        res_id INTEGER NOT NULL,
        start INTEGER NOT NULL,
        blob BLOB NOT NULL,
        PRIMARY KEY (res_id, start)
    ) WITHOUT ROWID;";

/// The highest number a database's entries may have as it is opened, which
/// leaves enough for those to come. This machopo gives none near it: one
/// that has it is damaged.
const MAX_ENTRY_ID: EntryId = i64::MAX / 2;

/// A key's entry as the database has it, for the cache's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexEntry {
    pub(crate) id: EntryId,
    pub(crate) key: String,
    pub(crate) size: u64,
    pub(crate) last_used: Time,
}

/// An entry as it is opened: its head, how long all of its body is, what
/// there is of it, the part of it that was asked for, if not all, and the
/// first piece of that, empty if it isn't there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opened {
    pub(crate) response: StoredResponse,
    pub(crate) length: u64,
    pub(crate) pieces: Pieces<u64>,
    pub(crate) part: Option<Range<u64>>,
    pub(crate) first: Bytes,
}

/// Entries that are no longer a key's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gone {
    /// Those whose rows go, also what was written of one not kept.
    pub(crate) deleted: Vec<EntryId>,
    /// Those whose rows stay until they are read, or the next start.
    pub(crate) doomed: Vec<EntryId>,
}

impl Gone {
    pub(crate) fn deleted(id: EntryId) -> Self {
        Self {
            deleted: vec![id],
            doomed: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.deleted.is_empty() && self.doomed.is_empty()
    }
}

/// What the thread is told to do (Chromium's store's operations), and the
/// order to close. An entry is known by its number: a key may have several
/// at once, being written, or no longer its.
enum Op {
    Open(EntryId, Option<ByteRange>, oneshot::Sender<Option<Opened>>),
    /// The first piece there is of these bytes of the entry's body.
    Read(EntryId, Range<u64>, oneshot::Sender<Option<Bytes>>),
    /// A new entry for the key, its head (its body to come), and how long
    /// its body is, if that is known: a row not yet kept.
    Begin(EntryId, String, Box<StoredResponse>, Option<u64>),
    /// A piece of the entry's body, where it starts in it, and the size the
    /// entry has with it.
    Write(EntryId, u64, Bytes, u64),
    /// The pieces that start there go, and the size without them.
    Trim(EntryId, Vec<u64>, u64),
    /// The entry is its key's, its body that long, last used then, and what
    /// it replaces goes.
    Keep(EntryId, u64, Time, Gone),
    /// The entry has a new head (a `304`'s), the size it makes, and was
    /// used then.
    UpdateHead(EntryId, Box<StoredResponse>, u64, Time),
    Remove(Gone, Option<Box<dyn FnOnce() + Send>>),
    Touch(EntryId, Time),
    /// Every entry goes but the rows of these, which are doomed.
    Clear(Vec<EntryId>, Box<dyn FnOnce() + Send>),
    Close,
}

/// The cache's way to the database thread.
#[derive(Clone)]
pub(crate) struct SqlStore {
    ops: Sender<Op>,
}

/// The database thread, which ends (what it was told written) once this is
/// dropped, or closed: the network context's handles keep it, so the last
/// of them to go waits for the writes, and a context opened on the folder
/// after finds it unlocked.
pub(crate) struct SqlStoreThread {
    ops: Sender<Op>,
    thread: DatabaseThread,
}

impl SqlStoreThread {
    /// Tells the thread to end as machopo ends, what it was told written:
    /// what the cache tells the store after is not.
    pub(crate) fn close(&self) {
        self.thread.closing();
        let _ = self.ops.send(Op::Close);
    }

    /// Whether the thread has ended by `deadline`.
    pub(crate) fn ended_by(&self, deadline: std::time::Instant) -> bool {
        self.thread.ended_by(deadline)
    }
}

impl Drop for SqlStoreThread {
    fn drop(&mut self) {
        let _ = self.ops.send(Op::Close);
        self.thread.join();
    }
}

/// The entries read from the database, once they are.
pub(crate) type Loaded = oneshot::Receiver<Vec<IndexEntry>>;

impl SqlStore {
    /// Opens the `Cache` database of the cache folder `dir` on a thread of
    /// its own, which deletes what wasn't kept and reads in the entries that
    /// were; the store, the thread's handle, and those entries once they are
    /// (none if the database can't be opened: then nothing is kept). `on_razed` is called on the thread each time the
    /// database, found damaged, is razed: what the cache knew of it is
    /// gone.
    pub(crate) fn open(
        dir: &Path,
        on_razed: impl Fn() + Send + 'static,
    ) -> std::io::Result<(Self, SqlStoreThread, Loaded)> {
        let (ops, received) = mpsc::channel();
        let (loaded, loaded_rx) = oneshot::channel();
        let dir = dir.to_owned();
        let thread = DatabaseThread::spawn("HttpCacheStore", move || {
            let _part = memory::part(Part::HttpCache);
            run(&dir, &received, loaded, &on_razed);
        })?;
        Ok((
            Self { ops: ops.clone() },
            SqlStoreThread { ops, thread },
            loaded_rx,
        ))
    }

    /// Entry `id`, its body from where `range` asks for it, once read; none
    /// if there is none, or it can't be read.
    pub(crate) fn open_entry(
        &self,
        id: EntryId,
        range: Option<ByteRange>,
    ) -> oneshot::Receiver<Option<Opened>> {
        let (opened, answer) = oneshot::channel();
        self.send(Op::Open(id, range, opened));
        answer
    }

    /// The first piece, never an empty one, of the bytes `wanted` of entry
    /// `id`'s body, once read; none if they aren't there.
    pub(crate) fn read(&self, id: EntryId, wanted: Range<u64>) -> oneshot::Receiver<Option<Bytes>> {
        let (read, answer) = oneshot::channel();
        self.send(Op::Read(id, wanted, read));
        answer
    }

    /// Starts a new entry for `key`, `id`: `head` with the body, `length`
    /// bytes if that is known, [`Self::write`] gives; its key's from
    /// [`Self::keep`] on.
    pub(crate) fn begin(&self, id: EntryId, key: &str, head: StoredResponse, length: Option<u64>) {
        self.send(Op::Begin(id, key.to_owned(), Box::new(head), length));
    }

    /// `piece` is the entry's body from `start` on, where it had none: it
    /// takes `size` now.
    pub(crate) fn write(&self, id: EntryId, start: u64, piece: Bytes, size: u64) {
        self.send(Op::Write(id, start, piece, size));
    }

    /// The pieces that start at `starts` go: the entry takes `size` now.
    pub(crate) fn trim(&self, id: EntryId, starts: Vec<u64>, size: u64) {
        self.send(Op::Trim(id, starts, size));
    }

    /// The entry, its body `length` bytes in all, last used at `now`, is its
    /// key's, in place of `gone` (at once: never both, or neither).
    pub(crate) fn keep(&self, id: EntryId, length: u64, now: Time, gone: Gone) {
        self.send(Op::Keep(id, length, now, gone));
    }

    /// The entry has `head`, which makes it `size`, and was used at `at`.
    pub(crate) fn update_head(&self, id: EntryId, head: StoredResponse, size: u64, at: Time) {
        self.send(Op::UpdateHead(id, Box::new(head), size, at));
    }

    /// `gone` is no key's any more.
    pub(crate) fn remove(&self, gone: Gone) {
        if !gone.is_empty() {
            self.send(Op::Remove(gone, None));
        }
    }

    /// `gone` is no key's any more, in one transaction, then calls `done`
    /// (including immediately if the store thread has gone).
    pub(crate) fn remove_then(&self, gone: Gone, done: impl FnOnce() + Send + 'static) {
        if let Err(mpsc::SendError(Op::Remove(_, Some(done)))) =
            self.ops.send(Op::Remove(gone, Some(Box::new(done))))
        {
            done();
        }
    }

    /// The entry was used at `at`.
    pub(crate) fn touch(&self, id: EntryId, at: Time) {
        self.send(Op::Touch(id, at));
    }

    /// Every entry goes, those being written too, but the rows of `doomed`,
    /// still being read; then `done`.
    pub(crate) fn clear(&self, doomed: Vec<EntryId>, done: impl FnOnce() + Send + 'static) {
        self.send(Op::Clear(doomed, Box::new(done)));
    }

    fn send(&self, op: Op) {
        // Gone only once the thread has closed.
        let _ = self.ops.send(op);
    }
}

/// The thread's: its database, none if it couldn't be opened.
struct Store<'a> {
    database: Option<Database>,
    on_razed: &'a dyn Fn(),
}

fn run(
    dir: &Path,
    ops: &Receiver<Op>,
    loaded: oneshot::Sender<Vec<IndexEntry>>,
    on_razed: &dyn Fn(),
) {
    // The folder made if it isn't there (`CreateProfileDirectory`).
    let opened = std::fs::create_dir_all(dir)
        .map_err(|error| sql::Error::Io {
            path: dir.to_owned(),
            error,
        })
        .and_then(|()| Database::open_with(Some(dir), DATABASE, Synchronous::Off))
        .and_then(|mut db| {
            db.start_at(VERSION, SCHEMA)?;
            Ok(db)
        });
    let database = opened
        .inspect_err(|error| {
            tracing::warn!(%error, "couldn't open the HTTP cache's database: nothing is kept");
        })
        .ok();
    let mut store = Store { database, on_razed };
    let entries = store.load().unwrap_or_default();
    // The cache may have gone already.
    let _ = loaded.send(entries);
    loop {
        match ops.recv() {
            Ok(Op::Close) | Err(_) => break,
            Ok(op) => store.handle(op),
        }
    }
}

impl Store<'_> {
    fn handle(&mut self, op: Op) {
        match op {
            // Not for one given up on meanwhile.
            Op::Open(_, _, opened) if opened.is_closed() => {}
            Op::Read(_, _, read) if read.is_closed() => {}
            Op::Open(id, range, opened) => {
                let entry = self.with(|db| open_entry(db, id, range)).flatten();
                let _ = opened.send(entry);
            }
            Op::Read(id, wanted, read) => {
                let piece = self.with(|db| read_piece(db, id, &wanted)).flatten();
                let _ = read.send(piece);
            }
            Op::Begin(id, key, head, length) => self.begin(id, &key, &head, length),
            Op::Write(id, start, piece, size) => self.write(id, start, &piece, size),
            Op::Trim(id, starts, size) => {
                self.with(|db| {
                    let transaction = db.transaction()?;
                    set_size(&transaction, id, size)?;
                    for start in starts {
                        transaction.execute(
                            "DELETE FROM blobs WHERE res_id = ? AND start = ?",
                            params![id, column(start)],
                        )?;
                    }
                    transaction.commit()
                });
            }
            Op::Keep(id, length, now, gone) => self.keep(id, length, now, &gone),
            Op::UpdateHead(id, head, size, at) => self.update_head(id, &head, size, at),
            Op::Remove(gone, done) => {
                self.with(|db| {
                    let transaction = db.transaction()?;
                    remove(&transaction, &gone)?;
                    transaction.commit()
                });
                if let Some(done) = done {
                    done();
                }
            }
            Op::Touch(id, at) => {
                self.with(|db| {
                    db.execute(
                        "UPDATE resources SET last_used = ? WHERE res_id = ?",
                        params![at.unix_micros(), id],
                    )
                });
            }
            Op::Clear(doomed, done) => {
                self.with(|db| clear(db, doomed));
                done();
            }
            Op::Close => {}
        }
    }

    /// Deletes what wasn't kept (the browser gone before its load, or what
    /// read a doomed one, ended), and reads the rest: the keys' entries.
    fn load(&mut self) -> Option<Vec<IndexEntry>> {
        let entries = self.with(|db| {
            db.execute_batch(
                "DELETE FROM blobs WHERE res_id IN (SELECT res_id FROM resources WHERE kept = 0);
                 DELETE FROM resources WHERE kept = 0;",
            )?;
            let mut statement =
                db.prepare("SELECT res_id, cache_key, size, last_used FROM resources")?;
            let rows = statement.query_map([], |row| {
                Ok(IndexEntry {
                    id: row.get(0)?,
                    key: row.get(1)?,
                    size: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                    last_used: Time::from_unix_micros(row.get(3)?),
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        if entries.iter().any(|entry| entry.id > MAX_ENTRY_ID) {
            tracing::warn!("the HTTP cache's entries have no numbers left: started over");
            self.raze();
            return None;
        }
        Some(entries)
    }

    fn begin(&mut self, id: EntryId, key: &str, head: &StoredResponse, length: Option<u64>) {
        let Some(headers) = encode_headers(&head.headers) else {
            return;
        };
        let vary = vary_column(head.vary.as_ref());
        self.with(|db| {
            db.execute(
                "INSERT INTO resources (res_id, cache_key, kept, last_used, size, length, status,
                     status_text, protocol, headers, request_time, response_time, vary)
                 VALUES (?, ?, 0, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    key,
                    column(head.size()),
                    length.map(column),
                    head.status,
                    head.status_text,
                    head.protocol,
                    headers,
                    head.request_time.unix_micros(),
                    head.response_time.unix_micros(),
                    vary,
                ],
            )
        });
    }

    fn update_head(&mut self, id: EntryId, head: &StoredResponse, size: u64, at: Time) {
        let Some(headers) = encode_headers(&head.headers) else {
            return;
        };
        let vary = vary_column(head.vary.as_ref());
        self.with(|db| {
            db.execute(
                "UPDATE resources SET last_used = ?, size = ?, status = ?, status_text = ?,
                     protocol = ?, headers = ?, request_time = ?, response_time = ?, vary = ?
                 WHERE res_id = ?",
                params![
                    at.unix_micros(),
                    column(size),
                    head.status,
                    head.status_text,
                    head.protocol,
                    headers,
                    head.request_time.unix_micros(),
                    head.response_time.unix_micros(),
                    vary,
                    id,
                ],
            )
        });
    }

    /// Writes a piece of entry `id`'s body. One whose piece can't be written
    /// goes: what is known of it says it is there.
    fn write(&mut self, id: EntryId, start: u64, piece: &[u8], size: u64) {
        let written = self.with(|db| {
            let transaction = db.transaction()?;
            // An entry that went meanwhile gets none, which nothing would
            // ever delete.
            if set_size(&transaction, id, size)? {
                transaction.execute(
                    "INSERT INTO blobs (res_id, start, blob) VALUES (?, ?, ?)",
                    params![id, column(start), piece],
                )?;
            }
            transaction.commit()
        });
        if written.is_none() {
            self.with(|db| delete_rows(db, id));
        }
    }

    fn keep(&mut self, id: EntryId, length: u64, now: Time, gone: &Gone) {
        let kept = self.with(|db| {
            let transaction = db.transaction()?;
            // Even if the entry went meanwhile, what it was to replace does
            // too, as the cache no longer knows it.
            remove(&transaction, gone)?;
            transaction.execute(
                "UPDATE resources SET kept = 1, length = ?, last_used = ? WHERE res_id = ?",
                params![column(length), now.unix_micros(), id],
            )?;
            transaction.commit()
        });
        if kept.is_none() {
            self.with(|db| delete_rows(db, id));
        }
    }

    /// `f` on the connection; none if there is no database, or it failed:
    /// one found damaged is razed (the cache starts over), another error
    /// is logged.
    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Option<T> {
        let database = self.database.as_mut()?;
        match f(database.connection()) {
            Ok(value) => Some(value),
            Err(error) if sql::is_corrupt(&error) => {
                tracing::warn!(%error, "the HTTP cache's database is damaged: started over");
                self.raze();
                None
            }
            Err(error) => {
                tracing::warn!(%error, "the HTTP cache's database failed");
                None
            }
        }
    }

    fn raze(&mut self) {
        let razed = self.database.as_mut().map(|database| {
            database.raze()?;
            database.start_at(VERSION, SCHEMA)
        });
        if let Some(Err(error)) = razed {
            tracing::warn!(%error, "couldn't start the HTTP cache's database over: nothing is kept");
            self.database = None;
        }
        (self.on_razed)();
    }
}

/// The `vary` column of a `Vary`: never its values, their digest.
fn vary_column(vary: Option<&VaryData>) -> Option<Vec<u8>> {
    vary.map(|vary| {
        vary.digest()
            .map_or_else(Vec::new, |digest| digest.to_vec())
    })
}

/// A size or an offset as a column has it. None is past what one holds: they
/// are of bytes that came, or checked as a response said them.
fn column(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// Entry `id` takes `size`; whether there is one.
fn set_size(db: &rusqlite::Connection, id: EntryId, size: u64) -> rusqlite::Result<bool> {
    let set = db.execute(
        "UPDATE resources SET size = ? WHERE res_id = ?",
        params![column(size), id],
    )?;
    Ok(set > 0)
}

fn delete_rows(db: &rusqlite::Connection, id: EntryId) -> rusqlite::Result<usize> {
    db.execute("DELETE FROM blobs WHERE res_id = ?", [id])?;
    db.execute("DELETE FROM resources WHERE res_id = ?", [id])
}

/// The rows of `gone.deleted` go; those of `gone.doomed` are no key's entry's
/// any more, so go at the next start if not before.
fn remove(db: &rusqlite::Connection, gone: &Gone) -> rusqlite::Result<()> {
    for id in &gone.doomed {
        db.execute("UPDATE resources SET kept = 0 WHERE res_id = ?", [id])?;
    }
    for id in &gone.deleted {
        delete_rows(db, *id)?;
    }
    Ok(())
}

/// Every row goes but those of `doomed`.
fn clear(db: &mut rusqlite::Connection, doomed: Vec<EntryId>) -> rusqlite::Result<()> {
    if doomed.is_empty() {
        return db.execute_batch("DELETE FROM blobs; DELETE FROM resources;");
    }
    let transaction = db.transaction()?;
    let deleted = transaction
        .prepare("SELECT res_id FROM resources")?
        .query_map([], |row| row.get(0))?
        .filter(|id| !id.as_ref().is_ok_and(|id| doomed.contains(id)))
        .collect::<rusqlite::Result<Vec<EntryId>>>()?;
    remove(&transaction, &Gone { deleted, doomed })?;
    transaction.commit()
}

/// The first piece there is of the bytes `wanted` of entry `id`'s body;
/// none if they aren't there.
fn read_piece(
    db: &rusqlite::Connection,
    id: EntryId,
    wanted: &Range<u64>,
) -> rusqlite::Result<Option<Bytes>> {
    let Ok(from) = i64::try_from(wanted.start) else {
        return Ok(None);
    };
    let row = db
        .prepare_cached(
            "SELECT start, blob FROM blobs WHERE res_id = ? AND start <= ?
             ORDER BY start DESC LIMIT 1",
        )?
        .query_row(params![id, from], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .optional()?;
    Ok(row.and_then(|(start, blob)| {
        let within = |at: u64| usize::try_from(at.checked_sub(u64::try_from(start).ok()?)?).ok();
        let blob = Bytes::from(blob);
        let (from, to) = (within(wanted.start)?, within(wanted.end)?.min(blob.len()));
        (from < to).then(|| blob.slice(from..to))
    }))
}

/// Where each piece of entry `id`'s body starts, and how long it is, in
/// order. SQLite has a blob's length without reading it.
fn rows_of(db: &rusqlite::Connection, id: EntryId) -> rusqlite::Result<Vec<(i64, i64)>> {
    db.prepare_cached("SELECT start, length(blob) FROM blobs WHERE res_id = ? ORDER BY start")?
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Entry `id`, the first piece of what `range` asks of its body with it, if
/// it is there; none if there is no such entry, or its rows aren't ones this
/// machopo could have written, or some that ought to be there aren't.
fn open_entry(
    db: &rusqlite::Connection,
    id: EntryId,
    range: Option<ByteRange>,
) -> rusqlite::Result<Option<Opened>> {
    let row = db
        .query_row(
            "SELECT status, status_text, protocol, headers, request_time, response_time, vary,
                 length
             FROM resources WHERE res_id = ?",
            [id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, Option<Vec<u8>>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((status, status_text, protocol, headers, request, response, vary, length)) = row
    else {
        return Ok(None);
    };
    let vary = match vary {
        None => Some(None),
        Some(bytes) if bytes.is_empty() => Some(Some(VaryData::Star)),
        Some(bytes) => <[u8; 32]>::try_from(bytes)
            .ok()
            .map(|digest| Some(VaryData::Digest(digest))),
    };
    let response = (|| -> Option<StoredResponse> {
        Some(StoredResponse {
            status: u16::try_from(status).ok()?,
            status_text,
            protocol: known_protocol(&protocol)?,
            headers: decode_headers(&headers)?,
            request_time: Time::from_unix_micros(request),
            response_time: Time::from_unix_micros(response),
            vary: vary?,
        })
    })();
    let length = length.and_then(|length| u64::try_from(length).ok());
    let (Some(response), Some(length)) = (response, length) else {
        return Ok(None);
    };
    let pieces = Pieces::from_rows(rows_of(db, id)?, length)
        .filter(|pieces| pieces.has_all(&(0..length)) || response.is_resumable());
    let Some(pieces) = pieces else {
        return Ok(None);
    };
    let part = response.part(range, length);
    let wanted = part.clone().unwrap_or(0..length);
    let first = read_piece(db, id, &wanted)?.unwrap_or_default();
    Ok(Some(Opened {
        response,
        length,
        pieces,
        part,
        first,
    }))
}

/// The protocol's name as the transport gives it (`protocol_name`).
fn known_protocol(name: &str) -> Option<&'static str> {
    ["http/0.9", "http/1.0", "http/1.1", "h2", "h3"]
        .into_iter()
        .find(|known| *known == name)
}

/// Each header's name and value, each its length (4 bytes, little endian)
/// and its bytes; none for a header too long for its length.
fn encode_headers(headers: &[(String, String)]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for text in headers.iter().flat_map(|(name, value)| [name, value]) {
        bytes.extend_from_slice(&u32::try_from(text.len()).ok()?.to_le_bytes());
        bytes.extend_from_slice(text.as_bytes());
    }
    Some(bytes)
}

fn decode_headers(mut bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let mut text = || -> Option<Option<String>> {
        if bytes.is_empty() {
            return Some(None);
        }
        let (len, rest) = bytes.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
        let (text, rest) = rest.split_at_checked(len)?;
        bytes = rest;
        Some(Some(String::from_utf8(text.to_vec()).ok()?))
    };
    let mut headers = Vec::new();
    while let Some(name) = text()? {
        headers.push((name, text()??));
    }
    Some(headers)
}

/// How many rows `table` of the database in `dir` has, read once the
/// store has closed.
#[cfg(test)]
pub(crate) fn rows(dir: &Path, table: &str) -> i64 {
    let mut db = Database::open(Some(dir), DATABASE).unwrap();
    db.connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::length_of;
    use super::*;

    fn scratch(name: &str) -> base::ScopedTempDir {
        base::ScopedTempDir::new(&format!("http-cache-store-{name}")).unwrap()
    }

    fn open(dir: &Path) -> (SqlStore, SqlStoreThread, Vec<IndexEntry>) {
        let (store, thread, loaded) = SqlStore::open(dir, || {}).unwrap();
        (store, thread, loaded.blocking_recv().unwrap())
    }

    fn head() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "h2",
            headers: vec![
                ("content-type".to_owned(), "text/css".to_owned()),
                ("etag".to_owned(), "\"v1\"".to_owned()),
                ("x-empty".to_owned(), String::new()),
            ],
            request_time: Time::from_unix_micros(1_000),
            response_time: Time::from_unix_micros(2_000),
            vary: None,
        }
    }

    fn opened(store: &SqlStore, id: EntryId, range: Option<ByteRange>) -> Option<Opened> {
        store.open_entry(id, range).blocking_recv().unwrap()
    }

    fn piece(store: &SqlStore, id: EntryId, wanted: Range<u64>) -> Option<Bytes> {
        store.read(id, wanted).blocking_recv().unwrap()
    }

    /// Entry `id`'s body, read to its end; none if there is no such entry.
    fn body(store: &SqlStore, id: EntryId) -> Option<Vec<u8>> {
        let opened = opened(store, id, None)?;
        let mut body = opened.first.to_vec();
        while length_of(&body.clone().into()) < opened.length {
            let from = length_of(&body.clone().into());
            body.extend_from_slice(&piece(store, id, from..opened.length).unwrap());
        }
        Some(body)
    }

    /// A row of entry `id`'s body, from `start` on.
    fn write_row(store: &SqlStore, id: EntryId, start: u64, row: impl Into<Bytes>) {
        let row = row.into();
        let size = head().size() + start + length_of(&row);
        store.write(id, start, row, size);
    }

    /// An entry of `key`, `id`, whose body is `text`, all of it.
    fn write(store: &SqlStore, id: EntryId, key: &str, text: &'static [u8]) {
        store.begin(id, key, head(), None);
        if !text.is_empty() {
            write_row(store, id, 0, text);
        }
        let length = text.len() as u64;
        store.keep(id, length, Time::UNIX_EPOCH, Gone::default());
    }

    /// Those of `rows` that are where and as long as said, of `length`
    /// bytes.
    fn pieces(rows: &[(i64, i64)], length: u64) -> Pieces<u64> {
        Pieces::from_rows(rows.iter().copied(), length).unwrap()
    }

    #[test]
    fn an_entry_written_is_read_again_after_a_restart() {
        let temp = scratch("restart");
        let dir = temp.path();
        let (store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        store.begin(1, "k", head(), None);
        write_row(&store, 1, 0, &b"p {}"[..]);
        store.keep(1, 4, Time::from_unix_micros(5_000), Gone::default());
        let read_now = opened(&store, 1, None).unwrap();
        drop(thread);
        let (store, _thread, entries) = open(dir);
        assert_eq!(opened(&store, 1, None).unwrap(), read_now);
        // Its head as it was, and all of its body with it: one trip.
        assert_eq!(
            read_now,
            Opened {
                response: head(),
                length: 4,
                pieces: pieces(&[(0, 4)], 4),
                part: None,
                first: Bytes::from_static(b"p {}"),
            }
        );
        // Its size counts its head and body, as the memory backend's.
        assert_eq!(
            entries,
            [IndexEntry {
                id: 1,
                key: "k".to_owned(),
                size: head().size() + 4,
                last_used: Time::from_unix_micros(5_000),
            }]
        );
        assert_eq!(opened(&store, 2, None), None);
    }

    #[test]
    fn any_bytes_of_a_body_are_read_a_row_at_a_time() {
        let temp = scratch("rows");
        let (store, _thread, _) = open(temp.path());
        store.begin(1, "k", head(), None);
        // Two rows of a byte more than what is held at most, and one of 10.
        let row = 512 * 1024 + 1;
        let whole: Vec<u8> = (0..2 * row + 10).map(|n| (n % 251) as u8).collect();
        let at = |n: usize| u64::try_from(n).unwrap();
        for (n, part) in whole.chunks(row).enumerate() {
            write_row(&store, 1, at(n * row), Bytes::copy_from_slice(part));
        }
        let end = whole.len();
        store.keep(1, at(end), Time::UNIX_EPOCH, Gone::default());
        for (from, to, read) in [
            (0, end, row),
            (row - 1, end, 1),
            (row, end, row),
            (row + 3, end, row - 3),
            (row + 3, row + 5, 2),
            (2 * row, end, 10),
            (end - 1, end, 1),
        ] {
            let piece = piece(&store, 1, at(from)..at(to)).unwrap();
            assert!(piece == whole[from..from + read], "{from}..{to}");
        }
        // Past its end, and of none.
        assert_eq!(piece(&store, 1, at(end)..at(end + 1)), None);
        assert_eq!(piece(&store, 2, 0..1), None);
        assert_eq!(piece(&store, 1, u64::MAX - 1..u64::MAX), None);
        // Opened for a part, it comes with the first of that.
        let part = opened(&store, 1, Some(ByteRange::Last(12))).unwrap();
        assert_eq!(part.length, at(end));
        assert_eq!(part.part, Some(at(end - 12)..at(end)));
        assert!(part.first == whole[end - 12..end - 10]);
        let whole_of_it = opened(&store, 1, Some(ByteRange::From(at(end), None))).unwrap();
        assert_eq!(whole_of_it.part, None);
        assert!(whole_of_it.first == whole[..row]);
    }

    #[test]
    fn an_empty_body_is_opened() {
        let temp = scratch("empty");
        let (store, _thread, _) = open(temp.path());
        write(&store, 1, "k", b"");
        let opened = opened(&store, 1, None).unwrap();
        assert_eq!((opened.length, opened.first), (0, Bytes::new()));
    }

    #[test]
    fn what_isnt_kept_goes_at_the_next_start() {
        let temp = scratch("not-kept");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head(), Some(9));
        write_row(&store, 1, 0, &b"begun"[..]);
        // The browser goes before the load ends.
        drop(thread);
        assert_eq!(rows(dir, "resources"), 1);
        assert_eq!(rows(dir, "blobs"), 1);
        let (_store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 0);
        assert_eq!(rows(dir, "blobs"), 0);
    }

    #[test]
    fn an_entry_that_went_is_written_no_more() {
        let temp = scratch("went");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head(), None);
        store.begin(2, "k", head(), None);
        write_row(&store, 1, 0, &b"one"[..]);
        write_row(&store, 2, 0, &b"two"[..]);
        store.remove(Gone::deleted(1));
        // What still comes of it is written nowhere, and takes nothing of
        // the other's.
        write_row(&store, 1, 3, &b"more"[..]);
        store.trim(1, vec![0], 0);
        store.keep(1, 7, Time::UNIX_EPOCH, Gone::default());
        store.keep(2, 3, Time::UNIX_EPOCH, Gone::default());
        assert_eq!(body(&store, 1), None);
        assert_eq!(body(&store, 2).unwrap(), b"two");
        drop(thread);
        assert_eq!(rows(dir, "resources"), 1);
        assert_eq!(rows(dir, "blobs"), 1);
    }

    #[test]
    fn parts_of_a_body_are_kept_and_told() {
        let temp = scratch("parts");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head(), Some(100));
        store.keep(1, 100, Time::UNIX_EPOCH, Gone::default());
        write_row(&store, 1, 40, &b"forty"[..]);
        write_row(&store, 1, 10, &b"ten"[..]);
        write_row(&store, 1, 13, &b"thirteen"[..]);
        let at = |range| opened(&store, 1, range).unwrap();
        let all = at(None);
        assert_eq!(all.length, 100);
        assert_eq!(all.pieces, pieces(&[(10, 3), (13, 8), (40, 5)], 100));
        // Its first byte isn't there; another part's is.
        assert_eq!(all.first, Bytes::new());
        let part = at(Some(ByteRange::From(12, Some(50))));
        assert_eq!(part.part, Some(12..51));
        assert_eq!(part.first, Bytes::from_static(b"n"));
        assert_eq!(at(Some(ByteRange::From(30, None))).first, Bytes::new());
        // Those that go are there no more, and the size is what it is said
        // to be.
        store.trim(1, vec![40, 10], 77);
        assert_eq!(at(None).pieces, pieces(&[(13, 8)], 100));
        drop(thread);
        let (store, _thread, entries) = open(dir);
        assert_eq!(entries[0].size, 77);
        let kept = opened(&store, 1, None).unwrap();
        assert_eq!(kept.pieces, pieces(&[(13, 8)], 100));
        assert_eq!(kept.length, 100);
    }

    #[test]
    fn one_that_lacks_what_it_ought_to_have_isnt_opened() {
        let temp = scratch("lacks");
        let (store, _thread, _) = open(temp.path());
        // The rest of the first can't be had, so it is to be whole.
        let weak = StoredResponse {
            headers: Vec::new(),
            ..head()
        };
        for (id, response, length) in [
            (1, weak.clone(), 5),
            (2, weak, 3),
            (3, head(), 5),
            // Past its end.
            (4, head(), 2),
        ] {
            store.begin(id, "k", response, None);
            write_row(&store, id, 0, &b"abc"[..]);
            // How long it is isn't known until it is kept.
            assert_eq!(opened(&store, id, None), None);
            store.keep(id, length, Time::UNIX_EPOCH, Gone::default());
        }
        assert_eq!(opened(&store, 1, None), None);
        assert_eq!(opened(&store, 2, None).unwrap().length, 3);
        assert_eq!(opened(&store, 3, None).unwrap().length, 5);
        assert_eq!(opened(&store, 4, None), None);
    }

    #[test]
    fn a_new_entry_replaces_the_last_as_it_is_kept() {
        let temp = scratch("replace");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        write(&store, 1, "k", b"old");
        store.begin(2, "k", head(), None);
        write_row(&store, 2, 0, &b"new"[..]);
        // The last one is read until this one is kept.
        assert_eq!(body(&store, 1).unwrap(), b"old");
        store.keep(2, 3, Time::UNIX_EPOCH, Gone::deleted(1));
        assert_eq!(body(&store, 1), None);
        assert_eq!(body(&store, 2).unwrap(), b"new");
        // One abandoned meanwhile makes none, and what it was to replace
        // goes: the cache knows it no longer.
        store.keep(3, 3, Time::UNIX_EPOCH, Gone::deleted(2));
        assert_eq!(body(&store, 2), None);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 0);
        assert_eq!(rows(dir, "blobs"), 0);
    }

    #[test]
    fn a_doomed_entry_is_read_and_goes_when_told_or_at_the_next_start() {
        let temp = scratch("doomed");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        write(&store, 1, "k", b"one");
        write(&store, 2, "k", b"two");
        store.remove(Gone {
            deleted: Vec::new(),
            doomed: vec![1, 2],
        });
        assert_eq!(body(&store, 1).unwrap(), b"one");
        assert_eq!(body(&store, 2).unwrap(), b"two");
        store.remove(Gone::deleted(1));
        assert_eq!(body(&store, 1), None);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 1);
        let (_store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 0);
        assert_eq!(rows(dir, "blobs"), 0);
    }

    #[test]
    fn touch_and_clear() {
        let temp = scratch("clear");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        for (id, key) in [(1, "a"), (2, "b"), (3, "c")] {
            write(&store, id, key, b"x");
        }
        store.touch(2, Time::from_unix_micros(9));
        store.remove(Gone::deleted(1));
        drop(thread);
        let (store, thread, entries) = open(dir);
        let entries: Vec<_> = entries
            .into_iter()
            .map(|entry| (entry.id, entry.key, entry.last_used))
            .collect();
        assert_eq!(
            entries,
            [
                (2, "b".to_owned(), Time::from_unix_micros(9)),
                (3, "c".to_owned(), Time::UNIX_EPOCH)
            ]
        );
        let clear = |doomed| {
            let (cleared, done) = oneshot::channel();
            store.clear(doomed, move || {
                let _ = cleared.send(());
            });
            done.blocking_recv().unwrap();
        };
        // Those being written too, but not what is still read.
        store.begin(4, "d", head(), None);
        clear(vec![3]);
        write_row(&store, 4, 0, &b"x"[..]);
        store.keep(4, 1, Time::UNIX_EPOCH, Gone::default());
        assert_eq!(body(&store, 2), None);
        assert_eq!(body(&store, 3).unwrap(), b"x");
        assert_eq!(body(&store, 4), None);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 1);
        assert_eq!(rows(dir, "blobs"), 1);
        // Which is no entry any more.
        let (store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        write(&store, 5, "e", b"x");
        let (cleared, done) = oneshot::channel();
        store.clear(Vec::new(), move || {
            let _ = cleared.send(());
        });
        done.blocking_recv().unwrap();
        assert_eq!(body(&store, 5), None);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 0);
        assert_eq!(rows(dir, "blobs"), 0);
    }

    #[test]
    fn a_database_with_no_numbers_left_starts_over() {
        let temp = scratch("numbers");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        write(&store, MAX_ENTRY_ID, "k", b"x");
        drop(thread);
        let (store, thread, entries) = open(dir);
        assert_eq!(entries.len(), 1);
        write(&store, MAX_ENTRY_ID + 1, "l", b"x");
        drop(thread);
        let (_store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        drop(thread);
        assert_eq!(rows(dir, "resources"), 0);
    }

    #[test]
    fn vary_is_kept_as_its_digest() {
        let temp = scratch("vary");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        let request = [("cookie".to_owned(), "id=a-secret".to_owned())];
        let response = [("vary".to_owned(), "Cookie".to_owned())];
        for (id, vary) in [
            (1, VaryData::new(&request, &response)),
            (2, Some(VaryData::Star)),
        ] {
            store.begin(id, "k", StoredResponse { vary, ..head() }, None);
            store.keep(id, 0, Time::UNIX_EPOCH, Gone::default());
        }
        let kept = |id| opened(&store, id, None).unwrap().response.vary;
        let values = kept(1).unwrap();
        assert!(matches!(values, VaryData::Digest(_)));
        assert!(values.matches(&request, &response));
        assert!(!values.matches(&[], &response));
        assert_eq!(kept(2), Some(VaryData::Star));
        drop(thread);
        let file = std::fs::read(dir.join(DATABASE)).unwrap();
        assert!(!file.windows(11).any(|bytes| bytes == b"id=a-secret"));
    }

    #[test]
    fn a_damaged_database_is_razed_and_the_cache_starts_over() {
        let temp = scratch("razed");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        for (id, key) in [(1, "a"), (2, "b")] {
            store.begin(id, key, head(), None);
            write_row(&store, id, 0, vec![1u8; 64 * 1024]);
            store.keep(id, 64 * 1024, Time::UNIX_EPOCH, Gone::default());
        }
        drop(thread);
        // Its schema readable, its tables' pages not.
        let path = dir.join(DATABASE);
        let mut file = std::fs::read(&path).unwrap();
        for byte in &mut file[4096..] {
            *byte = 0xa5;
        }
        std::fs::write(&path, file).unwrap();
        let razed = Arc::new(Mutex::new(0u32));
        let counted = Arc::clone(&razed);
        let (store, thread, loaded) = SqlStore::open(dir, move || {
            let mut count = counted.lock().unwrap();
            *count = count.saturating_add(1);
        })
        .unwrap();
        assert_eq!(loaded.blocking_recv().unwrap(), []);
        assert_eq!(*razed.lock().unwrap(), 1);
        // A new one, which works.
        write(&store, 3, "c", b"x");
        assert_eq!(body(&store, 3).unwrap(), b"x");
        drop(thread);
        assert_eq!(rows(dir, "resources"), 1);
    }

    #[test]
    fn one_of_another_version_starts_over() {
        // The one before, its columns not these; and one of a machopo to
        // come.
        for (name, version) in [("older", 1), ("newer", 99)] {
            let temp = scratch(name);
            let dir = temp.path();
            {
                let mut db = Database::open(Some(dir), DATABASE).unwrap();
                db.connection()
                    .execute_batch(
                        "CREATE TABLE resources (res_id INTEGER PRIMARY KEY, complete INTEGER);
                         INSERT INTO resources VALUES (1, 1);",
                    )
                    .unwrap();
                db.connection()
                    .pragma_update(None, "user_version", version)
                    .unwrap();
            }
            let (store, thread, entries) = open(dir);
            assert_eq!(entries, [], "{name}");
            write(&store, 2, "k", b"x");
            assert_eq!(body(&store, 2).unwrap(), b"x", "{name}");
            drop(thread);
            // The next start is of the same.
            let (_store, _thread, entries) = open(dir);
            assert_eq!(entries.len(), 1, "{name}");
        }
    }

    #[test]
    fn a_database_it_cant_open_keeps_nothing() {
        let temp = scratch("cant-open");
        let dir = temp.path();
        // A folder where the file would be.
        std::fs::create_dir_all(dir.join(DATABASE)).unwrap();
        let (store, _thread, entries) = open(dir);
        assert_eq!(entries, []);
        write(&store, 1, "k", b"x");
        assert_eq!(body(&store, 1), None);
    }

    #[test]
    fn a_head_is_replaced_and_the_body_kept() {
        let temp = scratch("head");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        write(&store, 1, "k", b"body");
        let request = [("accept".to_owned(), "text/css".to_owned())];
        let new = StoredResponse {
            status_text: "Fine".to_owned(),
            headers: vec![("etag".to_owned(), "\"v2\"".to_owned())],
            request_time: Time::from_unix_micros(7),
            response_time: Time::from_unix_micros(8),
            vary: VaryData::new(&request, &[("vary".to_owned(), "Accept".to_owned())]),
            ..head()
        };
        store.update_head(1, new.clone(), 99, Time::from_unix_micros(9));
        // One that went has none to update.
        store.update_head(2, new.clone(), 99, Time::from_unix_micros(9));
        drop(thread);
        let (store, _thread, entries) = open(dir);
        assert_eq!(
            opened(&store, 1, None).unwrap().response,
            StoredResponse {
                vary: new.vary.clone().map(VaryData::digested),
                ..new
            }
        );
        assert_eq!(body(&store, 1).unwrap(), b"body");
        assert_eq!(
            entries,
            [IndexEntry {
                id: 1,
                key: "k".to_owned(),
                size: 99,
                last_used: Time::from_unix_micros(9),
            }]
        );
    }

    #[test]
    fn headers_are_read_as_they_were_written() {
        let headers = head().headers;
        let bytes = encode_headers(&headers).unwrap();
        assert_eq!(decode_headers(&bytes).unwrap(), headers);
        assert_eq!(decode_headers(&[]).unwrap(), []);
        // A name without its value, a length past the end.
        assert_eq!(decode_headers(&bytes[..bytes.len() - 6]), None);
        assert_eq!(decode_headers(&[9, 0, 0, 0, b'a']), None);
        assert_eq!(known_protocol("h2"), Some("h2"));
        assert_eq!(known_protocol("spdy"), None);
    }
}
