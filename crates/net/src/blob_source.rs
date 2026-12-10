//! Narrow browser-injected interface for reading immutable Blob slices inside
//! `net` without coupling `net` to `blob_storage` (analogous to Chromium's
//! `network::mojom::DataPipeGetter` boundary).

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use ipc::data_pipe::{Consumer, Producer, Read};
use protocol::blob::{BLOB_READ_CHUNK_BYTES, BlobError, DEFAULT_PARTITION_MEMORY_BUDGET_BYTES};
use tokio::sync::Notify;

/// Upper bound on materialising a streaming `blob:` URL into a single buffer
/// for callers that do not consume a response pipe progressively.
const MAX_DRAIN_BYTES: u64 = DEFAULT_PARTITION_MEMORY_BUDGET_BYTES;

/// Browser-owned handle to an immutable byte blob readable over an
/// `ipc::data_pipe::Consumer`.
pub trait BlobSource: Send + Sync {
    /// Logical byte length of the underlying blob entry.
    fn len(&self) -> u64;

    /// Returns `true` when the blob entry is zero bytes long.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Starts streaming `offset..offset + len` from the underlying blob.
    /// The caller must treat EOF before `len` bytes arrive as
    /// [`BlobError::NotReadable`].
    fn open_range(&self, offset: u64, len: u64) -> Result<Consumer, BlobError>;
}

/// One resolved segment of a streaming HTTP upload body.
#[derive(Clone)]
pub enum UploadBodyPart {
    /// Inline byte buffer transmitted without copying.
    Bytes(Bytes),
    /// Immutable slice streamed lazily from a browser-validated [`BlobSource`].
    Blob {
        source: Arc<dyn BlobSource>,
        offset: u64,
        len: u64,
    },
}

/// Resolved, replayable HTTP upload body composed of inline bytes and
/// [`BlobSource`] ranges (analogous to Chromium's `network::ResourceRequestBody`).
///
/// Re-opening via [`Self::stream`] creates a fresh cursor so `307`/`308`
/// redirects, `401` Basic-auth retries, and keep-alive connection resets can
/// retransmit the body without buffering it in RAM.
#[derive(Clone)]
pub struct UploadBody {
    parts: Arc<[UploadBodyPart]>,
    total_len: u64,
}

impl fmt::Debug for UploadBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadBody")
            .field("parts", &self.parts.len())
            .field("total_len", &self.total_len)
            .finish()
    }
}

impl UploadBody {
    /// Validates segment ranges and computes the exact total byte length.
    /// Returns `None` if any `Blob` range exceeds its source length or if the
    /// combined byte count overflows `u64`.
    pub fn from_parts(parts: Vec<UploadBodyPart>) -> Option<Self> {
        let mut total_len: u64 = 0;
        for part in &parts {
            let part_len = match part {
                UploadBodyPart::Bytes(bytes) => u64::try_from(bytes.len()).ok()?,
                UploadBodyPart::Blob {
                    source,
                    offset,
                    len,
                } => {
                    let end = offset.checked_add(*len)?;
                    if end > source.len() {
                        return None;
                    }
                    *len
                }
            };
            total_len = total_len.checked_add(part_len)?;
        }
        Some(Self {
            parts: parts.into(),
            total_len,
        })
    }

    /// Exact logical byte length emitted by [`Self::stream`].
    pub const fn len(&self) -> u64 {
        self.total_len
    }

    /// Returns `true` when the upload carries zero bytes.
    pub const fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    /// Creates a fresh streaming `hyper::body::Body` over this upload.
    pub(crate) fn stream(&self) -> UploadBodyStream {
        UploadBodyStream {
            parts: Arc::clone(&self.parts),
            next_index: 0,
            current: None,
            remaining_total: self.total_len,
            waker: Arc::new(Mutex::new(None)),
        }
    }
}

struct ActivePipe {
    consumer: Consumer,
    remaining: u64,
}

