//! File API's `Blob` (https://w3c.github.io/FileAPI/#blob-section; Blink's
//! `core/fileapi/blob.cc`): made of parts, sliced and read. Its bytes are
//! `dom`'s `BlobData`, shared by its slices. They are in memory and
//! never change, so a read's promise is resolved at once (Blink's reads
//! go through a `FileReaderLoader` and resolve in a later task: what
//! script sees is the same, a reaction in a later microtask).

use dom::{Blob, BlobBacking, BlobData, BlobRead, DomString};
use elise::{Gc, Persistent};

use crate::exception::{DomException, ExceptionName};
use crate::interfaces::BlobPropertyBag;
use crate::typed::{BlobPart, OpFront, PromiseOf, ScriptHost};
use crate::{ApiCx, ApiError, DomStr};

/// Synchronous result of polling the next slice of a pull-driven remote
/// [`dom::Blob`] or `fetch()` response stream via [`StreamSink`].
#[derive(Debug, PartialEq, Eq)]
pub enum BlobPullResult {
    /// Non-empty slice immediately drained from the pipe (`1..=max_bytes`).
    Chunk(Vec<u8>),
    /// Pipe closed cleanly after delivering strictly `expected_len` bytes.
    Eof,
    /// Opening or reading failed, or the byte count did not match expectations.
    Error,
    /// Pipe is not ready yet; the outcome will arrive asynchronously via
    /// [`BlobReadEvent`].
    Pending,
}

/// Asynchronous progress, chunk, or terminal outcome emitted by the renderer's
/// `ipc::data_pipe` reader for an active remote [`dom::Blob`] stream.
#[derive(Debug, PartialEq, Eq)]
pub enum BlobReadEvent {
    Progress { loaded: u64, total: u64 },
    Complete(Vec<u8>),
    Chunk(Vec<u8>),
    Eof,
    Error,
}

/// Per-thread outbound handle provided by the renderer to stream slices of
/// browser-managed [`dom::RemoteBlob`] handles and pull-driven `fetch()`
/// response `ipc::data_pipe` bodies without coupling `dom_api` or script
/// engines to `ipc` or `protocol` transport types.
pub trait StreamSink {
    /// Begins reading `offset..offset + len` of `handle`, reporting
    /// progress/completion via `blob_read_event(read_id, ..)`.
    fn start_blob_read(
        &self,
        read_id: u64,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        report_progress: bool,
    ) {
        let _ = (read_id, handle, offset, len, report_progress);
    }

    /// Opens a pull-driven read of `offset..offset + len` of `handle` without
    /// buffering the full payload; bytes are consumed solely in response to
    /// [`Self::pull_blob_read`].
    fn start_blob_stream_read(&self, read_id: u64, handle: dom::RemoteBlob, offset: u64, len: u64) {
        let _ = (read_id, handle, offset, len);
    }

    /// Pulls up to `max_bytes` from an active pull-driven remote blob stream
    /// opened with [`Self::start_blob_stream_read`]. Returns immediately when
    /// buffered data or a terminal state is already available, or
    /// [`BlobPullResult::Pending`] once armed for an asynchronous
    /// `blob_read_event`.
    fn pull_blob_read(&self, read_id: u64, max_bytes: usize) -> BlobPullResult {
        let _ = (read_id, max_bytes);
        BlobPullResult::Error
    }

    /// Cancels an active remote blob read immediately, closing its
    /// `ipc::data_pipe` consumer.
    fn cancel_blob_read(&self, read_id: u64) {
        let _ = read_id;
    }

    /// Test-only hook (honored solely when `web_tests` is enabled) requesting a
    /// browser-owned named fixture blob grant asynchronously: the request's
    /// number, which its answer comes with; none, if there's no one to ask.
    fn acquire_test_blob(&self, name: &str) -> Option<u64> {
        let _ = name;
        None
    }

    /// Pulls up to `max_bytes` from streaming `fetch()` response `stream_id`.
    /// Returns immediately when buffered data or a terminal state is already
    /// available, or [`crate::StreamPullResult::Pending`] once armed for an
    /// asynchronous `fetch_stream_event`.
    fn pull_fetch_stream(&self, stream_id: u64, max_bytes: usize) -> crate::StreamPullResult {
        let _ = (stream_id, max_bytes);
        BlobPullResult::Error
    }

    /// Cancels `stream_id` immediately, dropping its `ipc::data_pipe` consumer
    /// and sending `CancelResource` when the load has not yet completed.
    fn cancel_fetch_stream(&self, stream_id: u64) {
        let _ = stream_id;
    }

