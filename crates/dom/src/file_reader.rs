//! File API's `FileReader` (Blink's `core/fileapi/file_reader.cc`): an
//! event target with a read's state, the blob it reads (whose bytes are
//! already in memory) and its result; each step of the read a task of its
//! window's (`ElementTaskKind::FileRead`, in the window's element task
//! queue, its target the reader). And `ProgressEvent`'s data.

use std::cell::Cell;

use elise::{Gc, GcObject, JsEdge, LocalExternal, Member};

use crate::{BlobData, Cx, Event, EventTargetImpl, ExecutionContext, sites};

/// A reader's `readyState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileReaderState {
    Empty,
    Loading,
    Done,
}

/// What a read makes of the bytes (File API's "package data"'s type).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadAs {
    ArrayBuffer,
    BinaryString,
    DataUrl,
    /// Decoded, by the encoding the label names, if one does.
    Text(Option<String>),
}

/// Where a read is: the task to come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadStep {
    LoadStart,
    Progress,
    Load,
    Error,
}

/// A read's result.
#[derive(Debug, Clone, Default)]
pub enum FileReaderResult {
    #[default]
    None,
    Text(String),
    Bytes(std::sync::Arc<[u8]>),
}

/// A read going on: its blob, and what it makes of it.
type Reading = Option<(BlobData, ReadAs)>;

#[derive(GcObject)]
pub struct FileReaderData {
    /// The execution context whose task queue its reads' tasks go to.
    context: Member<ExecutionContext>,
    state: Cell<u8>,
    /// Its read's number: a task of an earlier one (aborted, or begun anew)
    /// does nothing.
    read: Cell<u64>,
    /// The read's blob and what it makes of it; taken and put back.
    reading: LocalExternal<Cell<Reading>>,
    /// The last read's result; taken and put back.
    result: LocalExternal<Cell<FileReaderResult>>,
    /// An `ArrayBuffer` result's buffer, the engine's (the same one each
    /// time for a read, as Blink's loader keeps it), `fresh` once it is the
    /// result's.
    buffer: JsEdge,
    fresh: Cell<bool>,
    /// Whether the most recent completed read failed with `NotReadableError`.
    has_error: Cell<bool>,
    /// Cached `DOMException` wrapper for `FileReader.error`.
    error_edge: JsEdge,
    error_fresh: Cell<bool>,
    /// Active renderer-side remote blob read ID, cancelled on `abort()`.
    remote_read: Cell<Option<u64>>,
}

#[derive(GcObject)]
pub struct ProgressEventData {
    length_computable: Cell<bool>,
    loaded: Cell<f64>,
    total: Cell<f64>,
}

const EMPTY: u8 = 0;
const LOADING: u8 = 1;
const DONE: u8 = 2;

