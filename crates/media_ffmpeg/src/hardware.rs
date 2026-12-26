//! Video that the GPU decodes: FFmpeg reads the stream, as it does for
//! [`VideoDecoder`](crate::VideoDecoder), and has the driver decode each picture
//! (Chromium's `AcceleratedVideoDecoder`, with FFmpeg for what its `H264Decoder` and
//! `VP9Decoder` do). What is here is the same whatever the driver is asked through;
//! the rest is in `d3d12.rs`, on Windows, and `vaapi.rs`, on Linux.

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

use crate::context::Context;
use crate::error::Error;
use crate::ffi;
use crate::frame::RawFrame;
use crate::video::{VideoCodec, VideoLimits, positive};

/// What a picture is to FFmpeg that the driver decodes.
#[cfg(windows)]
pub(crate) const ON_THE_GPU: ffi::AVPixelFormat::Type = ffi::AVPixelFormat::AV_PIX_FMT_D3D12;
#[cfg(target_os = "linux")]
pub(crate) const ON_THE_GPU: ffi::AVPixelFormat::Type = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;

/// Whether the GPU is to decode pictures so wide and so high, in pixels. Asked
/// as the stream says how large they are, each time it does, before the driver
/// has heard of it.
pub type IsForGpu = fn(width: u32, height: u32) -> bool;

/// What `opaque` of the context is, for [`get_format`]: none, which is null, once
/// the size of the pictures changed and FFmpeg isn't to decode any more.
type Asked = Option<IsForGpu>;

/// A decoder that has no picture decoded but by the driver.
pub(crate) struct HardwareDecoder {
    context: Context,
    limits: VideoLimits,
    is_for_gpu: IsForGpu,
}

impl HardwareDecoder {
    /// Nothing is asked of `device` till the first packet. `limits` are of what is
    /// decoded, blocks that are cropped among it: the memory of each picture is as
    /// large.
    pub fn new(
        codec: VideoCodec,
        extradata: &[u8],
        device: DeviceContext,
        limits: VideoLimits,
        is_for_gpu: IsForGpu,
    ) -> Result<Self, Error> {
        let context = Context::new(codec.id(), extradata, |context| {
            context.hw_device_ctx = device.into_raw();
            context.get_format = Some(get_format);
            context.opaque = is_for_gpu as *mut c_void;
            // The GPU has no use for threads of FFmpeg's.
            context.thread_count = 1;
            // What is broken isn't for the driver to see, and what the driver
            // can't do is to be heard of.
            context.err_recognition |= ffi::AV_EF_EXPLODE.cast_signed();
            context.max_pixels = limits.max_pixels.into();
        })?;
        Ok(Self {
            context,
            limits,
            is_for_gpu,
        })
    }

    /// Gives the decoder a packet: one picture, as the container has it.
    /// `timestamp` comes back with the picture, in whatever unit it is.
    ///
    /// With VP9 it fails with [`Error::SizeChanged`] once the pictures are of
    /// another size, before the driver has heard of it, and takes no more after
    /// that. Another decoder that is sent the same packet goes on, if that is
    /// made from no picture before it.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.check_size()?;
        self.context
            .send(packet, timestamp)
            .map_err(|error| self.refused(error))
    }

    /// The next picture in the order they are shown, which the GPU may still be
    /// at: another packet may be sent meanwhile, for it to go on with. `None`
    /// when it takes one to give a picture. After a `send`, until it gives
    /// `None`. What FFmpeg says of the frame is to be checked still.
    pub fn receive(&mut self) -> Result<Option<RawFrame>, Error> {
        self.check_size()?;
        self.context.receive().map_err(|error| self.refused(error))
    }

    /// Says there are no more packets: `receive` gives the pictures the
    /// decoder still holds.
    pub fn finish(&mut self) {
        // It would go on with what is left of the last packet.
        if self.check_size().is_ok() {
            self.context.finish();
        }
    }

    /// That FFmpeg may be asked for something. Once the size changed it has
    /// let go of the driver's decoder, and still takes the pictures for the
    /// driver's.
    fn check_size(&self) -> Result<(), Error> {
        if self.context.opaque().is_null() {
            return Err(Error::SizeChanged);
        }
        Ok(())
    }

    /// `error`, or that the pictures aren't for the GPU: FFmpeg only says that
    /// it got none.
    fn refused(&self, error: Error) -> Error {
        if let Err(changed) = self.check_size() {
            return changed;
        }
        let (width, height) = self.context.picture_size();
        let size = positive(width).zip(positive(height));
        let is_for_gpu = size.is_none_or(|(width, height)| (self.is_for_gpu)(width, height));
        if !is_for_gpu || self.limits.are_passed_by(&self.context) {
            Error::Unsupported
        } else {
            error
        }
    }
}