    /// The loads that ended in the host's calls since the last time, taken
    /// (a stream read to its end or cancelled, a `fetch()` aborted, a
    /// synchronous `XMLHttpRequest` answered): for whoever made the call to
    /// tell the documents' or the worker's `performance` before script goes
    /// on ([`crate::add_ended_load`]). The host has no DOM then, in script.
    fn take_ended_loads(&self) -> Vec<dom::EndedLoad> {
        Vec::new()
    }
}

/// Packaging format applied once a promise-returning remote blob/body stream
/// completes with all expected bytes.
#[derive(Debug, Clone)]
pub enum BlobReadKind {
    Text,
    ArrayBuffer,
    Bytes,
    BodyText,
    BodyJson,
    BodyArrayBuffer,
    BodyBytes,
    BodyBlob { content_type: String },
    BodyFormData { content_type_values: Vec<String> },
}

/// Pending DOM consumer waiting on a renderer-managed remote blob read.
pub enum RemoteBlobConsumer {
    Promise {
        promise: u64,
        kind: BlobReadKind,
    },
    FileReader {
        reader: Persistent<dom::EventTargetImpl>,
        read: u64,
        total: u64,
    },
    ImageBitmap {
        job_id: u64,
        options: canvas::bitmap::ImageBitmapOptions,
    },
}

/// Entry held by a script engine for an in-flight remote blob read.
pub struct PendingRemoteBlobRead {
    pub context: Persistent<dom::ExecutionContext>,
    pub consumer: RemoteBlobConsumer,
}

/// Constructs File API's `NotReadableError` `DOMException`.
pub(crate) fn not_readable_error() -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::NotReadable,
        message: "The requested file could not be read.".to_owned(),
    })
}

/// Encoding's UTF-8 decode (strips a single leading BOM, replaces invalid
/// byte sequences with U+FFFD).
pub(crate) fn decode_utf8(bytes: &[u8]) -> DomString {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    DomString::from(String::from_utf8_lossy(bytes).as_ref())
}

/// Dispatches a progress notification for an active remote blob stream without
/// consuming the entry.
pub fn handle_blob_read_progress<H: ScriptHost>(
    host: &mut H,
    consumer: &RemoteBlobConsumer,
    loaded: u64,
    total: u64,
) {
    if let RemoteBlobConsumer::FileReader { reader, read, .. } = consumer {
        crate::file_reader::on_remote_progress(host, reader, *read, loaded, total);
    }
}

/// Dispatches the terminal `Complete` or `Error` outcome for a removed remote
/// blob read entry.
pub fn handle_blob_read_finish<H: ScriptHost>(
    host: &mut H,
    consumer: RemoteBlobConsumer,
    result: Option<Vec<u8>>,
) {
    match consumer {
        RemoteBlobConsumer::Promise { promise, kind } => {
            let Some(bytes) = result else {
                let err = match kind {
                    BlobReadKind::Text | BlobReadKind::ArrayBuffer | BlobReadKind::Bytes => {
                        not_readable_error()
                    }
                    BlobReadKind::BodyText
                    | BlobReadKind::BodyJson
                    | BlobReadKind::BodyArrayBuffer
                    | BlobReadKind::BodyBytes
                    | BlobReadKind::BodyBlob { .. }
                    | BlobReadKind::BodyFormData { .. } => {
                        ApiError::type_error("Failed to read body")
                    }
                };
                host.settle_promises(&[promise], Some(err));
                return;
            };
            settle_body_read_bytes(host, promise, kind, bytes);
        }
        RemoteBlobConsumer::FileReader {
            reader,
            read,
            total,
        } => {
            crate::file_reader::on_remote_finish(host, &reader, read, total, result);
        }
        RemoteBlobConsumer::ImageBitmap { job_id, options } => {
            host.mutate(|cx| match result {
                Some(bytes) => cx.enqueue_image_bitmap_job(dom::ImageBitmapJob {
                    id: job_id,
                    source: canvas::bitmap::ImageBitmapSourceData::Encoded {
                        bytes: std::sync::Arc::new(bytes),
                        frame_index: 0,
                        origin_clean: true,
                    },
                    options,
                }),
                None => cx.image_bitmap_ready(job_id, None),
            });
        }
    }
}

