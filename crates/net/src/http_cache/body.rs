//! A stored response's body, given a piece at a time. In memory it is its
//! pieces, shared with the entry. On disk it is read as it is asked for,
//! at most one piece ahead: what reads a long one slowly holds little of
//! it. The entry of one being read stays on disk until it is read, or
//! given up on, even if its key has another by then (Chromium's doomed
//! entries).

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::oneshot;

use super::entry::EntryId;
use super::sql_store::SqlStore;
use super::{HttpCache, length_of};

/// The body couldn't be read on: its entry's rows went, or the database
/// failed (`ERR_CACHE_READ_FAILURE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadFailure;

pub(crate) struct StoredBody {
    length: u64,
    source: Source,
}

enum Source {
    Pieces(VecDeque<Bytes>),
    Disk(DiskBody),
}

/// One in memory: `pieces`, in order.
impl<P: Into<VecDeque<Bytes>>> From<P> for StoredBody {
    fn from(pieces: P) -> Self {
        let pieces = pieces.into();
        let length = pieces
            .iter()
            .fold(0u64, |sum, piece| sum.saturating_add(length_of(piece)));
        Self {
            length,
            source: Source::Pieces(pieces),
        }
    }
}

impl StoredBody {
    /// The bytes `part` of the body of the entry `reading` is of, in
    /// `store`; `first` the first of them, empty if none is here yet.
    pub(crate) fn on_disk(store: SqlStore, reading: Using, part: Range<u64>, first: Bytes) -> Self {
        let length = part.end.saturating_sub(part.start);
        let rest = part.start.saturating_add(length_of(&first))..part.end;
        if rest.is_empty() {
            // All of it, in one trip: nothing more to read.
            return Self::from([first]);
        }
        let coming = first
            .is_empty()
            .then(|| store.read(reading.id(), rest.clone()));
        Self {
            length,
            source: Source::Disk(DiskBody {
                store,
                reading: Some(reading),
                first: Some(first).filter(|first| !first.is_empty()),
                coming,
                rest,
            }),
        }
    }

    /// How many bytes it has in all.
    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    /// Whether all of it is here already: it can't fail.
    pub(crate) fn is_here(&self) -> bool {
        matches!(self.source, Source::Pieces(_))
    }

    /// The next piece, never an empty one; none once it is over.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, ReadFailure> {
        match &mut self.source {
            Source::Pieces(pieces) => {
                while let Some(piece) = pieces.pop_front() {
                    if !piece.is_empty() {
                        return Ok(Some(piece));
                    }
                }
                Ok(None)
            }
            Source::Disk(body) => body.next().await,
        }
    }

    /// Whether its entry on disk is still held for it.
    #[cfg(test)]
    pub(crate) fn is_reading(&self) -> bool {
        matches!(&self.source, Source::Disk(body) if body.reading.is_some())
    }
}

struct DiskBody {
    store: SqlStore,
    /// Until the last piece is here.
    reading: Option<Using>,
    /// The piece that came as the entry was opened, until it is given.
    first: Option<Bytes>,
    /// The piece asked for ahead.
    coming: Option<oneshot::Receiver<Option<Bytes>>>,
    /// What isn't here yet: `coming` starts it.
    rest: Range<u64>,
}

impl DiskBody {
    async fn next(&mut self) -> Result<Option<Bytes>, ReadFailure> {
        let piece = if let Some(first) = self.first.take() {
            first
        } else if let Some(coming) = &mut self.coming {
            let came = coming.await;
            self.coming = None;
            // The store's thread gone, or its rows; never an empty piece.
            let Some(piece) = came.ok().flatten() else {
                if let Some(reading) = self.reading.take() {
                    reading.unreadable(self.rest.start);
                }
                return Err(ReadFailure);
            };
            self.rest.start = self.rest.start.saturating_add(length_of(&piece));
            piece
        } else {
            return Ok(None);
        };
        match &self.reading {
            Some(reading) if !self.rest.is_empty() => {
                self.coming = Some(self.store.read(reading.id(), self.rest.clone()));
            }
            // All of it is here: its entry may go.
            _ => self.reading = None,
        }
        Ok(Some(piece))
    }
}

/// What an entry is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// Its body is read, or may be: its rows stay.
    Read,
    /// Pieces of its body are written.
    Write,
}

/// An entry in use: which pieces of its body there are is known until this
/// goes (Chromium's `ActiveEntry`). All that use one share that.
pub(crate) struct Using {
    cache: HttpCache,
    /// Shared by those of one load, which has one for each run of its body
    /// it reads or writes: a key is a URL and more, and may be long.
    key: Arc<str>,
    id: EntryId,
    what: Use,
}

impl Using {
    /// Of entry `id` of `key`, which the backend counted for `what` as it
    /// gave it.
    pub(crate) fn counted(cache: HttpCache, key: Arc<str>, id: EntryId, what: Use) -> Self {
        Self {
            cache,
            key,
            id,
            what,
        }
    }

    /// Another of the same entry, for `what`.
    pub(crate) fn also(&self, what: Use) -> Self {
        self.cache.use_entry(&self.key, self.id, what);
        Self::counted(self.cache.clone(), self.key.clone(), self.id, what)
    }

    pub(crate) fn id(&self) -> EntryId {
        self.id
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn cache(&self) -> &HttpCache {
        &self.cache
    }

    /// The byte of its body at `at`, which was to be there, couldn't be
    /// read.
    fn unreadable(&self, at: u64) {
        self.cache.unreadable(&self.key, self.id, at);
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        self.cache.use_over(&self.key, self.id, self.what);
    }
}