/// An `AVHWDeviceContext`: what FFmpeg has of a device.
pub(crate) struct DeviceContext(NonNull<ffi::AVBufferRef>);

impl DeviceContext {
    /// One whose device `set` says, in the `hwctx` that FFmpeg has for those of
    /// `kind`.
    ///
    /// # Safety
    ///
    /// `T` is what `hwctx` of `kind` is, and `set` leaves it as FFmpeg says that it
    /// is to be before `av_hwdevice_ctx_init`. That may fail: what is in the context
    /// by then is let go of as the context is.
    pub unsafe fn new<T>(
        kind: ffi::AVHWDeviceType::Type,
        set: impl FnOnce(&mut ffi::AVHWDeviceContext, *mut T),
    ) -> Result<Self, Error> {
        // SAFETY: it takes a number; null is checked.
        let context = unsafe { ffi::av_hwdevice_ctx_alloc(kind) };
        let this = NonNull::new(context).map(Self).ok_or(Error::OutOfMemory)?;
        // SAFETY: just allocated: a reference to a buffer that holds an
        // `AVHWDeviceContext`. Nothing else has it yet.
        let made = unsafe {
            let fields = this.0.as_ref().data.cast::<ffi::AVHWDeviceContext>();
            let hwctx = (*fields).hwctx.cast::<T>();
            set(&mut *fields, hwctx);
            ffi::av_hwdevice_ctx_init(this.0.as_ptr())
        };
        if made < 0 {
            return Err(Error::of(made));
        }
        Ok(this)
    }

    /// The reference, for whoever takes it to let go of.
    fn into_raw(self) -> *mut ffi::AVBufferRef {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }
}

impl Drop for DeviceContext {
    fn drop(&mut self) {
        let mut context = self.0.as_ptr();
        // SAFETY: a reference of ours, not used after this.
        unsafe { ffi::av_buffer_unref(&mut context) };
    }
}

/// Has the driver decode, or no one: FFmpeg would do it by itself if it were
/// let.
///
/// It asks again when the size changes. A picture of VP9 may then be made from
/// ones of the size before: FFmpeg makes another decoder of the driver's, which
/// doesn't know those. Through Direct3D 12 it has that make the picture from the
/// texture that it is writing to, without a word (`ff_d3d12va_get_surface_index`);
/// through VA-API it gives the driver what another decoder made, of which nothing
/// says what comes. So the driver is given no VP9 of a second size. H.264 changes its
/// size only where nothing before is needed.
unsafe extern "C" fn get_format(
    context: *mut ffi::AVCodecContext,
    offered: *const ffi::AVPixelFormat::Type,
) -> ffi::AVPixelFormat::Type {
    use ffi::AVPixelFormat::{AV_PIX_FMT_NONE, AV_PIX_FMT_YUV420P, AV_PIX_FMT_YUVJ420P};
    // SAFETY: FFmpeg calls it on the thread that has it decode, with the
    // decoder's context, which it leaves alone meanwhile. `opaque` is what
    // `HardwareDecoder::new` had put there before FFmpeg had the context, or the
    // null that is written here, which is none.
    let (width, height, by_the_cpu, asked) = unsafe {
        let context = &mut *context;
        // What it answered before stays there.
        let is_again = context.pix_fmt == ON_THE_GPU;
        if is_again && context.codec_id == VideoCodec::Vp9.id() {
            context.opaque = std::ptr::null_mut();
        }
        let asked = std::mem::transmute::<*mut c_void, Asked>(context.opaque);
        (context.width, context.height, context.sw_pix_fmt, asked)
    };
    let Some(is_for_gpu) = asked else {
        return AV_PIX_FMT_NONE;
    };
    let mut offered = offered;
    let is_offered = loop {
        // SAFETY: a list that ends with none, not read past it.
        match unsafe { *offered } {
            AV_PIX_FMT_NONE => break false,
            ON_THE_GPU => break true,
            // SAFETY: it wasn't the last.
            _ => offered = unsafe { offered.add(1) },
        }
    };
    // The driver would leave pictures of more bits in memory of another format.
    let is_nv12 = matches!(by_the_cpu, AV_PIX_FMT_YUV420P | AV_PIX_FMT_YUVJ420P);
    let size = positive(width).zip(positive(height));
    if is_offered && is_nv12 && size.is_some_and(|(width, height)| is_for_gpu(width, height)) {
        ON_THE_GPU
    } else {
        AV_PIX_FMT_NONE
    }
}

