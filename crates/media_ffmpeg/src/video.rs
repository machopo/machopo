//! H.264 and VP9.

use std::ffi::c_int;
use std::marker::PhantomData;

use base::numerics::saturated_cast;

use crate::context::{self, Context};
use crate::error::Error;
use crate::ffi;
use crate::frame::{RawFrame, Rows};
use crate::memory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    /// Extradata: MP4's `avcC`, with packets as MP4 has them; or none, with
    /// packets of start codes (Annex B).
    H264,
    /// No extradata.
    Vp9,
}

impl VideoCodec {
    pub(crate) fn id(self) -> ffi::AVCodecID::Type {
        match self {
            Self::H264 => ffi::AVCodecID::AV_CODEC_ID_H264,
            Self::Vp9 => ffi::AVCodecID::AV_CODEC_ID_VP9,
        }
    }

    /// Whether this FFmpeg decodes it: without, a [`VideoDecoder`] of it is
    /// [`Error::Unsupported`].
    pub fn has_decoder(self) -> bool {
        context::has_decoder(self.id())
    }
}

/// How large a picture may be: a stream says its size, and memory for several
/// pictures of it is allocated before any is decoded.
#[derive(Clone, Copy, Debug)]
pub struct VideoLimits {
    /// Of a side.
    pub max_side: u32,
    /// Of a whole picture, its width rounded up to 64 pixels. Checked before
    /// memory is allocated for one.
    pub max_pixels: u32,
}

impl VideoLimits {
    /// Whether the pictures are larger that `context`'s stream says it has.
    pub(crate) fn are_passed_by(&self, context: &Context) -> bool {
        let (width, height) = context.picture_size();
        let (width, height) = (width.unsigned_abs(), height.unsigned_abs());
        let pixels = u64::from(width.next_multiple_of(64)).saturating_mul(height.into());
        width.max(height) > self.max_side || pixels > u64::from(self.max_pixels)
    }
}

/// More threads than this gain nothing, and each holds a picture more.
pub(crate) const MAX_THREADS: u32 = 16;

pub struct VideoDecoder {
    context: Context,
    limits: VideoLimits,
}

impl VideoDecoder {
    /// `threads` is how many decode at once, from 1 to 16 (out of it, the
    /// nearest): each more than one may put the pictures off by a packet.
    pub fn new(
        codec: VideoCodec,
        extradata: &[u8],
        limits: VideoLimits,
        threads: u32,
    ) -> Result<Self, Error> {
        memory::give_large_blocks_back();
        let context = Context::new(codec.id(), extradata, |context| {
            context.thread_count = threads.clamp(1, MAX_THREADS).cast_signed();
            context.max_pixels = limits.max_pixels.into();
        })?;
        Ok(Self { context, limits })
    }

    /// Gives the decoder a packet: one picture, as the container has it.
    /// `timestamp` comes back with the picture, in whatever unit it is.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.context
            .send(packet, timestamp)
            .map_err(|error| self.refused(error))
    }

    /// The next picture in the order they are shown, `None` when it takes
    /// another packet to give one. After a `send`, until it gives `None`.
    pub fn receive(&mut self) -> Result<Option<VideoFrame>, Error> {
        let frame = self
            .context
            .receive()
            .map_err(|error| self.refused(error))?;
        frame
            .map(|frame| VideoFrame::new(frame, self.limits.max_side))
            .transpose()
    }

    /// `error`, or that the pictures are over the limits: H.264's decoder
    /// only says such data is broken.
    fn refused(&self, error: Error) -> Error {
        if error == Error::InvalidData && self.limits.are_passed_by(&self.context) {
            Error::Unsupported
        } else {
            error
        }
    }

    /// Says there are no more packets: `receive` gives the pictures the
    /// decoder still holds.
    pub fn finish(&mut self) {
        self.context.finish();
    }

    /// Forgets every packet sent, for a seek: the next is a key frame's.
    pub fn flush(&mut self) {
        self.context.flush();
    }
}

pub(crate) fn positive(number: c_int) -> Option<u32> {
    u32::try_from(number).ok().filter(|number| *number > 0)
}