/// Incremental `http_body` adapter draining [`UploadBody`] parts lazily.
pub(crate) struct UploadBodyStream {
    parts: Arc<[UploadBodyPart]>,
    next_index: usize,
    current: Option<ActivePipe>,
    remaining_total: u64,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl Body for UploadBodyStream {
    type Data = Bytes;
    type Error = BlobError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(active) = this.current.as_mut() {
                *this.waker.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(cx.waker().clone());
                match active.consumer.read(BLOB_READ_CHUNK_BYTES) {
                    Read::Data(chunk) => {
                        let Ok(chunk_len) = u64::try_from(chunk.len()) else {
                            this.current = None;
                            return Poll::Ready(Some(Err(BlobError::NotReadable)));
                        };
                        let Some(next_rem) = active.remaining.checked_sub(chunk_len) else {
                            this.current = None;
                            return Poll::Ready(Some(Err(BlobError::NotReadable)));
                        };
                        active.remaining = next_rem;
                        this.remaining_total = this.remaining_total.saturating_sub(chunk_len);
                        return Poll::Ready(Some(Ok(Frame::data(chunk))));
                    }
                    Read::Done => {
                        let rem = active.remaining;
                        this.current = None;
                        if rem != 0 {
                            return Poll::Ready(Some(Err(BlobError::NotReadable)));
                        }
                        continue;
                    }
                    Read::Empty => return Poll::Pending,
                }
            }

            let Some(part) = this.parts.get(this.next_index) else {
                return if this.remaining_total == 0 {
                    Poll::Ready(None)
                } else {
                    Poll::Ready(Some(Err(BlobError::NotReadable)))
                };
            };
            this.next_index = this.next_index.saturating_add(1);
            match part {
                UploadBodyPart::Bytes(bytes) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                    this.remaining_total = this.remaining_total.saturating_sub(len);
                    return Poll::Ready(Some(Ok(Frame::data(bytes.clone()))));
                }
                UploadBodyPart::Blob {
                    source,
                    offset,
                    len,
                } => {
                    let mut consumer = match source.open_range(*offset, *len) {
                        Ok(consumer) => consumer,
                        Err(err) => return Poll::Ready(Some(Err(err))),
                    };
                    if *len == 0 {
                        continue;
                    }
                    let waker_slot = Arc::clone(&this.waker);
                    // Register before storing `cx.waker()` in the next loop
                    // iteration so an immediately readable pipe skips a
                    // redundant wake while later arrivals never miss `waker`.
                    *waker_slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    consumer.watch(move || {
                        if let Some(waker) = waker_slot
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .take()
                        {
                            waker.wake();
                        }
                    });
                    this.current = Some(ActivePipe {
                        consumer,
                        remaining: *len,
                    });
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.next_index >= self.parts.len() && self.current.is_none() && self.remaining_total == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining_total)
    }
}

/// Drains `consumer` asynchronously on the caller's tokio runtime, succeeding
/// iff strictly `expected_len` bytes arrive before `Read::Done`.
pub async fn drain_consumer_exact(
    mut consumer: Consumer,
    expected_len: u64,
) -> Result<Bytes, BlobError> {
    let expected = (expected_len <= MAX_DRAIN_BYTES)
        .then(|| usize::try_from(expected_len).ok())
        .flatten()
        .ok_or(BlobError::OutOfMemory)?;
    if expected == 0 {
        return Ok(Bytes::new());
    }
    let notify = Arc::new(Notify::new());
    let wake = Arc::clone(&notify);
    consumer.watch(move || {
        wake.notify_one();
    });
    let mut out = Vec::new();
    let initial = expected.min(BLOB_READ_CHUNK_BYTES);
    out.try_reserve(initial)
        .map_err(|_| BlobError::OutOfMemory)?;
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        match consumer.read(BLOB_READ_CHUNK_BYTES) {
            Read::Data(chunk) => {
                let Some(next_len) = out.len().checked_add(chunk.len()) else {
                    return Err(BlobError::NotReadable);
                };
                if next_len > expected {
                    return Err(BlobError::NotReadable);
                }
                out.try_reserve(chunk.len())
                    .map_err(|_| BlobError::OutOfMemory)?;
                out.extend_from_slice(&chunk);
            }
            Read::Done => {
                return if out.len() == expected {
                    Ok(Bytes::from(out))
                } else {
                    Err(BlobError::NotReadable)
                };
            }
            Read::Empty => notified.await,
        }
    }
}