/// Where in its memory a picture is, in pixels: there is as much of it as of
/// what was decoded, whole blocks, of which the stream says what to crop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl VisibleRect {
    pub(crate) fn of(fields: &ffi::AVFrame) -> Option<Self> {
        // FFmpeg has cropped it on the right and at the bottom.
        let within = |size: c_int, cropped: usize| {
            let (size, cropped) = (positive(size)?, u32::try_from(cropped).ok()?);
            Some((cropped, size.checked_sub(cropped).filter(|left| *left > 0)?))
        };
        let (x, width) = within(fields.width, fields.crop_left)?;
        let (y, height) = within(fields.height, fields.crop_top)?;
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use super::*;
    use crate::frame::made;
    use ffi::AVPixelFormat::{
        AV_PIX_FMT_NONE, AV_PIX_FMT_NV12, AV_PIX_FMT_YUV420P, AV_PIX_FMT_YUV420P10LE,
        AV_PIX_FMT_YUV444P, AV_PIX_FMT_YUVJ420P,
    };

    fn is_wide(width: u32, height: u32) -> bool {
        width > height
    }

    /// What FFmpeg is told to decode to, of `offered`, pictures of `size`: the
    /// last is what it has them in if it decodes them itself.
    fn picked(offered: &[ffi::AVPixelFormat::Type], size: (c_int, c_int)) -> c_int {
        picked_in_turn(VideoCodec::H264, offered, &[size])[0]
    }

    /// The same of `codec`, as the size of its pictures becomes each of `sizes`.
    fn picked_in_turn(
        codec: VideoCodec,
        offered: &[ffi::AVPixelFormat::Type],
        sizes: &[(c_int, c_int)],
    ) -> Vec<c_int> {
        let by_the_cpu = offered.last().copied().unwrap_or(AV_PIX_FMT_NONE);
        let offered = [offered, &[AV_PIX_FMT_NONE]].concat();
        // SAFETY: a context of our own, never opened, freed once.
        unsafe {
            let mut context = ffi::avcodec_alloc_context3(ptr::null());
            (*context).codec_id = codec.id();
            (*context).sw_pix_fmt = by_the_cpu;
            (*context).opaque = is_wide as IsForGpu as *mut c_void;
            let pick = |size: &(c_int, c_int)| {
                ((*context).width, (*context).height) = *size;
                let picked = get_format(context, offered.as_ptr());
                // As FFmpeg does, if it is told one.
                if picked != AV_PIX_FMT_NONE {
                    (*context).pix_fmt = picked;
                }
                picked
            };
            let picked = sizes.iter().map(pick).collect();
            ffi::avcodec_free_context(&mut context);
            picked
        }
    }

    /// Nothing decodes but the GPU, and only what is for it.
    #[test]
    fn only_the_gpu_decodes() {
        let offered = [ON_THE_GPU, AV_PIX_FMT_YUV420P];
        assert_eq!(picked(&offered, (640, 360)), ON_THE_GPU);
        let after_another = [AV_PIX_FMT_NV12, ON_THE_GPU, AV_PIX_FMT_YUVJ420P];
        assert_eq!(picked(&after_another, (640, 360)), ON_THE_GPU);
        assert_eq!(picked(&offered, (360, 640)), AV_PIX_FMT_NONE);
        // What the driver couldn't be set up for.
        assert_eq!(picked(&[AV_PIX_FMT_YUV420P], (640, 360)), AV_PIX_FMT_NONE);
        assert_eq!(picked(&[], (640, 360)), AV_PIX_FMT_NONE);
        // More bits, and more colors.
        for other in [AV_PIX_FMT_YUV420P10LE, AV_PIX_FMT_YUV444P] {
            let offered = [ON_THE_GPU, other];
            assert_eq!(picked(&offered, (640, 360)), AV_PIX_FMT_NONE);
        }
        for size in [(0, 0), (640, 0), (640, -1), (c_int::MIN, 1)] {
            assert_eq!(picked(&offered, size), AV_PIX_FMT_NONE, "{size:?}");
        }
    }

    /// The driver hears of one size of VP9, which may be odd, and of nothing after
    /// another, not even of the first again. Of H.264 it hears of any.
    #[test]
    fn the_driver_is_given_one_size_of_vp9() {
        let offered = [ON_THE_GPU, AV_PIX_FMT_YUV420P];
        let sizes = [(853, 481), (640, 360), (853, 481)];
        let of_vp9 = [ON_THE_GPU, AV_PIX_FMT_NONE, AV_PIX_FMT_NONE];
        assert_eq!(picked_in_turn(VideoCodec::Vp9, &offered, &sizes), of_vp9);
        let of_h264 = [ON_THE_GPU; 3];
        assert_eq!(picked_in_turn(VideoCodec::H264, &offered, &sizes), of_h264);
        // One that wasn't for the GPU doesn't count: the driver had none of it.
        let sizes = [(360, 640), (640, 360)];
        let of_vp9 = [AV_PIX_FMT_NONE, ON_THE_GPU];
        assert_eq!(picked_in_turn(VideoCodec::Vp9, &offered, &sizes), of_vp9);
    }

    /// The packets of a file that `tests/samples` has.
    fn packets(mut file: &'static [u8]) -> Vec<&'static [u8]> {
        let mut take = |len: usize| file.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let [_codec, _rate, _channels] = [number(), number(), number()];
        let (extradata, count) = (number(), number());
        take(extradata);
        let packet = |_| {
            let len = u32::from_le_bytes(take(4).try_into().unwrap());
            take(len as usize)
        };
        (0..count).map(packet).collect()
    }

    /// Has FFmpeg decode by itself where the driver would, and takes that for the
    /// driver when it asks again.
    unsafe extern "C" fn as_if_by_the_driver(
        context: *mut ffi::AVCodecContext,
        offered: *const ffi::AVPixelFormat::Type,
    ) -> ffi::AVPixelFormat::Type {
        // SAFETY: what FFmpeg gives `get_format`.
        unsafe {
            if (*context).pix_fmt == AV_PIX_FMT_NONE {
                return (*context).sw_pix_fmt;
            }
            (*context).pix_fmt = ON_THE_GPU;
            get_format(context, offered)
        }
    }

    /// It says so at the packet that has the other size, which another decoder
    /// goes on from if it needs none before it, and is of no use after that.
    #[test]
    fn a_decoder_of_vp9_ends_at_another_size() {
        let limits = VideoLimits {
            max_side: 8192,
            max_pixels: 8192 * 4352,
        };
        let decoder = || HardwareDecoder {
            context: Context::new(VideoCodec::Vp9.id(), &[], |context| {
                context.get_format = Some(as_if_by_the_driver);
                context.opaque = is_wide as IsForGpu as *mut c_void;
                context.thread_count = 1;
            })
            .unwrap(),
            limits,
            is_for_gpu: is_wide,
        };
        let gives_one = |decoder: &mut HardwareDecoder| {
            assert!(decoder.receive().unwrap().is_some());
            assert!(decoder.receive().unwrap().is_none());
        };
        let small = packets(include_bytes!("../tests/samples/vp9_444.packets"));
        let large = packets(include_bytes!("../tests/samples/vp9.packets"));

        // Has the first of the pictures kept shown again, which says no size.
        let again: &[u8] = &[0b1010_1000];

        let mut first = decoder();
        first.is_for_gpu = |_, _| true;
        for packet in small.iter().chain([&again]) {
            assert_eq!(first.send(packet, 0), Ok(()));
            gives_one(&mut first);
        }
        for packet in [large[0], again, large[1], small[0]] {
            assert_eq!(first.send(packet, 0), Err(Error::SizeChanged));
            assert_eq!(first.receive().err(), Some(Error::SizeChanged));
        }
        first.finish();
        assert_eq!(first.receive().err(), Some(Error::SizeChanged));
        // FFmpeg wasn't told that.
        assert_ne!(first.context.send(large[0], 0), Err(Error::Finished));

        let mut second = decoder();
        for packet in &large[..2] {
            assert_eq!(second.send(packet, 0), Ok(()));
            gives_one(&mut second);
        }
        // From where it needs those before it there is no going on.
        assert_eq!(decoder().send(large[1], 0), Err(Error::InvalidData));
    }

    /// FFmpeg crops what was decoded on the right and at the bottom, and says how
    /// much is left to crop.
    #[test]
    fn a_picture_is_where_the_stream_says() {
        let visible = |set: fn(&mut ffi::AVFrame)| {
            let frame = made(1, |frame, _| {
                (frame.width, frame.height) = (1920, 1080);
                set(frame);
            });
            VisibleRect::of(frame.fields())
        };
        let rect = |x, y, width, height| {
            Some(VisibleRect {
                x,
                y,
                width,
                height,
            })
        };
        assert_eq!(visible(|_| {}), rect(0, 0, 1920, 1080));
        let cropped = visible(|frame| (frame.crop_left, frame.crop_top) = (2, 4));
        assert_eq!(cropped, rect(2, 4, 1918, 1076));
        let one_pixel = visible(|frame| (frame.crop_left, frame.crop_top) = (1919, 1079));
        assert_eq!(one_pixel, rect(1919, 1079, 1, 1));
        for none in [
            visible(|frame| frame.crop_left = 1920),
            visible(|frame| frame.crop_top = 1081),
            visible(|frame| frame.crop_left = usize::MAX),
            visible(|frame| frame.width = 0),
            visible(|frame| frame.height = -1080),
        ] {
            assert_eq!(none, None);
        }
    }
}