/// Packages collected blob or Fetch body bytes according to `kind` and settles
/// pending `promise` in the caller's entered realm.
pub fn settle_body_read_bytes<H: ScriptHost>(
    host: &mut H,
    promise: u64,
    kind: BlobReadKind,
    bytes: Vec<u8>,
) {
    match kind {
        BlobReadKind::Text | BlobReadKind::BodyText => {
            host.resolve_promise_with_read(promise, BlobRead::Text(decode_utf8(&bytes)));
        }
        BlobReadKind::BodyJson => {
            host.resolve_promise_with_read(promise, BlobRead::Json(decode_utf8(&bytes)));
        }
        BlobReadKind::ArrayBuffer | BlobReadKind::BodyArrayBuffer => {
            host.resolve_promise_with_read(promise, BlobRead::Bytes { bytes, view: false });
        }
        BlobReadKind::Bytes | BlobReadKind::BodyBytes => {
            host.resolve_promise_with_read(promise, BlobRead::Bytes { bytes, view: true });
        }
        BlobReadKind::BodyBlob { content_type } => {
            let root = host.mutate(|cx| {
                let blob = cx.create_blob(BlobData::new(bytes, content_type));
                cx.root_object(dom::ObjectRef::Blob(blob))
            });
            host.resolve_promise_with(promise, &root);
        }
        BlobReadKind::BodyFormData {
            content_type_values,
        } => {
            let parsed = host.mutate(|cx| {
                let refs: Vec<&str> = content_type_values.iter().map(String::as_str).collect();
                crate::form_data::parse_body_form_data(cx, &refs, &bytes)
                    .map(|fd| cx.root_object(dom::ObjectRef::FormData(fd)))
            });
            match parsed {
                Ok(root) => host.resolve_promise_with(promise, &root),
                Err(err) => host.settle_promises(&[promise], Some(err)),
            }
        }
    }
}

/// Starts streaming a remote [`BlobData`] slice for `kind` from outside a DOM
/// operation (`ScriptHost`), matching [`start_promise_blob_read`].
pub(crate) fn start_promise_blob_read_host<H: ScriptHost>(
    host: &mut H,
    context: Persistent<dom::ExecutionContext>,
    data: &BlobData,
    kind: BlobReadKind,
) -> Result<u64, ApiError> {
    match data.backing() {
        BlobBacking::Remote { handle, range } => {
            let promise = host.mutate(|cx| cx.new_promise_number());
            let pending = PendingRemoteBlobRead {
                context,
                consumer: RemoteBlobConsumer::Promise { promise, kind },
            };
            if host
                .start_remote_blob_read(handle.clone(), range.start, data.size(), pending)
                .is_some()
            {
                Ok(promise)
            } else {
                Err(ApiError::type_error("Failed to read body"))
            }
        }
        BlobBacking::Broken => Err(ApiError::type_error("Failed to read body")),
        BlobBacking::InMemory { .. } => {
            let bytes = data.bytes();
            let read = match kind {
                BlobReadKind::Text | BlobReadKind::BodyText => BlobRead::Text(decode_utf8(bytes)),
                BlobReadKind::BodyJson => BlobRead::Json(decode_utf8(bytes)),
                BlobReadKind::ArrayBuffer | BlobReadKind::BodyArrayBuffer => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: false,
                },
                BlobReadKind::Bytes | BlobReadKind::BodyBytes => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: true,
                },
                BlobReadKind::BodyBlob { .. } | BlobReadKind::BodyFormData { .. } => {
                    return Err(ApiError::type_error("Failed to read body"));
                }
            };
            Ok(host.mutate(|cx| cx.queue_blob_read(context.get(cx.gc), read)))
        }
    }
}

/// Starts streaming a remote [`BlobData`] slice for `kind`, queuing a failed
/// read task if no remote sink is attached or the blob is locally broken.
pub(crate) fn start_promise_blob_read<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, dom::ExecutionContext>,
    data: &BlobData,
    kind: BlobReadKind,
) -> Result<u64, ApiError> {
    match data.backing() {
        BlobBacking::Remote { handle, range } => {
            let promise = cx.new_promise_number();
            let pending = PendingRemoteBlobRead {
                context: Persistent::new(cx.gc, context),
                consumer: RemoteBlobConsumer::Promise { promise, kind },
            };
            if op
                .start_remote_blob_read(handle.clone(), range.start, data.size(), pending)
                .is_some()
            {
                Ok(promise)
            } else {
                Err(ApiError::type_error("Failed to read body"))
            }
        }
        BlobBacking::Broken => match kind {
            BlobReadKind::Text | BlobReadKind::ArrayBuffer | BlobReadKind::Bytes => {
                Ok(cx.queue_blob_read(context, BlobRead::Error))
            }
            BlobReadKind::BodyText
            | BlobReadKind::BodyJson
            | BlobReadKind::BodyArrayBuffer
            | BlobReadKind::BodyBytes
            | BlobReadKind::BodyBlob { .. }
            | BlobReadKind::BodyFormData { .. } => Err(ApiError::type_error("Failed to read body")),
        },
        BlobBacking::InMemory { .. } => {
            let bytes = data.bytes();
            let read = match kind {
                BlobReadKind::Text | BlobReadKind::BodyText => BlobRead::Text(decode_utf8(bytes)),
                BlobReadKind::BodyJson => BlobRead::Json(decode_utf8(bytes)),
                BlobReadKind::ArrayBuffer | BlobReadKind::BodyArrayBuffer => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: false,
                },
                BlobReadKind::Bytes | BlobReadKind::BodyBytes => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: true,
                },
                BlobReadKind::BodyBlob { .. } | BlobReadKind::BodyFormData { .. } => {
                    return Err(ApiError::type_error("Failed to read body"));
                }
            };
            Ok(cx.queue_blob_read(context, read))
        }
    }
}

