//! A decoded frame: the reference to its memory, which FFmpeg counts, and the
//! checks that what the frame says of that memory is true.

use std::ffi::c_int;
use std::ops::Range;
use std::ptr::NonNull;

use crate::error::Error;
use crate::ffi;

/// An `AVFrame` of our own. It holds a reference to each buffer its data is
/// in, so the data stays when the decoder is gone.
pub(crate) struct RawFrame(NonNull<ffi::AVFrame>);

// SAFETY: a frame belongs to no thread. What it shares with the decoder is its
// buffers, whose references FFmpeg counts atomically and whose bytes neither
// side writes once the frame is out.
unsafe impl Send for RawFrame {}
// SAFETY: `&RawFrame` only reads, and nothing writes (above).
unsafe impl Sync for RawFrame {}

impl RawFrame {
    /// One with no data yet.
    pub fn new() -> Result<Self, Error> {
        // SAFETY: it takes nothing; null is checked.
        let frame = unsafe { ffi::av_frame_alloc() };
        NonNull::new(frame).map(Self).ok_or(Error::OutOfMemory)
    }

    pub fn as_ptr(&self) -> *mut ffi::AVFrame {
        self.0.as_ptr()
    }

    pub fn fields(&self) -> &ffi::AVFrame {
        // SAFETY: allocated by `new` and freed by `drop` only; the struct
        // itself (not the data it points to) is ours alone, and is written
        // only through `as_ptr`, before the frame is given out.
        unsafe { self.0.as_ref() }
    }

    /// Where `rows` rows of `row` bytes start, the first at `data` and each
    /// `stride` bytes after the last: `None` unless every byte of them is in
    /// one of this frame's buffers. No decoder here gives a picture stored
    /// upside down (a negative stride), so that is `None` too.
    pub fn rows(&self, data: *mut u8, stride: c_int, row: usize, rows: usize) -> Option<Rows> {
        // SAFETY: a buffer of the frame's is null or a reference it holds.
        let mut buffers = self.fields().buf.iter().map(|at| unsafe { at.as_ref() });
        buffers.find_map(|buffer| rows_in(buffer, data, stride, row, rows))
    }
}

/// The rows that [`RawFrame::rows`] says, if they are all in `buffer`, which their frame
/// holds.
pub(crate) fn rows_in(
    buffer: Option<&ffi::AVBufferRef>,
    data: *mut u8,
    stride: c_int,
    row: usize,
    rows: usize,
) -> Option<Rows> {
    let buffer = buffer?;
    let stride = usize::try_from(stride).ok()?;
    let data = NonNull::new(data)?;
    let start = buffer.data.addr();
    let end = start.checked_add(buffer.size)?;
    within(start..end, data.addr().get(), stride, row, rows).then_some(Rows {
        data,
        stride,
        row,
        rows,
    })
}

impl Drop for RawFrame {
    fn drop(&mut self) {
        let mut frame = self.0.as_ptr();
        // SAFETY: allocated by `new`, and not used after this.
        unsafe { ffi::av_frame_free(&mut frame) };
    }
}

/// Whether `rows` rows of `row` bytes, the first at `data` and each `stride`
/// bytes after the last, are all in `buffer` and none in another.
fn within(buffer: Range<usize>, data: usize, stride: usize, row: usize, rows: usize) -> bool {
    let end = rows
        .checked_sub(1)
        .and_then(|before_last| before_last.checked_mul(stride))
        .and_then(|last| data.checked_add(last)?.checked_add(row));
    (stride >= row || rows == 1) && data >= buffer.start && end.is_some_and(|end| end <= buffer.end)
}

/// Rows of bytes in a frame's memory, which `rows_in` checked are
/// there. Whoever keeps it keeps the frame.
#[derive(Clone, Copy)]
pub(crate) struct Rows {
    data: NonNull<u8>,
    stride: usize,
    /// Bytes in each.
    row: usize,
    rows: usize,
}

// SAFETY: what it points to is the frame's, which is `Send` and `Sync`.
unsafe impl Send for Rows {}
// SAFETY: as above.
unsafe impl Sync for Rows {}

impl Rows {
    /// Where the first of them is.
    pub fn start(&self) -> NonNull<u8> {
        self.data
    }

    pub fn width(&self) -> usize {
        self.row
    }

    pub fn count(&self) -> usize {
        self.rows
    }

    /// The row `at`, `None` past the last.
    ///
    /// # Safety
    ///
    /// The frame these are of must live for `'a`.
    pub unsafe fn get<'a>(&self, at: usize) -> Option<&'a [u8]> {
        if at >= self.rows {
            return None;
        }
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "at < rows, whose last row's offset `within` computed without overflow"
        )]
        let offset = at * self.stride;
        // SAFETY: `rows_in` found every row in one buffer that the
        // frame holds, which lives for `'a`. FFmpeg wrote all of it (its
        // pools' memory is written as it is allocated) and writes none of it
        // now that the frame is out.
        Some(unsafe { std::slice::from_raw_parts(self.data.as_ptr().add(offset), self.row) })
    }
}

/// A frame made by hand, for what no stream makes FFmpeg give: `len` bytes of
/// memory, each its place in it, and what `set` says of them.
#[cfg(test)]
pub(crate) fn made(len: usize, set: impl FnOnce(&mut ffi::AVFrame, *mut u8)) -> RawFrame {
    let frame = RawFrame::new().unwrap();
    // SAFETY: both are ours. The packet's buffer becomes the frame's, and is
    // let go of once, by it.
    unsafe {
        let mut packet = ffi::av_packet_alloc();
        assert!(!packet.is_null());
        assert!(ffi::av_new_packet(packet, len.try_into().unwrap()) == 0);
        let data = (*packet).data;
        for at in 0..len {
            data.add(at).write(at as u8);
        }
        let fields = &mut *frame.as_ptr();
        // Not the first: a frame's planes may be in several.
        fields.buf[1] = std::mem::replace(&mut (*packet).buf, std::ptr::null_mut());
        // Without what a packet has after its data.
        (*fields.buf[1]).size = len;
        ffi::av_packet_free(&mut packet);
        set(fields, data);
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::within;

    #[test]
    fn rows_are_within_a_buffer_or_refused() {
        let buffer = 1000..1100;
        // Four rows of 20 bytes, 25 apart: 1000 to 1095.
        assert!(within(buffer.clone(), 1000, 25, 20, 4));
        assert!(within(buffer.clone(), 1005, 25, 20, 4));
        assert!(
            !within(buffer.clone(), 1006, 25, 20, 4),
            "a byte past the end"
        );
        assert!(
            !within(buffer.clone(), 999, 25, 20, 4),
            "a byte before the start"
        );
        // Rows that overlap.
        assert!(within(buffer.clone(), 1000, 20, 20, 4));
        assert!(!within(buffer.clone(), 1000, 19, 20, 4));
        assert!(
            within(buffer.clone(), 1000, 0, 20, 1),
            "one row has no next"
        );
        // No rows, and sizes no memory has.
        assert!(!within(buffer.clone(), 1000, 25, 20, 0));
        assert!(!within(buffer.clone(), 1000, usize::MAX, 20, 2));
        assert!(!within(buffer.clone(), 1000, usize::MAX / 2 + 1, 20, 3));
        assert!(!within(buffer.clone(), 1000, 25, 20, usize::MAX));
        assert!(!within(buffer, 1000, 25, usize::MAX, 1));
    }
}
