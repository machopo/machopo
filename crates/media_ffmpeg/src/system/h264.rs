//! H.264 that the system's FFmpeg decodes, on the CPU.

use super::decoder::{Context, Frame};
use super::library::library;
use crate::error::Error;
use crate::ffi;
use crate::frame::Rows;
use crate::memory;
use crate::video::{MAX_THREADS, VideoLimits, VideoPlane, positive};

/// Decodes H.264 by the system's FFmpeg. Which decoder that has isn't always its own:
/// others say nothing of what a picture looks like but how large it is, and may not say
/// what they can't decode. So whoever has the stream reads that itself.
pub struct SystemH264Decoder {
    context: Context,
    max_side: u32,
}

impl SystemH264Decoder {
    /// Whether the system has one.
    pub fn is_there() -> bool {
        library().is_some_and(|library| library.has_h264())
    }

    /// Whether it decodes pictures whose even and odd rows are coded apart, too.
    pub fn takes_fields() -> bool {
        library().is_some_and(|library| library.has_own_h264())
    }

    /// `threads` is how many decode at once, from 1 to 16 (out of it, the nearest): each
    /// more than one may put the pictures off by a packet.
    pub fn new(limits: VideoLimits, threads: u32) -> Result<Self, Error> {
        let library = library().ok_or(Error::Unsupported)?;
        let name = library.h264().ok_or(Error::Unsupported)?;
        memory::give_large_blocks_back();
        let context = Context::new(library.functions, name, &[], |options| {
            options.set(c"threads", threads.clamp(1, MAX_THREADS).into())?;
            options.set(c"max_pixels", limits.max_pixels.into())
        })?;
        Ok(Self {
            context,
            max_side: limits.max_side,
        })
    }

    /// Gives the decoder a packet: one picture, each of its units after a start code
    /// (Annex B), and before the first the sets that it is decoded by. `number` comes back
    /// with the picture.
    ///
    /// Pictures of another size than those before take another decoder, once this one has
    /// [finished](Self::finish): some lose those that they held back by then.
    pub fn send(&mut self, packet: &[u8], number: i64) -> Result<(), Error> {
        self.context.send(packet, number)
    }

    /// The next picture in the order they are shown, `None` when it takes another packet
    /// to give one. After a `send`, until it gives `None`.
    pub fn receive(&mut self) -> Result<Option<SystemVideoFrame>, Error> {
        let frame = self.context.receive()?;
        frame
            .map(|frame| SystemVideoFrame::new(frame, self.max_side))
            .transpose()
    }

    /// Says there are no more packets: `receive` gives the pictures the decoder still
    /// holds. There is no going on after that, nor elsewhere in the stream: OpenH264's
    /// keeps what it had, in some versions. That takes another decoder.
    pub fn finish(&mut self) {
        self.context.finish();
    }
}

/// A decoded picture, 8 bits of 4:2:0. It may be kept for as long as it takes, on any
/// thread, but its memory is the decoder's: one that is kept is one more the decoder
/// allocates.
pub struct SystemVideoFrame {
    /// Holds what `rows` are of.
    frame: Frame,
    rows: [Rows; 3],
    width: u32,
    height: u32,
}