impl<'gc> Cx<'_, 'gc> {
    /// A new `FileReader` of `context`'s.
    pub fn create_file_reader(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Gc<'gc, EventTargetImpl> {
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            FileReaderDataInit {
                context: Some(context),
                state: Cell::new(EMPTY),
                read: Cell::new(0),
                reading: LocalExternal::new(Cell::new(None)),
                result: LocalExternal::new(Cell::new(FileReaderResult::None)),
                buffer: (),
                fresh: Cell::new(false),
                has_error: Cell::new(false),
                error_edge: (),
                error_fresh: Cell::new(false),
                remote_read: Cell::new(None),
            },
        );
        target.file_reader.set(self.gc, Some(data));
        target
    }

    pub fn is_file_reader(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.file_reader.get(self.gc).is_some()
    }

    /// The execution context a `FileReader` was made in; none for another
    /// target.
    pub fn file_reader_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target.file_reader.get(self.gc)?.context.get(self.gc)
    }

    fn reader(&self, reader: Gc<'gc, EventTargetImpl>) -> Gc<'gc, FileReaderData> {
        reader.file_reader.get(self.gc).expect("a file reader")
    }

    pub fn file_reader_state(&self, reader: Gc<'gc, EventTargetImpl>) -> FileReaderState {
        match self.reader(reader).state.get() {
            EMPTY => FileReaderState::Empty,
            LOADING => FileReaderState::Loading,
            _ => FileReaderState::Done,
        }
    }

    /// A read of `data` starts: `LOADING`, the result `null`, its first
    /// task queued. Its number.
    pub fn start_file_reader_read(
        &self,
        reader: Gc<'gc, EventTargetImpl>,
        data: BlobData,
        how: ReadAs,
    ) -> u64 {
        let state = self.reader(reader);
        let read = state.read.get().wrapping_add(1);
        state.read.set(read);
        state.state.set(LOADING);
        state.reading.set(Some((data, how)));
        state.result.set(FileReaderResult::None);
        state.fresh.set(false);
        state.has_error.set(false);
        state.error_fresh.set(false);
        state.remote_read.set(None);
        self.queue_file_read_step(reader, read, ReadStep::LoadStart);
        read
    }

    /// Queues `read`'s `step`, a task of the reader's execution context's.
    pub fn queue_file_read_step(
        &self,
        reader: Gc<'gc, EventTargetImpl>,
        read: u64,
        step: ReadStep,
    ) {
        let Some(context) = self.reader(reader).context.get(self.gc) else {
            return;
        };
        let step = match step {
            ReadStep::LoadStart => 0,
            ReadStep::Progress => 1,
            ReadStep::Load => 2,
            ReadStep::Error => 3,
        };
        self.push_target_task(
            context,
            reader,
            crate::window::FILE_READ,
            read.wrapping_shl(2) | step,
        );
    }

    /// Whether `read` is the reader's, going on.
    pub fn file_reader_reading(&self, reader: Gc<'gc, EventTargetImpl>, read: u64) -> bool {
        let state = self.reader(reader);
        state.state.get() == LOADING && state.read.get() == read
    }

    /// The blob the reader reads and what it makes of it.
    pub fn file_reader_read(&self, reader: Gc<'gc, EventTargetImpl>) -> Option<(BlobData, ReadAs)> {
        let cell = &*self.reader(reader).into_ref().reading;
        let reading = cell.take();
        cell.set(reading.clone());
        reading
    }

    /// `read` done with `result`, if it still goes on: `DONE`. Whether it
    /// did.
    pub fn finish_file_reader_read(
        &self,
        reader: Gc<'gc, EventTargetImpl>,
        read: u64,
        result: FileReaderResult,
    ) -> bool {
        if !self.file_reader_reading(reader, read) {
            return false;
        }
        let state = self.reader(reader);
        state.state.set(DONE);
        state.reading.set(None);
        state.result.set(result);
        state.fresh.set(false);
        state.has_error.set(false);
        state.error_fresh.set(false);
        state.remote_read.set(None);
        true
    }

    /// Marks `read` as failed (`DONE`, `result = null`, `error = NotReadableError`)
    /// if it is still the active read.
    pub fn fail_file_reader_read(&self, reader: Gc<'gc, EventTargetImpl>, read: u64) -> bool {
        if !self.file_reader_reading(reader, read) {
            return false;
        }
        let state = self.reader(reader);
        state.state.set(DONE);
        state.reading.set(None);
        state.result.set(FileReaderResult::None);
        state.fresh.set(false);
        state.has_error.set(true);
        state.error_fresh.set(false);
        state.remote_read.set(None);
        true
    }

    /// Records the active remote stream read identifier for `reader`.
    pub fn set_file_reader_remote_read(&self, reader: Gc<'gc, EventTargetImpl>, id: Option<u64>) {
        self.reader(reader).remote_read.set(id);
    }

    /// Takes and clears any active remote stream read identifier on `reader`.
    pub fn take_file_reader_remote_read(&self, reader: Gc<'gc, EventTargetImpl>) -> Option<u64> {
        self.reader(reader).remote_read.take()
    }

    /// Returns `true` when the last read terminated with `NotReadableError`.
    pub fn file_reader_has_error(&self, reader: Gc<'gc, EventTargetImpl>) -> bool {
        self.reader(reader).has_error.get()
    }

    /// Cached `DOMException` wrapper edge for `FileReader.error` and whether
    /// it reflects the current failure state.
    pub fn file_reader_error_edge(&self, reader: Gc<'gc, EventTargetImpl>) -> (&'gc JsEdge, bool) {
        let state = self.reader(reader);
        (&state.into_ref().error_edge, state.error_fresh.get())
    }

    /// Marks the engine's cached `FileReader.error` edge as current.
    pub fn set_file_reader_error_fresh(&self, reader: Gc<'gc, EventTargetImpl>) {
        self.reader(reader).error_fresh.set(true);
    }

    /// `abort()`'s: a read going on stops (`DONE`, a `null` result; its
    /// tasks do nothing, as it isn't `LOADING`, and a read begun after has
    /// a number of its own). Whether one did.
    pub fn abort_file_reader(&self, reader: Gc<'gc, EventTargetImpl>) -> bool {
        let state = self.reader(reader);
        if state.state.get() != LOADING {
            return false;
        }
        state.state.set(DONE);
        state.reading.set(None);
        state.result.set(FileReaderResult::None);
        state.fresh.set(false);
        state.has_error.set(false);
        state.error_fresh.set(false);
        state.remote_read.set(None);
        true
    }

    /// The reader's result.
    pub fn file_reader_result(&self, reader: Gc<'gc, EventTargetImpl>) -> FileReaderResult {
        let cell = &*self.reader(reader).into_ref().result;
        let result = cell.take();
        cell.set(result.clone());
        result
    }

    /// An `ArrayBuffer` result's buffer (the engine's), and whether it is
    /// the result's yet.
    pub fn file_reader_buffer_edge(&self, reader: Gc<'gc, EventTargetImpl>) -> (&'gc JsEdge, bool) {
        let state = self.reader(reader);
        (&state.into_ref().buffer, state.fresh.get())
    }

    /// The buffer the engine stored is the result's.
    pub fn set_file_reader_buffer_fresh(&self, reader: Gc<'gc, EventTargetImpl>) {
        self.reader(reader).fresh.set(true);
    }

    /// Makes `event` a `ProgressEvent`.
    pub fn set_progress_event_data(
        &self,
        event: Gc<'gc, Event>,
        length_computable: bool,
        loaded: f64,
        total: f64,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            ProgressEventDataInit {
                length_computable: Cell::new(length_computable),
                loaded: Cell::new(loaded),
                total: Cell::new(total),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `event`'s `lengthComputable`, `loaded` and `total`, if it is a
    /// `ProgressEvent`.
    pub fn progress_event_data(&self, event: Gc<'gc, Event>) -> Option<(bool, f64, f64)> {
        let data = event.data.get(self.gc)?.downcast::<ProgressEventData>()?;
        Some((
            data.length_computable.get(),
            data.loaded.get(),
            data.total.get(),
        ))
    }
}
