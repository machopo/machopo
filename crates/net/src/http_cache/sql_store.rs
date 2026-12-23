//! The HTTP cache on disk (Chromium's SQL disk cache backend,
//! `net/disk_cache/sql/`'s `SqlPersistentStore`): one SQLite database, the
//! profile's cache folder's `Cache`, on a thread of its own so the network
//! service's never waits on the disk. A response is a row of `resources`,
//! its head; its body is rows of `blobs`, pieces of at most
//! [`WRITE_BUFFER`] written as they come. A row is complete once its body
//! is all there: one that isn't (its load still going, or the browser gone
//! before it ended) isn't read, and goes at the next start; so does one that
//! was complete and no key has any more, kept for the body still read from it.
//! A body is read a piece at a time, a `blobs` row or what is wanted of
//! it; its first comes with the head, so a small one takes one trip.
//!
//! Commits don't wait for the disk (`synchronous=OFF`): what was written
//! survives machopo crashing, not the system. A database found damaged in
//! use is razed, and the cache starts over empty (`RazeAndPoison`).

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

use bytes::Bytes;
use sql::rusqlite::{self, OptionalExtension, params};
use sql::{Database, Synchronous};
use tokio::sync::oneshot;

use super::entry::{EntryId, StoredResponse};
use super::length_of;
use super::range::ByteRange;
use super::vary::VaryData;
use crate::cookies::Time;
use crate::database_thread::DatabaseThread;

/// The database's file in the cache folder (Chromium's `Cache_Data` is a
/// folder of its backend's files).
const DATABASE: &str = "Cache";

/// The most of an entry's body held before it is written, a `blobs` row
/// each time (Chromium's `SqlDiskCacheMaxWriteBufferSizePerEntry`).
pub(crate) const WRITE_BUFFER: usize = 512 * 1024;

/// Each version of the schema, from the one before. A response's head is
/// in columns of its own; its `Vary` is `NULL` for none, empty for one no
/// request matches, else its values' SHA-256 (never the values: a
/// `Vary: Cookie` would put the cookie on disk). Times are microseconds
/// since the Unix epoch. A body's piece starts at `start`, its offset in
/// the body.
const MIGRATIONS: &[&str] = &["CREATE TABLE resources (
        res_id INTEGER PRIMARY KEY,
        cache_key TEXT NOT NULL,
        complete INTEGER NOT NULL,
        last_used INTEGER NOT NULL,
        size INTEGER NOT NULL,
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
    ) WITHOUT ROWID;"];

/// The highest number a database's entries may have as it is opened, which
/// leaves enough for those to come. This machopo gives none near it: one
/// that has it is damaged.
const MAX_ENTRY_ID: EntryId = i64::MAX / 2;

/// A complete entry as the database has it, for the cache's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexEntry {
    pub(crate) id: EntryId,
    pub(crate) key: String,
    pub(crate) size: u64,
    pub(crate) last_used: Time,
}

/// A complete entry as it is opened: its head, how long its body is, the
/// part of it that was asked for, if not all, and the first piece of that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opened {
    pub(crate) response: StoredResponse,
    pub(crate) length: u64,
    pub(crate) part: Option<Range<u64>>,
    pub(crate) first: Bytes,
}

/// Entries that are no longer a key's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Gone {
    /// Those whose rows go, also what was written of one not complete.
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
    /// A new entry for the key, its head (its body to come): a row not yet
    /// complete.
    Begin(EntryId, String, Box<StoredResponse>),
    Append(EntryId, Bytes),
    /// The body is all there, and what the entry replaces goes.
    Finish(EntryId, Time, Gone),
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

/// The complete entries read from the database, once they are.
pub(crate) type Loaded = oneshot::Receiver<Vec<IndexEntry>>;

impl SqlStore {
    /// Opens the `Cache` database of the cache folder `dir` on a thread of
    /// its own, which deletes what wasn't complete and reads in the
    /// complete entries; the store, the thread's handle, and those entries
    /// once they are (none if the database can't be opened: then nothing
    /// is kept). `on_razed` is called on the thread each time the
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

    /// Starts a new entry for `key`, `id`: `head` with the body
    /// [`Self::append`] gives, complete at [`Self::finish`].
    pub(crate) fn begin(&self, id: EntryId, key: &str, head: StoredResponse) {
        self.send(Op::Begin(id, key.to_owned(), Box::new(head)));
    }

