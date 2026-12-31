//! What keeps a response's body as it comes from the wire (Chromium's
//! `HttpCache::Writers`): it is written to an entry a piece at a time.
//!
//! The entry is a new one, its key's only once it is all there; or, when
//! what there is of it is worth keeping without the rest, one that is its
//! key's already: the loads after this one use what there is of it, and
//! several write it at once, each what it gets.

use std::ops::Range;
use std::task::{Context, Poll};

use bytes::Bytes;

use super::body::{Use, Using};
use super::entry::{Entry, StoredResponse};
use super::{LARGE_BODY, Slot, WRITE_BUFFER, length_of};

/// Writes what comes of an entry's body, from some byte of it on,
/// [`WRITE_BUFFER`] at a time. Dropped, it loses what it holds: too little
/// to be worth a request for the rest.
pub(crate) struct Writer {
    entry: Using,
    /// Where `held` starts in the body.
    start: u64,
    /// Where what is to come ends in it, if that is known: what comes past
    /// it is none of it.
    end: Option<u64>,
    held: Vec<Bytes>,
    held_length: u64,
    /// Whether any of it is written.
    has_written: bool,
}

impl Writer {
    /// Of what comes of `entry`'s body from the byte at `start` on, up to
    /// `end` if that is known.
    pub(crate) fn new(entry: Using, start: u64, end: Option<u64>) -> Self {
        Self {
            entry,
            start,
            end,
            held: Vec::new(),
            held_length: 0,
            has_written: false,
        }
    }

    pub(crate) fn push(&mut self, piece: &Bytes) {
        let mut piece = piece.clone();
        if let Some(end) = self.end {
            // At most the length of `piece`, a `usize`, unless it does nothing.
            let room = end.saturating_sub(self.at());
            piece.truncate(usize::try_from(room).unwrap_or(usize::MAX));
        }
        self.held_length = self.held_length.saturating_add(length_of(&piece));
        self.held.push(piece);
        if self.held_length >= WRITE_BUFFER {
            self.flush();
        }
    }

    /// Writes what it holds: nothing comes after it.
    pub(crate) fn flush(&mut self) {
        let bytes = match self.held.as_slice() {
            [] => return,
            [one] => one.clone(),
            several => several.concat().into(),
        };
        self.entry.cache().write(&self.entry, self.start, &bytes);
        self.start = self.start.saturating_add(self.held_length);
        self.held = Vec::new();
        self.held_length = 0;
        self.has_written = true;
    }

    /// Where what comes next goes in the body.
    fn at(&self) -> u64 {
        self.start.saturating_add(self.held_length)
    }
}

/// What keeps a load's response as it comes. The load's slot goes with it:
/// until then the loads after it wait, unless it let them go.
pub(crate) struct Recorder {
    slot: Slot,
    /// None once nothing more is kept.
    writer: Option<Writer>,
    /// Of an entry that isn't its key's yet.
    new: Option<New>,
}

struct New {
    /// What its head takes.
    head: u64,
    /// How long its body is, if it is worth keeping without all of it.
    resumable: Option<u64>,
}

impl Recorder {
    /// Of `response`, a new entry of `slot`'s key, its body to come from its
    /// start, `length` bytes if that is known: if that is too much, nothing
    /// is kept. If it can be gone on with, it is its key's at once if it is
    /// large, or if `is_ranged`: who asked for a part may stop reading once
    /// they have enough.
    pub(crate) fn new(
        slot: Slot,
        response: &StoredResponse,
        length: Option<u64>,
        is_ranged: bool,
    ) -> Self {
        let resumable = length.filter(|_| response.is_resumable());
        let is_long = is_ranged || length.is_some_and(|length| length > LARGE_BODY);
        let size = response.size().saturating_add(length.unwrap_or(0));
        if size > slot.cache.max_entry_size() {
            return Self::of_nothing(slot);
        }
        if let Some(length) = resumable.filter(|_| is_long) {
            return Self::part(slot, response, 0..length, length);
        }
        let entry = slot.cache.begin_entry(&slot, response, length);
        let mut recorder = Self {
            slot,
            writer: Some(Writer::new(entry, 0, length)),
            new: Some(New {
                head: response.size(),
                resumable,
            }),
        };
        if is_long {
            recorder.let_go();
        }
        recorder
    }

