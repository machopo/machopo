//! Item range slicing and asynchronous streaming onto `ipc::data_pipe`.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use ipc::data_pipe::Producer;
use protocol::blob::BlobError;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

use crate::{ActiveTaskGuard, BlobItem};

/// Copies item descriptors spanning `offset..offset + len` from `source` into
/// `out`, enforcing `max_items` and accumulating total `Bytes` slice bytes into
/// `memory_bytes`.
pub(crate) fn slice_items(
    source: &[BlobItem],
    offset: u64,
    len: u64,
    max_items: usize,
    out: &mut Vec<BlobItem>,
    memory_bytes: &mut u64,
) -> Result<(), BlobError> {
    if len == 0 {
        return Ok(());
    }
    let mut remaining_skip = offset;
    let mut remaining_take = len;
    for item in source {
        let item_len = item.len();
        if remaining_skip >= item_len {
            remaining_skip = remaining_skip.saturating_sub(item_len);
            continue;
        }
        let available = item_len.saturating_sub(remaining_skip);
        let take = available.min(remaining_take);
        if take == 0 {
            continue;
        }
        if out.len() >= max_items {
            return Err(BlobError::TooManyItems);
        }
        match item {
            BlobItem::Bytes(data) => {
                let end_u64 = remaining_skip
                    .checked_add(take)
                    .ok_or(BlobError::SizeOverflow)?;
                let start = usize::try_from(remaining_skip).map_err(|_| BlobError::SizeOverflow)?;
                let end = usize::try_from(end_u64).map_err(|_| BlobError::SizeOverflow)?;
                *memory_bytes = memory_bytes
                    .checked_add(take)
                    .ok_or(BlobError::SizeOverflow)?;
                out.push(BlobItem::Bytes(data.slice(start..end)));
            }
            BlobItem::File {
                path,
                offset: file_offset,
                len: _,
                expected_file_size,
                lease,
            } => {
                let new_offset = file_offset
                    .checked_add(remaining_skip)
                    .ok_or(BlobError::SizeOverflow)?;
                if new_offset.checked_add(take).is_none() {
                    return Err(BlobError::SizeOverflow);
                }
                out.push(BlobItem::File {
                    path: path.clone(),
                    offset: new_offset,
                    len: take,
                    expected_file_size: *expected_file_size,
                    lease: lease.clone(),
                });
            }
            BlobItem::Reader {
                reader,
                offset: reader_offset,
                len: _,
                lease,
            } => {
                let new_offset = reader_offset
                    .checked_add(remaining_skip)
                    .ok_or(BlobError::SizeOverflow)?;
                if new_offset.checked_add(take).is_none() {
                    return Err(BlobError::SizeOverflow);
                }
                out.push(BlobItem::Reader {
                    reader: Arc::clone(reader),
                    offset: new_offset,
                    len: take,
                    lease: lease.clone(),
                });
            }
        }
        remaining_skip = 0;
        remaining_take = remaining_take.saturating_sub(take);
        if remaining_take == 0 {
            break;
        }
    }
    if remaining_take != 0 {
        return Err(BlobError::OutOfRange);
    }
    Ok(())
}

/// Streams pre-sliced `items` sequentially into `producer` in chunks of at most
/// `chunk_bytes`. On cancellation, consumer drop, or any file I/O / expected
/// length failure, returns early so `producer` drops short of `expected_len`.
///
/// Keeps `guard` in the outer future frame wrapping [`pump_items_inner`] so any
/// open `File` handle drops strictly before the final [`ActiveTaskGuard`]
/// releases its `BlobLease` and signals `closed_by(deadline)`.
pub(crate) async fn pump_items(
    guard: Arc<ActiveTaskGuard>,
    items: Vec<BlobItem>,
    producer: Producer,
    runtime: Handle,
    file_semaphore: Arc<Semaphore>,
    chunk_bytes: usize,
    cancelled: Arc<AtomicBool>,
) {
    let inner_guard = Arc::clone(&guard);
    pump_items_inner(
        items,
        producer,
        runtime,
        file_semaphore,
        chunk_bytes,
        cancelled,
        inner_guard,
    )
    .await;
    drop(guard);
}