/// File API's normalization of a type (`new Blob()`'s, `slice()`'s): a
/// character outside U+0020 to U+007E makes it empty; otherwise it is
/// lowercased.
pub(crate) fn normalize_type(type_: &str) -> String {
    if type_.chars().all(|c| ('\u{20}'..='\u{7e}').contains(&c)) {
        type_.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// File API's "convert line endings to native": each `\r\n`, `\r` and `\n`
/// becomes the platform's line ending (`\r\n` on Windows, `\n` elsewhere,
/// as Blink's `NormalizeLineEndingsToNative`).
fn to_native_line_endings(text: &str, out: &mut Vec<u8>) {
    let native: &[u8] = if cfg!(windows) { b"\r\n" } else { b"\n" };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.extend_from_slice(native);
            }
            '\n' => out.extend_from_slice(native),
            c => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
}

/// `new Blob(blobParts, options)`: File API's "process blob parts", each
/// part's bytes in order (a string UTF-8, its line endings native first if
/// `endings` says; a buffer's as the front end copied them; a blob's), of
/// the options' type, normalized. An `endings` that isn't an
/// `EndingType`'s a `TypeError`.
pub(crate) fn construct<'gc>(
    cx: &ApiCx<'_, 'gc>,
    parts: Vec<BlobPart<'_, 'gc>>,
    options: &BlobPropertyBag,
) -> Result<Gc<'gc, Blob>, ApiError> {
    let native = match options.endings.as_str() {
        "transparent" => false,
        "native" => true,
        other => {
            return Err(ApiError::type_error(format!(
                "Failed to construct 'Blob': The provided value '{other}' is not a valid enum value of type EndingType."
            )));
        }
    };
    let has_non_memory = parts.iter().any(|part| {
        matches!(
            part,
            BlobPart::Blob(blob) if cx.blob_data(*blob).as_in_memory_bytes().is_none()
        )
    });
    let type_ = normalize_type(&options.r#type);
    if !has_non_memory {
        let mut bytes = Vec::new();
        for part in parts {
            match part {
                BlobPart::String(text) if native => to_native_line_endings(text, &mut bytes),
                BlobPart::String(text) => bytes.extend_from_slice(text.as_bytes()),
                BlobPart::Bytes(part) => bytes.extend_from_slice(part),
                BlobPart::Blob(blob) => bytes.extend_from_slice(cx.blob_data(blob).bytes()),
            }
        }
        return Ok(cx.create_blob(BlobData::new(bytes, type_)));
    }
    enum Staged<'a> {
        Slice(&'a [u8]),
        Owned(Vec<u8>),
        Blob(&'a BlobData),
    }
    let mut staged = Vec::with_capacity(parts.len());
    for part in &parts {
        match part {
            BlobPart::String(text) if native => {
                let mut buf = Vec::with_capacity(text.len());
                to_native_line_endings(text, &mut buf);
                staged.push(Staged::Owned(buf));
            }
            BlobPart::String(text) => staged.push(Staged::Slice(text.as_bytes())),
            BlobPart::Bytes(part) => staged.push(Staged::Slice(part)),
            BlobPart::Blob(blob) => staged.push(Staged::Blob(cx.blob_data(*blob))),
        }
    }
    let compose_parts: Vec<dom::BlobComposePart<'_>> = staged
        .iter()
        .map(|part| match part {
            Staged::Slice(bytes) => dom::BlobComposePart::Bytes(bytes),
            Staged::Owned(bytes) => dom::BlobComposePart::Bytes(bytes),
            Staged::Blob(data) => dom::BlobComposePart::Blob(data),
        })
        .collect();
    Ok(cx.create_blob(BlobData::compose_default(&compose_parts, type_)))
}

/// `size`: exact for every valid blob (capped at `2^53 - 1`, `Number.MAX_SAFE_INTEGER`).
pub(crate) fn size<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Blob>) -> Result<f64, ApiError> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "valid blob lengths are bounded by MAX_REMOTE_BLOB_BYTE_LENGTH (2^53 - 1)"
    )]
    Ok(cx.blob_data(this).size() as f64)
}