/// Forwards bytes from `consumer` into `producer` with backpressure, returning
/// `Ok(())` iff strictly `expected_len` bytes arrive before `Read::Done` (or
/// early when `producer`'s peer drops the pipe).
pub async fn relay_consumer_exact(
    mut consumer: Consumer,
    mut producer: Producer,
    expected_len: u64,
) -> Result<(), BlobError> {
    let notify = Arc::new(Notify::new());
    let wake = Arc::clone(&notify);
    consumer.watch(move || {
        wake.notify_one();
    });
    let mut forwarded: u64 = 0;
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        match consumer.read(BLOB_READ_CHUNK_BYTES) {
            Read::Data(chunk) => {
                let Ok(chunk_len) = u64::try_from(chunk.len()) else {
                    return Err(BlobError::NotReadable);
                };
                let Some(next) = forwarded.checked_add(chunk_len) else {
                    return Err(BlobError::NotReadable);
                };
                if next > expected_len {
                    return Err(BlobError::NotReadable);
                }
                if producer.write(chunk).await.is_err() {
                    return Ok(());
                }
                forwarded = next;
            }
            Read::Done => {
                return if forwarded == expected_len {
                    Ok(())
                } else {
                    Err(BlobError::NotReadable)
                };
            }
            Read::Empty => notified.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::pin::Pin;

    use super::*;

    struct ShortSource {
        logical_len: u64,
        actual: Bytes,
    }

    impl BlobSource for ShortSource {
        fn len(&self) -> u64 {
            self.logical_len
        }

        fn open_range(&self, _offset: u64, _len: u64) -> Result<Consumer, BlobError> {
            let (mut producer, consumer) = ipc::data_pipe::create(64);
            if !self.actual.is_empty() {
                let _ = producer.try_write(self.actual.clone());
            }
            drop(producer);
            Ok(consumer)
        }
    }

    #[test]
    fn upload_stream_fails_immediately_on_short_part_before_following_bytes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let source = Arc::new(ShortSource {
            logical_len: 5,
            actual: Bytes::from_static(b"ab"),
        });
        let upload = UploadBody::from_parts(vec![
            UploadBodyPart::Blob {
                source,
                offset: 0,
                len: 5,
            },
            UploadBodyPart::Bytes(Bytes::from_static(b"tail")),
        ])
        .unwrap();
        rt.block_on(async {
            let mut stream = upload.stream();
            let first = poll_fn(|cx| Pin::new(&mut stream).poll_frame(cx))
                .await
                .unwrap()
                .unwrap()
                .into_data()
                .unwrap();
            assert_eq!(&first[..], b"ab");
            let second = poll_fn(|cx| Pin::new(&mut stream).poll_frame(cx))
                .await
                .unwrap();
            assert_eq!(second.err(), Some(BlobError::NotReadable));
        });
    }

    #[test]
    fn relay_and_drain_reject_truncated_pipe_and_accept_exact_length() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let (mut src_tx, src_rx) = ipc::data_pipe::create(32);
            let (dst_tx, _dst_rx) = ipc::data_pipe::create(32);
            src_tx.try_write(Bytes::from_static(b"ab")).unwrap();
            drop(src_tx);
            assert_eq!(
                relay_consumer_exact(src_rx, dst_tx, 5).await,
                Err(BlobError::NotReadable)
            );

            let (mut ok_src_tx, ok_src_rx) = ipc::data_pipe::create(32);
            let (ok_dst_tx, mut ok_dst_rx) = ipc::data_pipe::create(32);
            ok_src_tx.try_write(Bytes::from_static(b"hello")).unwrap();
            drop(ok_src_tx);
            assert_eq!(relay_consumer_exact(ok_src_rx, ok_dst_tx, 5).await, Ok(()));
            assert_eq!(ok_dst_rx.read(16), Read::Data(Bytes::from_static(b"hello")));

            let (mut short_tx, short_rx) = ipc::data_pipe::create(32);
            short_tx.try_write(Bytes::from_static(b"x")).unwrap();
            drop(short_tx);
            assert_eq!(
                drain_consumer_exact(short_rx, 3).await,
                Err(BlobError::NotReadable)
            );
        });
    }
}