async fn pump_items_inner(
    items: Vec<BlobItem>,
    mut producer: Producer,
    runtime: Handle,
    file_semaphore: Arc<Semaphore>,
    chunk_bytes: usize,
    cancelled: Arc<AtomicBool>,
    guard: Arc<ActiveTaskGuard>,
) {
    let chunk_limit_u64 = u64::try_from(chunk_bytes).unwrap_or(u64::MAX);
    for item in items {
        match item {
            BlobItem::Bytes(mut data) => {
                while !data.is_empty() {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    let take = data.len().min(chunk_bytes);
                    let chunk = data.split_to(take);
                    if producer.write(chunk).await.is_err() {
                        return;
                    }
                }
            }
            BlobItem::File {
                path,
                offset,
                mut len,
                expected_file_size,
                lease: _lease,
            } => {
                let mut open_file: Option<File> = None;
                while len > 0 {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(permit) = file_semaphore.acquire().await else {
                        return;
                    };
                    let to_read = usize::try_from(len.min(chunk_limit_u64)).unwrap_or(chunk_bytes);
                    let bg_path = path.clone();
                    let bg_cancelled = Arc::clone(&cancelled);
                    let bg_guard = Arc::clone(&guard);
                    let file_in = open_file.take();
                    let remaining = len;
                    let result = runtime
                        .spawn_blocking(move || {
                            let out = read_file_chunk(
                                file_in,
                                bg_path,
                                offset,
                                remaining,
                                to_read,
                                expected_file_size,
                                &bg_cancelled,
                            );
                            // Tuple fields drop left-to-right, so even if the `JoinHandle` was
                            // aborted before collecting the result, any returned `File` closes
                            // strictly before `bg_guard` releases the lease and wakes `closed_by`.
                            (out, bg_guard)
                        })
                        .await;
                    // Release the concurrency slot before awaiting consumer backpressure so a
                    // stalled pipe reader cannot starve disk reads for other streams.
                    drop(permit);
                    let Ok((Some((file_out, chunk)), _bg_guard)) = result else {
                        return;
                    };
                    let Ok(read_len) = u64::try_from(chunk.len()) else {
                        return;
                    };
                    let Some(next_len) = len.checked_sub(read_len) else {
                        return;
                    };
                    open_file = Some(file_out);
                    len = next_len;
                    if producer.write(chunk).await.is_err() {
                        return;
                    }
                }
            }
            BlobItem::Reader {
                reader,
                mut offset,
                mut len,
                lease: _lease,
            } => {
                while len > 0 {
                    if cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(permit) = file_semaphore.acquire().await else {
                        return;
                    };
                    let to_read = usize::try_from(len.min(chunk_limit_u64)).unwrap_or(chunk_bytes);
                    let bg_reader = Arc::clone(&reader);
                    let bg_cancelled = Arc::clone(&cancelled);
                    let bg_guard = Arc::clone(&guard);
                    let result = runtime
                        .spawn_blocking(move || {
                            let out = read_reader_chunk(
                                bg_reader.as_ref(),
                                offset,
                                to_read,
                                &bg_cancelled,
                            );
                            // Release the reader clone before the tuple drops `bg_guard` so
                            // `closed_by(deadline)` never returns while `read_at` state lives.
                            drop(bg_reader);
                            (out, bg_guard)
                        })
                        .await;
                    drop(permit);
                    let Ok((Some(chunk), _bg_guard)) = result else {
                        return;
                    };
                    let Ok(read_len) = u64::try_from(chunk.len()) else {
                        return;
                    };
                    let (Some(next_offset), Some(next_len)) =
                        (offset.checked_add(read_len), len.checked_sub(read_len))
                    else {
                        return;
                    };
                    offset = next_offset;
                    len = next_len;
                    if producer.write(chunk).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
    drop(guard);
}

fn read_reader_chunk(
    reader: &dyn crate::BlobChunkReader,
    offset: u64,
    to_read: usize,
    cancelled: &AtomicBool,
) -> Option<Bytes> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let mut buf = vec![0_u8; to_read];
    let filled = reader.read_at(offset, &mut buf).ok()?;
    if filled == 0 || filled > to_read {
        return None;
    }
    buf.truncate(filled);
    Some(Bytes::from(buf))
}

fn read_file_chunk(
    open_file: Option<File>,
    path: PathBuf,
    initial_offset: u64,
    remaining_len: u64,
    to_read: usize,
    expected_file_size: Option<u64>,
    cancelled: &AtomicBool,
) -> Option<(File, Bytes)> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let mut file = match open_file {
        Some(file) => file,
        None => {
            let mut opened = File::open(&path).ok()?;
            if !file_size_matches(&opened, expected_file_size) {
                return None;
            }
            opened.seek(SeekFrom::Start(initial_offset)).ok()?;
            opened
        }
    };
    let mut buf = vec![0_u8; to_read];
    let filled = loop {
        match file.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => break n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    };
    buf.truncate(filled);
    let filled_u64 = u64::try_from(filled).ok()?;
    if filled_u64 > remaining_len {
        return None;
    }
    if filled_u64 == remaining_len && !file_size_matches(&file, expected_file_size) {
        return None;
    }
    Some((file, Bytes::from(buf)))
}

fn file_size_matches(file: &File, expected_file_size: Option<u64>) -> bool {
    let Some(expected) = expected_file_size else {
        return true;
    };
    file.metadata()
        .ok()
        .is_some_and(|meta| meta.len() == expected)
}