/// A decoded picture, 8 bits of 4:2:0. It may be kept for as long as it
/// takes, on any thread, but its memory is the decoder's: one that is kept is
/// one more the decoder allocates.
pub struct VideoFrame {
    /// Read through `rows` and by its fields; holds the memory.
    frame: RawFrame,
    rows: [Rows; 3],
    width: u32,
    height: u32,
}

impl VideoFrame {
    fn new(frame: RawFrame, max_side: u32) -> Result<Self, Error> {
        let fields = frame.fields();
        let (Some(width), Some(height)) = (positive(fields.width), positive(fields.height)) else {
            return Err(Error::InvalidData);
        };
        if width > max_side || height > max_side {
            return Err(Error::Unsupported);
        }
        // The second is what H.264 calls the first when its colors are the
        // full range's.
        if !matches!(
            fields.format,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P
        ) {
            return Err(Error::Unsupported);
        }
        let plane = |at: usize| {
            let side = |side: u32| if at == 0 { side } else { side.div_ceil(2) } as usize;
            let (data, stride) = (*fields.data.get(at)?, *fields.linesize.get(at)?);
            frame.rows(data, stride, side(width), side(height))
        };
        let (Some(y), Some(u), Some(v)) = (plane(0), plane(1), plane(2)) else {
            return Err(Error::InvalidData);
        };
        Ok(Self {
            rows: [y, u, v],
            width,
            height,
            frame,
        })
    }

    /// In pixels, without what the stream says to crop.
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// How wide a pixel is, and how high, if the stream says so.
    pub fn pixel_aspect(&self) -> Option<(u32, u32)> {
        pixel_aspect_of(self.frame.fields())
    }

    /// Its packet's.
    pub fn timestamp(&self) -> i64 {
        self.frame.fields().pts
    }

    pub fn y(&self) -> VideoPlane<'_> {
        self.plane(0)
    }

    pub fn u(&self) -> VideoPlane<'_> {
        self.plane(1)
    }

    pub fn v(&self) -> VideoPlane<'_> {
        self.plane(2)
    }

    fn plane(&self, at: usize) -> VideoPlane<'_> {
        // SAFETY: the rows are of `frame`, which is there as long as `self` is borrowed.
        unsafe { VideoPlane::of(self.rows[at]) }
    }

    /// What the stream says its colors are.
    pub fn color_space(&self) -> ColorSpace {
        ColorSpace::of(self.frame.fields())
    }
}

/// How wide a pixel is of a picture, and how high, if its stream says so.
pub(crate) fn pixel_aspect_of(fields: &ffi::AVFrame) -> Option<(u32, u32)> {
    let ratio = fields.sample_aspect_ratio;
    positive(ratio.num).zip(positive(ratio.den))
}

/// A plane of a picture: a byte for each pixel, or for each two by two of
/// them in the color planes (whose sides are rounded up).
#[derive(Clone, Copy)]
pub struct VideoPlane<'a> {
    rows: Rows,
    _frame: PhantomData<&'a ()>,
}

impl<'a> VideoPlane<'a> {
    /// # Safety
    ///
    /// The frame that `rows` are of must live for `'a`.
    pub(crate) unsafe fn of(rows: Rows) -> Self {
        Self {
            rows,
            _frame: PhantomData,
        }
    }

    /// Bytes in a row.
    pub fn width(&self) -> usize {
        self.rows.width()
    }

    /// How many rows.
    pub fn height(&self) -> usize {
        self.rows.count()
    }

    /// The row `at` from the top, `None` past the last.
    pub fn row(&self, at: usize) -> Option<&'a [u8]> {
        // SAFETY: whoever made it said that the frame lives for `'a`.
        unsafe { self.rows.get(at) }
    }

    /// The rows from the top.
    pub fn rows(self) -> impl Iterator<Item = &'a [u8]> {
        (0..self.height()).filter_map(move |at| self.row(at))
    }
}

/// How a picture's numbers are colors: the code points of ITU-T H.273, where
/// 2 is "the stream doesn't say".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorSpace {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
    /// Whether black is 0 and white 255, not 16 and 235.
    pub full_range: bool,
}

