//! ID3v2 tags: titles and pictures at a file's start.

use crate::ReadError;
use crate::bytes::Bytes;

const HEADER: usize = 10;

/// Where the file goes on after the tags at its start. Nothing here has a use
/// for them, so nothing is to go wrong in them either.
pub(crate) fn skip(bytes: &mut Bytes) -> Result<u64, ReadError> {
    let mut start = 0_u64;
    while let Some(len) = bytes.at(start, HEADER)?.first_chunk().and_then(tag_len) {
        let end = start.saturating_add(len);
        // One after the other: what comes after it does, too.
        while start < end {
            let left = usize::try_from(end.saturating_sub(start)).unwrap_or(usize::MAX);
            let count = bytes.at(start, left.min(16 * 1024))?.len();
            if count == 0 {
                return Ok(start);
            }
            start = start.saturating_add(count as u64);
        }
    }
    Ok(start)
}

/// How long the tag that starts with `head` is, if it is one.
fn tag_len(head: &[u8; HEADER]) -> Option<u64> {
    let [b'I', b'D', b'3', major, minor, flags, size @ ..] = *head else {
        return None;
    };
    // The bytes that no tag has there.
    if major == 0xff || minor == 0xff || size.iter().any(|byte| *byte >= 0x80) {
        return None;
    }
    let size = size
        .iter()
        .fold(0_u64, |size, byte| size << 7 | u64::from(*byte));
    let footer = if flags & 0x10 != 0 { HEADER } else { 0 };
    Some(size.saturating_add((HEADER as u64).saturating_add(footer as u64)))
}