    pub(crate) fn append(&self, id: EntryId, piece: Bytes) {
        self.send(Op::Append(id, piece));
    }

    /// The body is all there: the entry, last used at `now`, is complete,
    /// in place of `gone` (at once: never both, or neither).
    pub(crate) fn finish(&self, id: EntryId, now: Time, gone: Gone) {
        self.send(Op::Finish(id, now, gone));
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

/// An entry being written: its body's pieces not written yet.
struct Writing {
    buffer: Vec<Bytes>,
    buffered: usize,
    /// Where the next piece written starts in the body.
    written: u64,
    size: u64,
}

/// The thread's: its database (none if it couldn't be opened) and the
/// entries being written.
struct Store<'a> {
    database: Option<Database>,
    writing: HashMap<EntryId, Writing>,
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
            db.migrate(MIGRATIONS)?;
            Ok(db)
        });
    let database = opened
        .inspect_err(|error| {
            tracing::warn!(%error, "couldn't open the HTTP cache's database: nothing is kept");
        })
        .ok();
    let mut store = Store {
        database,
        writing: HashMap::new(),
        on_razed,
    };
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
            Op::Begin(id, key, head) => self.begin(id, key, &head),
            Op::Append(id, piece) => self.append(id, piece),
            Op::Finish(id, now, gone) => self.finish(id, now, &gone),
            Op::UpdateHead(id, head, size, at) => self.update_head(id, &head, size, at),
            Op::Remove(gone, done) => {
                for id in &gone.deleted {
                    self.writing.remove(id);
                }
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
                self.writing.clear();
                self.with(|db| clear(db, doomed));
                done();
            }
            Op::Close => {}
        }
    }

    /// Deletes what wasn't complete (the browser gone before its load, or
    /// what read a doomed one, ended), and reads the rest: the complete
    /// entries.
    fn load(&mut self) -> Option<Vec<IndexEntry>> {
        let entries = self.with(|db| {
            db.execute_batch(
                "DELETE FROM blobs WHERE res_id IN (SELECT res_id FROM resources WHERE complete = 0);
                 DELETE FROM resources WHERE complete = 0;",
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

    fn begin(&mut self, id: EntryId, key: String, head: &StoredResponse) {
        let Some(headers) = encode_headers(&head.headers) else {
            return;
        };
        let vary = vary_column(head.vary.as_ref());
        let begun = self.with(|db| {
            db.execute(
                "INSERT INTO resources (res_id, cache_key, complete, last_used, size, status,
                     status_text, protocol, headers, request_time, response_time, vary)
                 VALUES (?, ?, 0, 0, 0, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id,
                    key,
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
        if begun.is_some() {
            self.writing.insert(
                id,
                Writing {
                    buffer: Vec::new(),
                    buffered: 0,
                    written: 0,
                    size: head.size(),
                },
            );
        }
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
                    i64::try_from(size).unwrap_or(i64::MAX),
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

    fn append(&mut self, id: EntryId, piece: Bytes) {
        let Some(writing) = self.writing.get_mut(&id) else {
            // Cleared, or razed, since it began.
            return;
        };
        writing.size = writing.size.saturating_add(length_of(&piece));
        writing.buffered = writing.buffered.saturating_add(piece.len());
        writing.buffer.push(piece);
        if writing.buffered >= WRITE_BUFFER {
            self.flush(id);
        }
    }

    /// Writes what is held of entry `id`'s body as a piece; a write that
    /// fails is abandoned.
    fn flush(&mut self, id: EntryId) {
        let Some(writing) = self.writing.get_mut(&id) else {
            return;
        };
        if writing.buffer.is_empty() {
            return;
        }
        let piece = std::mem::take(&mut writing.buffer).concat();
        writing.buffered = 0;
        let start = writing.written;
        writing.written = start.saturating_add(u64::try_from(piece.len()).unwrap_or(u64::MAX));
        let written = self.with(|db| {
            db.execute(
                "INSERT INTO blobs (res_id, start, blob) VALUES (?, ?, ?)",
                params![id, i64::try_from(start).unwrap_or(i64::MAX), piece],
            )
        });
        if written.is_none() && self.writing.remove(&id).is_some() {
            self.with(|db| delete_rows(db, id));
        }
    }

    fn finish(&mut self, id: EntryId, now: Time, gone: &Gone) {
        self.flush(id);
        // None if it was abandoned: not complete, even if the rows that were
        // to go are still there. What it was to replace goes all the same,
        // as the cache no longer knows it.
        let size = self
            .writing
            .remove(&id)
            .map(|writing| i64::try_from(writing.size).unwrap_or(i64::MAX));
        let finished = self.with(|db| {
            let transaction = db.transaction()?;
            remove(&transaction, gone)?;
            if let Some(size) = size {
                transaction.execute(
                    "UPDATE resources SET complete = 1, size = ?, last_used = ? WHERE res_id = ?",
                    params![size, now.unix_micros(), id],
                )?;
            }
            transaction.commit()
        });
        if finished.is_none() {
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
        self.writing.clear();
        let razed = self.database.as_mut().map(|database| {
            database.raze()?;
            database.migrate(MIGRATIONS)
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

fn delete_rows(db: &rusqlite::Connection, id: EntryId) -> rusqlite::Result<usize> {
    db.execute("DELETE FROM blobs WHERE res_id = ?", [id])?;
    db.execute("DELETE FROM resources WHERE res_id = ?", [id])
}

/// The rows of `gone.deleted` go; those of `gone.doomed` are no complete
/// entry's any more, so go at the next start if not before.
fn remove(db: &rusqlite::Connection, gone: &Gone) -> rusqlite::Result<()> {
    for id in &gone.doomed {
        db.execute("UPDATE resources SET complete = 0 WHERE res_id = ?", [id])?;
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

/// How long entry `id`'s body is: where its last piece ends.
fn body_length(db: &rusqlite::Connection, id: EntryId) -> rusqlite::Result<Option<u64>> {
    let last = db
        .query_row(
            "SELECT start, length(blob) FROM blobs WHERE res_id = ? ORDER BY start DESC LIMIT 1",
            [id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    Ok(match last {
        None => Some(0),
        Some((start, length)) => start
            .checked_add(length)
            .and_then(|end| u64::try_from(end).ok()),
    })
}

/// Entry `id`, the first piece of what `range` asks of its body with it;
/// none if there is none, or its rows aren't ones this machopo could have
/// written.
fn open_entry(
    db: &rusqlite::Connection,
    id: EntryId,
    range: Option<ByteRange>,
) -> rusqlite::Result<Option<Opened>> {
    let row = db
        .query_row(
            "SELECT status, status_text, protocol, headers, request_time, response_time, vary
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
                ))
            },
        )
        .optional()?;
    let Some((status, status_text, protocol, headers, request, response, vary)) = row else {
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
    let (Some(response), Some(length)) = (response, body_length(db, id)?) else {
        return Ok(None);
    };
    let part = response.part(range, length);
    let wanted = part.clone().unwrap_or(0..length);
    let first = if wanted.is_empty() {
        Some(Bytes::new())
    } else {
        read_piece(db, id, &wanted)?
    };
    Ok(first.map(|first| Opened {
        response,
        length,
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

    /// An entry of `key`, `id`, whose body is `text`, complete.
    fn write(store: &SqlStore, id: EntryId, key: &str, text: &'static [u8]) {
        store.begin(id, key, head());
        store.append(id, Bytes::from_static(text));
        store.finish(id, Time::UNIX_EPOCH, Gone::default());
    }

    #[test]
    fn an_entry_written_is_read_again_after_a_restart() {
        let temp = scratch("restart");
        let dir = temp.path();
        let (store, thread, entries) = open(dir);
        assert_eq!(entries, []);
        store.begin(1, "k", head());
        store.append(1, Bytes::from_static(b"p {"));
        store.append(1, Bytes::from_static(b"}"));
        store.finish(1, Time::from_unix_micros(5_000), Gone::default());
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
    fn a_body_is_written_in_pieces_as_it_comes() {
        let temp = scratch("pieces");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head());
        let piece = Bytes::from(vec![7u8; 200 * 1024]);
        for _ in 0..6 {
            store.append(1, piece.clone());
        }
        store.finish(1, Time::UNIX_EPOCH, Gone::default());
        assert_eq!(body(&store, 1).unwrap(), [7u8; 1200 * 1024]);
        drop(thread);
        // 600 KiB, 600 KiB: a row each time 512 KiB or more is held.
        assert_eq!(rows(dir, "blobs"), 2);
    }

    #[test]
    fn any_bytes_of_a_body_are_read_a_row_at_a_time() {
        let temp = scratch("rows");
        let (store, _thread, _) = open(temp.path());
        store.begin(1, "k", head());
        // Two rows of a byte more than what is held at most, and one of 10.
        let row = WRITE_BUFFER + 1;
        let whole: Vec<u8> = (0..2 * row + 10).map(|n| (n % 251) as u8).collect();
        for part in whole.chunks(row) {
            store.append(1, Bytes::copy_from_slice(part));
        }
        store.finish(1, Time::UNIX_EPOCH, Gone::default());
        let at = |n: usize| u64::try_from(n).unwrap();
        let end = whole.len();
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
    fn what_isnt_complete_goes_at_the_next_start() {
        let temp = scratch("incomplete");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head());
        store.append(1, Bytes::from(vec![1u8; WRITE_BUFFER]));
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
    fn two_writes_of_a_key_dont_mix() {
        let temp = scratch("two-writes");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        store.begin(1, "k", head());
        store.begin(2, "k", head());
        // A row of each, and the rest of each held.
        for (id, byte) in [(1, 1u8), (2, 2), (1, 1), (2, 2)] {
            store.append(id, Bytes::from(vec![byte; WRITE_BUFFER]));
        }
        store.append(1, Bytes::from_static(b"x"));
        store.append(2, Bytes::from_static(b"y"));
        store.finish(2, Time::UNIX_EPOCH, Gone::default());
        store.finish(1, Time::UNIX_EPOCH, Gone::default());
        for (id, byte, last) in [(1, 1u8, b'x'), (2, 2, b'y')] {
            let mut whole = vec![byte; 2 * WRITE_BUFFER];
            whole.push(last);
            assert!(body(&store, id).unwrap() == whole);
        }
        // One of two that goes takes nothing of the other's.
        store.begin(3, "k", head());
        store.begin(4, "k", head());
        store.append(3, Bytes::from(vec![3u8; WRITE_BUFFER]));
        store.append(4, Bytes::from_static(b"z"));
        store.remove(Gone::deleted(3));
        // What still comes of it is written nowhere.
        store.append(3, Bytes::from(vec![3u8; WRITE_BUFFER]));
        store.finish(3, Time::UNIX_EPOCH, Gone::default());
        store.finish(4, Time::UNIX_EPOCH, Gone::default());
        assert_eq!(body(&store, 3), None);
        assert_eq!(body(&store, 4).unwrap(), b"z");
        drop(thread);
        assert_eq!(rows(dir, "resources"), 3);
        assert_eq!(rows(dir, "blobs"), 7);
    }

    #[test]
    fn a_finished_write_replaces_the_last_entry() {
        let temp = scratch("replace");
        let dir = temp.path();
        let (store, thread, _) = open(dir);
        write(&store, 1, "k", b"old");
        store.begin(2, "k", head());
        store.append(2, Bytes::from_static(b"new"));
        // The last one is read until this one is done.
        assert_eq!(body(&store, 1).unwrap(), b"old");
        store.finish(2, Time::UNIX_EPOCH, Gone::deleted(1));
        assert_eq!(body(&store, 1), None);
        assert_eq!(body(&store, 2).unwrap(), b"new");
        // One abandoned meanwhile makes none, and what it was to replace
        // goes: the cache knows it no longer.
        store.finish(3, Time::UNIX_EPOCH, Gone::deleted(2));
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
        store.begin(4, "d", head());
        clear(vec![3]);
        store.append(4, Bytes::from_static(b"x"));
        store.finish(4, Time::UNIX_EPOCH, Gone::default());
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
            store.begin(id, "k", StoredResponse { vary, ..head() });
            store.finish(id, Time::UNIX_EPOCH, Gone::default());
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
            store.begin(id, key, head());
            store.append(id, Bytes::from(vec![1u8; 64 * 1024]));
            store.finish(id, Time::UNIX_EPOCH, Gone::default());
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
    fn a_database_it_cant_open_keeps_nothing() {
        let temp = scratch("newer");
        let dir = temp.path();
        {
            let mut db = Database::open(Some(dir), DATABASE).unwrap();
            db.connection()
                .pragma_update(None, "user_version", 99)
                .unwrap();
        }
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