impl ColorSpace {
    pub(crate) fn of(fields: &ffi::AVFrame) -> Self {
        Self {
            primaries: saturated_cast(fields.color_primaries),
            transfer: saturated_cast(fields.color_trc),
            matrix: saturated_cast(fields.colorspace),
            full_range: fields.color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::made;

    /// 3 by 3 pixels, rows 4 bytes apart: 12 bytes of luma, then 8 for each
    /// color of 2 by 2.
    fn small(set: impl FnOnce(&mut ffi::AVFrame)) -> Result<VideoFrame, Error> {
        let frame = made(28, |frame, data| {
            frame.format = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P;
            (frame.width, frame.height) = (3, 3);
            for (at, offset) in [0, 12, 20].into_iter().enumerate() {
                frame.data[at] = data.wrapping_add(offset);
                frame.linesize[at] = 4;
            }
            set(frame);
        });
        VideoFrame::new(frame, 8)
    }

    fn rows(plane: VideoPlane<'_>) -> Vec<&[u8]> {
        plane.rows().collect()
    }

    #[test]
    fn rows_are_where_the_strides_say() {
        let frame = small(|_| {}).unwrap();
        assert_eq!(rows(frame.y()), [[0, 1, 2], [4, 5, 6], [8, 9, 10]]);
        assert_eq!(rows(frame.u()), [[12, 13], [16, 17]]);
        assert_eq!(rows(frame.v()), [[20, 21], [24, 25]]);
    }

    /// Its rows would be in the memory, but that is not what a decoder gives.
    #[test]
    fn a_picture_upside_down_is_refused() {
        for (at, last) in [8, 4, 4].into_iter().enumerate() {
            let refused = small(|frame| {
                frame.data[at] = frame.data[at].wrapping_add(last);
                frame.linesize[at] = -4;
            });
            assert_eq!(refused.err(), Some(Error::InvalidData), "plane {at}");
        }
    }

    #[test]
    fn a_plane_outside_its_memory_is_refused() {
        let error = |set: fn(&mut ffi::AVFrame)| small(set).err();
        for at in 0..3 {
            let refused = small(|frame| frame.data[at] = std::ptr::null_mut());
            assert_eq!(refused.err(), Some(Error::InvalidData), "plane {at}");
        }
        // The last row of the last plane ends two bytes before the memory.
        assert_eq!(
            error(|frame| frame.data[2] = frame.data[2].wrapping_add(2)),
            None
        );
        let past = error(|frame| frame.data[2] = frame.data[2].wrapping_add(3));
        assert_eq!(past, Some(Error::InvalidData));
        assert_eq!(
            error(|frame| frame.linesize[0] = 13),
            Some(Error::InvalidData)
        );
        assert_eq!(
            error(|frame| frame.linesize[0] = 2),
            Some(Error::InvalidData)
        );
        // Odd sizes have a row and a column of color more than half of them.
        assert_eq!(error(|frame| frame.height = 5), Some(Error::InvalidData));
    }

    #[test]
    fn a_size_or_format_we_do_not_show_is_refused() {
        let error = |set: fn(&mut ffi::AVFrame)| small(set).err();
        for size in [0, -3, i32::MIN] {
            assert_eq!(
                small(|frame| frame.width = size).err(),
                Some(Error::InvalidData)
            );
            assert_eq!(
                small(|frame| frame.height = size).err(),
                Some(Error::InvalidData)
            );
        }
        assert_eq!(error(|frame| frame.width = 9), Some(Error::Unsupported));
        assert_eq!(error(|frame| frame.height = 9), Some(Error::Unsupported));
        let format = error(|frame| frame.format = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P + 1);
        assert_eq!(format, Some(Error::Unsupported));
    }

    #[test]
    fn a_pixel_is_as_wide_and_high_as_is_said() {
        let aspect = |num, den| {
            let frame = small(|frame| frame.sample_aspect_ratio = ffi::AVRational { num, den });
            frame.unwrap().pixel_aspect()
        };
        assert_eq!(aspect(16, 15), Some((16, 15)));
        assert_eq!(aspect(1, i32::MAX), Some((1, i32::MAX as u32)));
        for (num, den) in [(0, 1), (1, 0), (-1, 1), (1, i32::MIN), (-4, -3)] {
            assert_eq!(aspect(num, den), None, "{num}:{den}");
        }
    }

    #[test]
    fn colors_no_byte_holds_are_the_last() {
        let frame = small(|frame| {
            frame.color_primaries = 300;
            frame.color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
        });
        let space = frame.unwrap().color_space();
        assert_eq!((space.primaries, space.full_range), (255, true));
    }
}