pub(crate) fn blob_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(cx.blob_data(this).type_().to_owned()))
}

/// File API's relative position of a `slice()` argument in a blob of
/// `size` bytes: from the end if negative, clamped to the blob.
fn relative(position: i64, size: u64) -> u64 {
    if position < 0 {
        size.saturating_sub(position.unsigned_abs())
    } else {
        position.unsigned_abs().min(size)
    }
}

/// `slice(start, end, contentType)`: a new blob of the bytes from `start`
/// to `end` (each from the end if negative), sharing them; of
/// `contentType`, normalized (none: empty).
pub(crate) fn slice<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
    start: Option<i64>,
    end: Option<i64>,
    content_type: Option<&str>,
) -> Result<Gc<'gc, Blob>, ApiError> {
    let data = cx.blob_data(this);
    let size = data.size();
    let start = start.map_or(0, |start| relative(start, size));
    let end = end.map_or(size, |end| relative(end, size));
    let type_ = content_type.map_or_else(String::new, normalize_type);
    Ok(cx.create_blob(data.slice(start, end, type_)))
}

/// `text()`: its bytes, UTF-8 decoded (a BOM dropped, what isn't UTF-8
/// U+FFFD: Encoding's "UTF-8 decode"), the promise resolved in a task
/// (`read`).
pub(crate) fn text<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
) -> Result<PromiseOf<'gc>, ApiError> {
    read_blob(op, cx, this, BlobReadKind::Text)
}

/// `arrayBuffer()`: a copy of its bytes, in a task.
pub(crate) fn array_buffer<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
) -> Result<PromiseOf<'gc>, ApiError> {
    read_blob(op, cx, this, BlobReadKind::ArrayBuffer)
}

/// `bytes()`: a copy of its bytes, in a `Uint8Array`, in a task.
pub(crate) fn bytes<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
) -> Result<PromiseOf<'gc>, ApiError> {
    read_blob(op, cx, this, BlobReadKind::Bytes)
}

fn read_blob<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Blob>,
    kind: BlobReadKind,
) -> Result<PromiseOf<'gc>, ApiError> {
    let context = op
        .current_context(cx)
        .ok_or_else(|| ApiError::type_error("reading a blob needs a realm"))?;
    let data = cx.blob_data(this);
    match data.backing() {
        BlobBacking::InMemory { .. } => {
            let bytes = data.bytes();
            let payload = match kind {
                BlobReadKind::Text => BlobRead::Text(decode_utf8(bytes)),
                BlobReadKind::ArrayBuffer => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: false,
                },
                BlobReadKind::Bytes => BlobRead::Bytes {
                    bytes: bytes.to_vec(),
                    view: true,
                },
                _ => BlobRead::Error,
            };
            Ok(PromiseOf::Pending(cx.queue_blob_read(context, payload)))
        }
        BlobBacking::Remote { .. } | BlobBacking::Broken => {
            let promise = start_promise_blob_read(op, cx, context, data, kind)
                .unwrap_or_else(|_| cx.queue_blob_read(context, BlobRead::Error));
            Ok(PromiseOf::Pending(promise))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_normalized() {
        assert_eq!(
            normalize_type("Text/HTML;Charset=UTF-8"),
            "text/html;charset=utf-8"
        );
        assert_eq!(normalize_type("a\u{7f}"), "");
        assert_eq!(normalize_type("caf\u{e9}"), "");
        assert_eq!(normalize_type("\t"), "");
    }

    #[test]
    fn line_endings_become_native() {
        let native = if cfg!(windows) { "\r\n" } else { "\n" };
        let mut out = Vec::new();
        to_native_line_endings("a\r\nb\rc\nd\r\u{e9}", &mut out);
        assert_eq!(
            out,
            format!("a{native}b{native}c{native}d{native}\u{e9}").into_bytes()
        );
    }

    #[test]
    fn positions_count_from_the_end_if_negative() {
        assert_eq!(relative(2, 10), 2);
        assert_eq!(relative(12, 10), 10);
        assert_eq!(relative(-3, 10), 7);
        assert_eq!(relative(-30, 10), 0);
        assert_eq!(relative(i64::MIN, 10), 0);
        let over_i64 = i64::MAX.unsigned_abs().saturating_add(100);
        assert_eq!(relative(-25, over_i64), over_i64.saturating_sub(25));
        assert_eq!(relative(i64::MIN, over_i64), 99);
    }
}