    /// Of a response that isn't kept, but is newer than what is stored.
    fn of_nothing(slot: Slot) -> Self {
        let mut recorder = Self {
            slot,
            writer: None,
            new: None,
        };
        recorder.let_go();
        recorder
    }

    /// Of `response`, a new entry of `slot`'s key, of whose body, `length`
    /// bytes long in all, `part` is to come. It is its key's at once.
    pub(crate) fn part(
        mut slot: Slot,
        response: &StoredResponse,
        part: Range<u64>,
        length: u64,
    ) -> Self {
        let entry = slot.cache.begin_entry(&slot, response, Some(length));
        slot.cache.keep(&entry, length);
        slot.release();
        Self {
            slot,
            writer: Some(Writer::new(entry, part.start, Some(part.end))),
            new: None,
        }
    }

    /// Of more of `stored`, of whose body `part` is to come. The loads after
    /// this one wait for it only if it is short, and all of it. Of one too
    /// long to be kept whole, only a part that was asked for is.
    pub(crate) fn more_of(
        mut slot: Slot,
        stored: &Entry,
        part: Range<u64>,
        is_ranged: bool,
    ) -> Self {
        if is_ranged || stored.length > LARGE_BODY {
            slot.release();
        }
        let size = stored.response.size().saturating_add(stored.length);
        let keeps = is_ranged || size <= slot.cache.max_entry_size();
        let writer = || Writer::new(stored.using.also(Use::Write), part.start, Some(part.end));
        Self {
            slot,
            writer: keeps.then(writer),
            new: None,
        }
    }

    /// Keeps `piece`; past the most an entry may take, a new one that is to
    /// be whole keeps nothing more, and isn't stored.
    pub(crate) fn push(&mut self, piece: &Bytes) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        let received = writer.at().saturating_add(length_of(piece));
        if let Some(new) = &self.new {
            if new.head.saturating_add(received) > self.slot.cache.max_entry_size() {
                self.give_up();
                self.let_go();
                return;
            }
            writer.push(piece);
            if received > LARGE_BODY {
                self.let_go();
            }
        } else {
            writer.push(piece);
        }
    }

    /// Ready while another load waits for all of the body to be here; never
    /// once it needn't.
    pub(crate) fn poll_awaited(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.slot.poll_awaited(cx)
    }

    /// The body is over: what there is of it is stored.
    pub(crate) fn finish(mut self) {
        if let Some(mut writer) = self.writer.take() {
            writer.flush();
            if let Some(new) = self.new.take() {
                let length = new.resumable.unwrap_or(writer.at());
                self.slot.cache.keep(&writer.entry, length);
            }
        }
    }

    /// The key's last entry no longer answers, this response being a newer
    /// one, and the loads after this one don't wait for it.
    fn let_go(&mut self) {
        if self.slot.holds {
            self.slot.drop_stored();
            self.slot.release();
        }
    }

    /// What was written of a new entry goes, at once, not once the load is
    /// over; unless it is worth keeping, being its key's from now on.
    fn give_up(&mut self) {
        if let Some(writer) = self.writer.take()
            && let Some(new) = self.new.take()
        {
            match new.resumable.filter(|_| writer.has_written) {
                Some(length) => self.slot.cache.keep(&writer.entry, length),
                None => self.slot.cache.abandon(&writer.entry),
            }
        }
    }
}

/// The load failed, or was cancelled.
impl Drop for Recorder {
    fn drop(&mut self) {
        self.give_up();
    }
}
