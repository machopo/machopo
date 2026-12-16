//! Narrow browser-injected interface for reading immutable Blob slices inside
//! `net` without coupling `net` to `blob_storage` (analogous to Chromium's
//! `network::mojom::DataPipeGetter` boundary).

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use ipc::data_pipe::{Consumer, Read};
use protocol::blob::{BLOB_READ_CHUNK_BYTES, BlobError};
use tokio::sync::Notify;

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

/// Bytes a renderer keeps for its upload, which each attempt pulls again
/// (Chromium's `DataPipeGetter`, there the browser's): a read opens a pipe
/// the renderer writes. A pull the renderer has no room for now, or whose
/// channel is over, is a read that fails, as is one it ends short.
impl BlobSource for ipc::getter::Getter {
    fn len(&self) -> u64 {
        ipc::getter::Getter::len(self)
    }

    fn open_range(&self, offset: u64, len: u64) -> Result<Consumer, BlobError> {
        self.read(offset, len).map_err(|error| match error {
            ipc::getter::ReadError::OutOfRange => BlobError::OutOfRange,
            ipc::getter::ReadError::Refused => BlobError::NotReadable,
        })
    }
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

    /// Its bytes, when it is one run of bytes at hand that isn't empty.
    pub(crate) fn single_bytes(&self) -> Option<&Bytes> {
        match &*self.parts {
            [UploadBodyPart::Bytes(bytes)] if !bytes.is_empty() => Some(bytes),
            _ => None,
        }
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

/// A blob's bytes read from its storage's pipe, a piece at a time: a
/// `blob:` URL's body, which is to be `len` long, no more and no less.
pub(crate) struct BlobSourceBody {
    consumer: Consumer,
    readable: Arc<Notify>,
    /// The blob's length, all of it.
    len: u64,
    remaining: u64,
}

impl BlobSourceBody {
    pub(crate) fn new(mut consumer: Consumer, len: u64) -> Self {
        let readable = Arc::new(Notify::new());
        let wake = Arc::clone(&readable);
        consumer.watch(move || wake.notify_one());
        Self {
            consumer,
            readable,
            len,
            remaining: len,
        }
    }

    /// The blob's length: all it gives, whatever was read of it.
    pub(crate) const fn total_len(&self) -> u64 {
        self.len
    }

    /// The next piece; `None` once all of it came. Unreadable if the blob's
    /// storage gives more than its length, or ends short of it.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, BlobError> {
        loop {
            // Enabled before the read: a piece that comes after it wakes
            // the wait below.
            let readable = self.readable.notified();
            tokio::pin!(readable);
            readable.as_mut().enable();
            match self.consumer.read(BLOB_READ_CHUNK_BYTES) {
                Read::Data(piece) => {
                    self.remaining = u64::try_from(piece.len())
                        .ok()
                        .and_then(|len| self.remaining.checked_sub(len))
                        .ok_or(BlobError::NotReadable)?;
                    return Ok(Some(piece));
                }
                Read::Done if self.remaining == 0 => return Ok(None),
                Read::Done => return Err(BlobError::NotReadable),
                Read::Empty => readable.await,
            }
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

    /// `data` from a blob's storage, which says it is `len` long.
    fn body(data: &'static [u8], len: u64) -> BlobSourceBody {
        let (mut producer, consumer) = ipc::data_pipe::create(64);
        if !data.is_empty() {
            producer.try_write(Bytes::from_static(data)).unwrap();
        }
        BlobSourceBody::new(consumer, len)
    }

    /// What `body` gives up to its end, and how it ended.
    async fn read(mut body: BlobSourceBody) -> (Vec<u8>, Result<(), BlobError>) {
        let mut read = Vec::new();
        loop {
            match body.next().await {
                Ok(Some(piece)) => read.extend_from_slice(&piece),
                Ok(None) => return (read, Ok(())),
                Err(err) => return (read, Err(err)),
            }
        }
    }

    #[test]
    fn a_blobs_body_is_its_length_no_more_and_no_less() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            assert_eq!(read(body(b"hello", 5)).await, (b"hello".to_vec(), Ok(())));
            assert_eq!(read(body(b"", 0)).await, (Vec::new(), Ok(())));
            assert_eq!(
                read(body(b"ab", 5)).await,
                (b"ab".to_vec(), Err(BlobError::NotReadable))
            );
            assert_eq!(
                read(body(b"hello", 3)).await,
                (Vec::new(), Err(BlobError::NotReadable))
            );
        });
    }

    #[test]
    fn a_blobs_body_waits_for_its_storage() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let (mut producer, consumer) = ipc::data_pipe::create(64);
            let reading = tokio::spawn(read(BlobSourceBody::new(consumer, 4)));
            tokio::task::yield_now().await;
            producer.try_write(Bytes::from_static(b"ab")).unwrap();
            tokio::task::yield_now().await;
            producer.try_write(Bytes::from_static(b"cd")).unwrap();
            drop(producer);
            // A body not woken as its storage writes waits for good.
            let read = tokio::time::timeout(std::time::Duration::from_secs(10), reading)
                .await
                .expect("woken as it comes");
            assert_eq!(read.unwrap(), (b"abcd".to_vec(), Ok(())));
        });
    }
}