impl SystemVideoFrame {
    fn new(frame: Frame, max_side: u32) -> Result<Self, Error> {
        let fields = frame.fields();
        let (Some(width), Some(height)) = (positive(fields.width), positive(fields.height)) else {
            return Err(Error::InvalidData);
        };
        if width > max_side || height > max_side {
            return Err(Error::Unsupported);
        }
        // The second is what H.264 calls the first when its colors are the full range's.
        if !matches!(
            fields.format,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P | ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P
        ) {
            return Err(Error::Unsupported);
        }
        let plane = |at: usize| {
            let side = |side: u32| if at == 0 { side } else { side.div_ceil(2) } as usize;
            frame.rows(at, *fields.linesize.get(at)?, side(width), side(height))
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

    /// Its packet's.
    pub fn number(&self) -> i64 {
        self.frame.fields().pts
    }

    /// Its brightness and its two colors.
    pub fn planes(&self) -> [VideoPlane<'_>; 3] {
        // SAFETY: the rows are of `frame`, which is there as long as `self` is borrowed.
        self.rows.map(|rows| unsafe { VideoPlane::of(rows) })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use media_base::h264::{ParameterSets, length_bytes, to_annex_b};

    use super::*;
    use crate::system::library::FrameStart;
    use crate::system::tests::start_of;

    const LIMITS: VideoLimits = VideoLimits {
        max_side: 92,
        max_pixels: 1 << 16,
    };

    /// A picture of 92 by 58, out of 96 by 64, as a decoder is sent it.
    pub fn first_packet() -> Vec<u8> {
        let clip = include_bytes!("../../tests/samples/h264_cropped.packets");
        let (said, first) = start_of(clip);
        let mut stream = ParameterSets::of_record(said).unwrap().to_annex_b();
        stream.extend(to_annex_b(first, length_bytes(said)));
        stream
    }

    /// That one, of the packet 3.
    pub fn first_frame() -> Frame {
        let mut decoder = SystemH264Decoder::new(LIMITS, 1).unwrap();
        decoder.send(&first_packet(), 3).unwrap();
        decoder.finish();
        decoder.context.receive().unwrap().expect("a picture")
    }

    /// That one, as if its decoder had `set` it so.
    fn picture(set: impl FnOnce(&mut FrameStart)) -> Result<SystemVideoFrame, Error> {
        let mut frame = first_frame();
        set(frame.fields_mut());
        SystemVideoFrame::new(frame, LIMITS.max_side)
    }

    #[test]
    fn a_plane_outside_its_memory_is_refused() {
        assert!(picture(|_| {}).is_ok());
        for at in 0..3 {
            let sets: [fn(&mut *mut u8, &mut i32); 5] = [
                |plane, _| *plane = std::ptr::null_mut(),
                // The planes may be in one buffer, but this is beyond any.
                |plane, _| *plane = plane.wrapping_add(1 << 24),
                |_, stride| *stride = 1 << 20,
                // Its rows would be in the memory, but each in the last.
                |_, stride| *stride = 45,
                // Likewise, upside down.
                |plane, stride| {
                    *plane = plane.wrapping_offset(*stride as isize * 20);
                    *stride = -*stride;
                },
            ];
            for set in sets {
                let refused = picture(|frame| set(&mut frame.data[at], &mut frame.linesize[at]));
                assert_eq!(refused.err(), Some(Error::InvalidData), "plane {at}");
            }
        }
    }

    #[test]
    fn odd_sizes_have_more_than_half_as_much_color() {
        let sizes = |width, height| {
            let frame = picture(|frame| (frame.width, frame.height) = (width, height)).unwrap();
            let planes = frame.planes();
            planes.map(|plane| (plane.width(), plane.height()))
        };
        assert_eq!(sizes(92, 58), [(92, 58), (46, 29), (46, 29)]);
        assert_eq!(sizes(91, 57), [(91, 57), (46, 29), (46, 29)]);
    }

    #[test]
    fn a_size_or_format_we_do_not_show_is_refused() {
        for size in [0, -3, i32::MIN] {
            let error = |set: &dyn Fn(&mut FrameStart)| picture(set).err();
            assert_eq!(error(&|frame| frame.width = size), Some(Error::InvalidData));
            assert_eq!(
                error(&|frame| frame.height = size),
                Some(Error::InvalidData)
            );
        }
        assert_eq!(
            picture(|frame| frame.width = 93).err(),
            Some(Error::Unsupported)
        );
        assert_eq!(
            picture(|frame| frame.height = 93).err(),
            Some(Error::Unsupported)
        );
        let of = |format| picture(|frame| frame.format = format).err();
        assert_eq!(of(ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P), None);
        for format in [
            ffi::AVPixelFormat::AV_PIX_FMT_NONE,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV422P,
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE,
        ] {
            assert_eq!(of(format), Some(Error::Unsupported), "{format}");
        }
    }
}
